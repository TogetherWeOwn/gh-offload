use std::num::NonZeroU32;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::artifacts::{self, ArtifactError, ArtifactIdentity, PublicResultBinding};
use super::dispatch::{Record, RunBinding};
use super::observe::{Observer, ReceiptProducer};
use crate::journal::{ClaimError, ClaimStatus, Journal};
use crate::result::{ExpectedReceipt, TaskOutcome};

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Collection {
    Verified,
    Failed { reason: Failure },
}

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub(crate) enum Failure {
    IneligibleJob,
    AuthenticationRequired,
    Forbidden,
    RateLimited { retry_after_seconds: Option<u64> },
    MissingArtifact,
    ExpiredArtifact,
    AmbiguousArtifact,
    InvalidArtifact,
    DownloadFailed,
    InvalidReceipt,
    ContradictoryReceipt,
    EvidenceConflict,
    JournalUnavailable,
}

impl Failure {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::IneligibleJob => {
                "GitHub did not verify a completed public check and receipt upload."
            }
            Self::AuthenticationRequired => {
                "An explicit GitHub credential with Actions read access is required."
            }
            Self::Forbidden => "GitHub refused access to the result artifact.",
            Self::RateLimited { .. } => {
                "GitHub limited artifact reads. Wait for the rate limit to reset before reconnecting."
            }
            Self::MissingArtifact => "GitHub did not return the result artifact.",
            Self::ExpiredArtifact => "The result artifact expired.",
            Self::AmbiguousArtifact => "GitHub returned ambiguous result artifacts.",
            Self::InvalidArtifact => "The result artifact failed integrity or identity checks.",
            Self::DownloadFailed => "The result artifact could not be downloaded.",
            Self::InvalidReceipt => "The receipt failed validation for the saved attempt.",
            Self::ContradictoryReceipt => {
                "The command receipt conflicts with the GitHub job conclusion."
            }
            Self::EvidenceConflict => "The saved result evidence conflicts with this attempt.",
            Self::JournalUnavailable => "The private result evidence could not be read or saved.",
        }
    }
}

impl From<ArtifactError> for Failure {
    fn from(error: ArtifactError) -> Self {
        match error {
            ArtifactError::AuthenticationRequired | ArtifactError::InvalidCredential => {
                Self::AuthenticationRequired
            }
            ArtifactError::Forbidden => Self::Forbidden,
            ArtifactError::RateLimited { retry_after } => Self::RateLimited {
                retry_after_seconds: Some(retry_after.as_secs()),
            },
            ArtifactError::Missing => Self::MissingArtifact,
            ArtifactError::Expired => Self::ExpiredArtifact,
            ArtifactError::Ambiguous => Self::AmbiguousArtifact,
            ArtifactError::TransportFailure | ArtifactError::UnexpectedStatus(_) => {
                Self::DownloadFailed
            }
            _ => Self::InvalidArtifact,
        }
    }
}

impl From<ClaimError> for Failure {
    fn from(error: ClaimError) -> Self {
        match error {
            ClaimError::Conflict => Self::EvidenceConflict,
            _ => Self::JournalUnavailable,
        }
    }
}

pub(crate) enum Collected {
    Verified(TaskOutcome),
    SaveFailed(TaskOutcome),
    Failed(Failure),
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct EvidenceKey {
    version: u8,
    claim: [u8; 32],
    binding: RunBinding,
    job_id: String,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    key: EvidenceKey,
    artifact: ArtifactIdentity,
    outcome: TaskOutcome,
}

pub(crate) fn read(
    journal: &Journal,
    claim: &Record,
    binding: RunBinding,
    observer: &Observer<'_>,
    producer: Option<ReceiptProducer<'_>>,
    budget: &dyn Fn() -> Result<Option<Duration>, ArtifactError>,
) -> Collected {
    match collect(journal, claim, binding, observer, producer, budget) {
        Ok(result) => result,
        Err(reason) => Collected::Failed(reason),
    }
}

fn collect(
    journal: &Journal,
    claim: &Record,
    binding: RunBinding,
    observer: &Observer<'_>,
    producer: Option<ReceiptProducer<'_>>,
    budget: &dyn Fn() -> Result<Option<Duration>, ArtifactError>,
) -> Result<Collected, Failure> {
    let producer = producer.ok_or(Failure::IneligibleJob)?;
    let intent = &claim.intent;
    let attempt = NonZeroU32::new(binding.attempt).ok_or(Failure::EvidenceConflict)?;
    let expected = ExpectedReceipt {
        request_id: claim
            .request_id
            .parse()
            .map_err(|_| Failure::EvidenceConflict)?,
        repository_id: intent.repository_id,
        actor_id: intent.actor_id,
        run_id: binding.run_id,
        attempt,
        workflow_sha: producer.workflow_sha,
        source_sha: &intent.source_sha,
    };
    let key = EvidenceKey {
        version: 1,
        claim: claim.fingerprint(),
        binding,
        job_id: producer.job_id.to_owned(),
    };
    let name = format!("{}.result", claim.request_id);
    let conflict = format!("{name}-conflict");
    let check_binding = || {
        if claim.binding(journal)? != Some(binding) || journal.read(&conflict)?.is_some() {
            return Err(Failure::EvidenceConflict);
        }
        Ok(())
    };
    check_binding()?;
    if let Some(evidence) = read_evidence(journal, &name)? {
        if evidence.key != key
            || evidence.artifact.name != expected.artifact_name()
            || !evidence.artifact.is_valid()
            || !matches_conclusion(evidence.outcome, &producer)
        {
            return Err(Failure::EvidenceConflict);
        }
        check_binding()?;
        return Ok(Collected::Verified(evidence.outcome));
    }

    if observer.exhausted() {
        return Err(Failure::RateLimited {
            retry_after_seconds: None,
        });
    }
    let artifact_binding = PublicResultBinding::new(
        &intent.repository,
        expected.repository_id,
        expected.workflow_sha,
        expected.run_id,
        expected.attempt,
    )?;
    let transport = observer.artifact_transport(budget)?;
    let artifact = artifacts::read_with(&artifact_binding, &transport)?;
    let outcome = expected
        .validate(&artifact.result_json)
        .map_err(|_| Failure::InvalidReceipt)?;
    if !matches_conclusion(outcome, &producer) {
        return Err(Failure::ContradictoryReceipt);
    }
    budget()?;
    let evidence = Evidence {
        key,
        outcome,
        artifact: artifact.identity,
    };
    let bytes = serde_json::to_vec(&evidence).map_err(|_| Failure::JournalUnavailable)?;
    check_binding()?;
    match journal.publish(&name, &bytes) {
        Ok(ClaimStatus::Acquired) => {}
        Ok(ClaimStatus::Existing) => {
            if read_evidence(journal, &name)?.as_ref() != Some(&evidence) {
                journal.publish(&conflict, b"conflicting result evidence\n")?;
                return Err(Failure::EvidenceConflict);
            }
        }
        Err(_) => {
            check_binding()?;
            return Ok(Collected::SaveFailed(outcome));
        }
    }
    check_binding()?;
    Ok(Collected::Verified(outcome))
}

fn read_evidence(journal: &Journal, name: &str) -> Result<Option<Evidence>, Failure> {
    journal
        .read(name)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| Failure::EvidenceConflict))
        .transpose()
}

fn matches_conclusion(outcome: TaskOutcome, producer: &ReceiptProducer<'_>) -> bool {
    matches!(outcome, TaskOutcome::Exited { exit_code: 0 }) == producer.check_succeeded
}

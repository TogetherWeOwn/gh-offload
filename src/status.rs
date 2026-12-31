use crate::journal::Id;
use crate::output::{Error, Record};

#[cfg(unix)]
use crate::actions::{Record as ClaimRecord, Resolution, RunBinding};
#[cfg(unix)]
use crate::github::{ReadIssue, RunReader};
#[cfg(unix)]
use crate::journal::{ClaimError, Journal};
#[cfg(unix)]
use crate::output::RemoteRun;
#[cfg(unix)]
use crate::request::ReadMode;

pub(crate) enum Mode {
    Online,
    Offline,
    Refresh,
}

#[cfg(unix)]
pub(crate) fn inspect(request_id: Id, mode: Mode) -> Record {
    match load(request_id) {
        Ok((journal, claim)) => match mode {
            Mode::Online => resolve(request_id, ReadMode::Online, &journal, &claim, None),
            Mode::Offline => resolve(request_id, ReadMode::Offline, &journal, &claim, None),
            Mode::Refresh => refresh(request_id, &journal, &claim),
        },
        Err(error) => Record::status_error(request_id, None, error, None),
    }
}

#[cfg(unix)]
pub(crate) fn load(request_id: Id) -> Result<(Journal, ClaimRecord), Error> {
    let path = crate::journal::request_path().map_err(journal_error)?;
    let journal = Journal::open_existing(&path)
        .map_err(journal_error)?
        .ok_or(Error::SubmissionMissing)?;
    let claim = ClaimRecord::read(&journal, request_id)
        .map_err(journal_error)?
        .ok_or(Error::SubmissionMissing)?;
    Ok((journal, claim))
}

#[cfg(unix)]
pub(crate) fn saved_binding(journal: &Journal, claim: &ClaimRecord) -> Result<RunBinding, Error> {
    claim
        .binding(journal)
        .map_err(journal_error)?
        .ok_or(Error::RefreshNeedsBinding)
}

#[cfg(unix)]
fn refresh(request_id: Id, journal: &Journal, claim: &ClaimRecord) -> Record {
    match saved_binding(journal, claim) {
        Ok(binding) => refresh_bound(request_id, claim, binding),
        Err(error) => Record::status_error(
            request_id,
            Some(claim.repository().1.to_string()),
            error,
            None,
        )
        .with_snapshot_digest(claim.snapshot_digest()),
    }
}

#[cfg(unix)]
pub(crate) fn refresh_bound(request_id: Id, claim: &ClaimRecord, binding: RunBinding) -> Record {
    bound(request_id, claim, binding).with_refresh(crate::actions::observe::refresh(claim, binding))
}

#[cfg(unix)]
pub(crate) fn resolve(
    request_id: Id,
    mode: ReadMode,
    journal: &Journal,
    claim: &ClaimRecord,
    acknowledged: Option<RunBinding>,
) -> Record {
    let mut reader = None;
    let result = claim.resolve(journal, acknowledged, |query, page| match mode {
        ReadMode::Offline => Err(ReadIssue::Offline),
        ReadMode::Online => {
            let reader = match &mut reader {
                Some(reader) => reader,
                slot @ None => slot.insert(RunReader::new(claim.installation_http(|| Ok(None))?)),
            };
            reader.list(query, page)
        }
    });
    let (_, repo_id) = claim.repository();
    let error = |code, reason| {
        Record::status_error(request_id, Some(repo_id.to_string()), code, reason)
            .with_snapshot_digest(claim.snapshot_digest())
    };
    match result {
        Ok(Resolution::Bound(binding)) => bound(request_id, claim, binding),
        Ok(Resolution::Uncertain(reason)) => error(Error::SubmissionUncertain, Some(reason)),
        Ok(Resolution::Conflict) => error(Error::SubmissionConflict, None),
        Err(cause) => error(journal_error(cause), None),
    }
}

#[cfg(unix)]
pub(crate) fn bound(request_id: Id, claim: &ClaimRecord, binding: RunBinding) -> Record {
    let (repository, repo_id) = claim.repository();
    Record::bound(
        request_id,
        repo_id.to_string(),
        RemoteRun {
            run_id: binding.run_id.to_string(),
            attempt: binding.attempt,
            url: format!(
                "https://github.com/{repository}/actions/runs/{}",
                binding.run_id
            ),
        },
    )
    .with_snapshot_digest(claim.snapshot_digest())
}

#[cfg(unix)]
pub(crate) fn journal_error(error: ClaimError) -> Error {
    match error {
        ClaimError::Conflict => Error::SubmissionConflict,
        ClaimError::UnreadableClaim | ClaimError::Io(_) => Error::JournalUnavailable,
    }
}

#[cfg(not(unix))]
pub(crate) fn inspect(request_id: Id, _mode: Mode) -> Record {
    Record::status_error(request_id, None, Error::JournalUnsupported, None)
}

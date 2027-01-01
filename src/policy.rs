use serde::Serialize;

use crate::actions::PublicOutputs;
use crate::github::{Authentication, Metadata, Observation, ReadIssue, WorkflowState};
use crate::journal::Id;
use crate::output::Error;
use crate::request::{
    CommandSummary, Operation, Provider, Publication, ReadMode, Request, Target, Visibility,
};
use crate::snapshot;

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Task {
    Doctor,
    Command {
        command: CommandSummary,
    },
    Agent {
        provider: Provider,
        decision: AgentDecision,
    },
}

#[derive(Serialize)]
pub(crate) struct AgentDecision {
    status: AgentStatus,
    pub(crate) message: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum AgentStatus {
    BlockedByProviderPolicy,
    Unproven,
    VisibilityUnverified,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Billing {
    StandardPublicComputeFree,
    PotentiallyMetered,
    Unknown,
}

impl Billing {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::StandardPublicComputeFree => {
                "Standard GitHub-hosted compute is free for public repositories. Storage and other costs are unverified."
            }
            Self::PotentiallyMetered => {
                "GitHub Actions may draw on included usage and charge overages. Payer, allowance, and spending approval are unverified."
            }
            Self::Unknown => {
                "Runner billing and payer are unknown until repository visibility is verified."
            }
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Audience {
    PublicMetadata,
    RepositoryReaders,
    Unknown,
}

impl Audience {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::PublicMetadata => {
                "A future run would expose workflow, actor, ref, timing, and conclusion publicly."
            }
            Self::RepositoryReaders => "Repository readers can see Actions metadata and logs.",
            Self::Unknown => "The audience is unknown until repository visibility is verified.",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Prerequisite {
    RepositoryMetadata,
    ExactCommit,
    SourceTrust,
    ForkApproval,
    RepositoryWritable,
    WorkflowAvailability,
    WorkflowInactive,
    ReviewedWorkflowRevision,
    RunnerAndPermissionsPolicy,
    PublicAcknowledgementOrPrivateDelivery,
    PrivateDeliveryAndRecovery,
    BillingApproval,
    TimeoutAndRetention,
}

impl Prerequisite {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::RepositoryMetadata => "Verify the GitHub repository and visibility.",
            Self::ExactCommit => "Verify the full commit SHA with GitHub.",
            Self::SourceTrust => {
                "Verify that the commit belongs to an approved ref and is trusted for the task."
            }
            Self::ForkApproval => "Verify source and workflow trust for the fork.",
            Self::RepositoryWritable => "The selected repository is archived.",
            Self::WorkflowAvailability => {
                "Verify access to .github/workflows/gh-offload.yml on the default branch."
            }
            Self::WorkflowInactive => {
                "The workflow is inactive. Recheck its current configuration and approvals."
            }
            Self::ReviewedWorkflowRevision => {
                "Verify the current workflow revision against approved policy."
            }
            Self::RunnerAndPermissionsPolicy => {
                "Verify Actions availability, runner eligibility, and job permissions."
            }
            Self::PublicAcknowledgementOrPrivateDelivery => {
                "Public task details require explicit publication approval or a verified private destination."
            }
            Self::PrivateDeliveryAndRecovery => {
                "Verify private delivery and recovery for protected work and work that produces unique files."
            }
            Self::BillingApproval => {
                "Verify who pays and approve potential compute and storage charges before submission."
            }
            Self::TimeoutAndRetention => {
                "Set the timeout and verify retention against repository policy."
            }
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Plan {
    pub(crate) task: Task,
    pub(crate) mode: ReadMode,
    pub(crate) runner: Option<&'static str>,
    pub(crate) billing: Billing,
    billing_payer: Option<()>,
    pub(crate) publication: Publication,
    pub(crate) audience: Audience,
    workflow_revision: Option<()>,
    private_destination: Option<()>,
    proposed_checkout: &'static str,
    job_permissions: Option<()>,
    timeout_seconds: Option<()>,
    retention_days: Option<()>,
    pub(crate) prerequisites: Vec<Prerequisite>,
}

pub(crate) struct Preparation {
    pub(crate) id: Option<Id>,
    pub(crate) target: Option<Target>,
    pub(crate) metadata: Metadata,
    pub(crate) plan: Plan,
    pub(crate) snapshot: Option<snapshot::Report>,
    pub(crate) public_outputs: Option<PublicOutputs>,
}

pub(crate) fn prepare(request: Request) -> Result<Preparation, Error> {
    let (target, plan_task, publication, snapshot, public_outputs) = match request.operation {
        Operation::Doctor(target) => (
            target,
            TaskIntent::Doctor,
            Publication::Protected,
            None,
            None,
        ),
        Operation::Run {
            repo,
            sha,
            argv,
            publication,
            snapshot: selector,
            public_outputs,
        } => {
            let snapshot = selector
                .map(|selector| snapshot::preview(selector, &repo))
                .transpose()?;
            (
                Some(Target {
                    repo,
                    sha: Some(sha),
                }),
                TaskIntent::Command(argv.summary()),
                publication,
                snapshot,
                public_outputs,
            )
        }
        Operation::Agent {
            target,
            provider,
            publication,
        } => (
            Some(target),
            TaskIntent::Agent(provider),
            publication,
            None,
            None,
        ),
    };
    let id = match plan_task {
        TaskIntent::Doctor => None,
        _ => Some(Id::generate().map_err(|_| Error::RequestIdUnavailable)?),
    };
    let mode = if snapshot.is_some() {
        ReadMode::Offline
    } else {
        request.mode
    };
    let metadata = Metadata::inspect(
        mode,
        target.as_ref(),
        !matches!(plan_task, TaskIntent::Agent(_)),
    )
    .map_err(|_| Error::InvalidCredential)?;
    let platform = match &snapshot {
        Some(snapshot::Report::Preview { platform, .. }) => Some(*platform),
        _ => None,
    };
    let plan = plan_task.plan(mode, &metadata, publication, platform);
    Ok(Preparation {
        id,
        target,
        metadata,
        plan,
        snapshot,
        public_outputs,
    })
}

enum TaskIntent {
    Doctor,
    Command(CommandSummary),
    Agent(Provider),
}

impl TaskIntent {
    fn plan(
        self,
        mode: ReadMode,
        metadata: &Metadata,
        publication: Publication,
        platform: Option<snapshot::Platform>,
    ) -> Plan {
        let repo = metadata.repository.value();
        let visibility = repo.map(|repo| repo.visibility);
        let task = match self {
            Self::Doctor => Task::Doctor,
            Self::Command(command) => Task::Command { command },
            Self::Agent(provider) => Task::Agent {
                provider,
                decision: agent_decision(provider, visibility),
            },
        };
        let (billing, audience) = match visibility {
            Some(Visibility::Public) => {
                (Billing::StandardPublicComputeFree, Audience::PublicMetadata)
            }
            Some(Visibility::Private | Visibility::Internal) => {
                (Billing::PotentiallyMetered, Audience::RepositoryReaders)
            }
            None => (Billing::Unknown, Audience::Unknown),
        };

        let mut prerequisites = Vec::new();
        if repo.is_none() {
            prerequisites.push(Prerequisite::RepositoryMetadata);
        }
        if metadata.commit.value().is_none() {
            prerequisites.push(Prerequisite::ExactCommit);
        }
        if repo.is_some_and(|repo| repo.fork) {
            prerequisites.push(Prerequisite::ForkApproval);
        }
        if repo.is_some_and(|repo| repo.archived) {
            prerequisites.push(Prerequisite::RepositoryWritable);
        }
        prerequisites.push(Prerequisite::SourceTrust);
        match metadata.workflow.value().map(|workflow| &workflow.state) {
            Some(WorkflowState::Inactive) => prerequisites.push(Prerequisite::WorkflowInactive),
            Some(WorkflowState::Active) => {}
            None => prerequisites.push(Prerequisite::WorkflowAvailability),
        }
        prerequisites.extend([
            Prerequisite::ReviewedWorkflowRevision,
            Prerequisite::RunnerAndPermissionsPolicy,
        ]);
        if visibility == Some(Visibility::Public) && publication == Publication::Protected {
            prerequisites.push(Prerequisite::PublicAcknowledgementOrPrivateDelivery);
        }
        prerequisites.push(Prerequisite::PrivateDeliveryAndRecovery);
        if visibility != Some(Visibility::Public) {
            prerequisites.push(Prerequisite::BillingApproval);
        }
        prerequisites.push(Prerequisite::TimeoutAndRetention);
        Plan {
            task,
            mode,
            runner: match platform {
                None | Some(snapshot::Platform::LinuxAmd64) => Some("ubuntu-latest"),
                Some(_) => None,
            },
            billing,
            billing_payer: None,
            publication,
            audience,
            workflow_revision: None,
            private_destination: None,
            proposed_checkout: "read_only",
            job_permissions: None,
            timeout_seconds: None,
            retention_days: None,
            prerequisites,
        }
    }
}

impl Preparation {
    pub(crate) fn unresolved(&self) -> Option<ReadIssue> {
        if self.plan.mode == ReadMode::Offline {
            return None;
        }
        match (
            &self.target,
            &self.metadata.repository,
            &self.metadata.commit,
            &self.metadata.authentication,
        ) {
            (Some(_), Observation::Unknown { reason }, _, _) => Some(*reason),
            (Some(target), _, Observation::Unknown { reason }, _) if target.sha.is_some() => {
                Some(*reason)
            }
            (None, _, _, Authentication::CredentialIdentityUnknown { reason }) => Some(*reason),
            _ => None,
        }
    }
}

fn agent_decision(provider: Provider, visibility: Option<Visibility>) -> AgentDecision {
    use AgentStatus::*;
    use Provider::*;
    use Visibility::*;
    let (status, message) = match (provider, visibility) {
        (Codex, Some(Public)) => (
            BlockedByProviderPolicy,
            "OpenAI excludes public repositories from this Codex subscription CI workflow.",
        ),
        (Codex, Some(Private | Internal)) => (
            Unproven,
            "Codex subscription sign-in on a fresh runner remains unverified.",
        ),
        (ClaudeCode, Some(Public)) => (
            Unproven,
            "Claude Code supports subscriptions on Actions. This job still needs verified sign-in, subscription billing and private output.",
        ),
        (ClaudeCode, Some(Private | Internal)) => (
            Unproven,
            "Claude Code supports subscriptions on Actions. This job still needs verified sign-in and subscription billing.",
        ),
        (Antigravity, Some(Public)) => (
            Unproven,
            "Antigravity needs Google sign-in. Unattended subscription sign-in on a fresh public runner is unverified.",
        ),
        (Antigravity, Some(Private | Internal)) => (
            Unproven,
            "Antigravity needs Google sign-in. Unattended subscription sign-in on a fresh restricted runner is unverified.",
        ),
        (_, None) => (
            VisibilityUnverified,
            "Repository visibility and subscription eligibility are unverified. Direct agent sign-in is unavailable.",
        ),
    };
    AgentDecision { status, message }
}

#[cfg(test)]
impl Preparation {
    pub(crate) fn for_test(target: Target, metadata: Metadata, provider: Option<Provider>) -> Self {
        let task = provider.map_or(TaskIntent::Doctor, TaskIntent::Agent);
        let plan = task.plan(ReadMode::Online, &metadata, Publication::Protected, None);
        Self {
            id: None,
            target: Some(target),
            metadata,
            plan,
            snapshot: None,
            public_outputs: None,
        }
    }
}

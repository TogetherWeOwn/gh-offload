use std::io;
use std::time::Duration;

use serde_json::{Value, json};

use crate::actions::{Record as Claim, public_run};
use crate::github::ReadIssue;
use crate::github::setup::Client;
use crate::github::transport::Http;
use crate::journal::{Id, Journal};
use crate::output::{Error, Record};
use crate::request::{ReadMode, Visibility};
use crate::{status, wait};

mod stdio;

pub(crate) use stdio::serve;

const WAIT_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct Task {
    id: Id,
    command: public_run::Command,
}

impl Task {
    pub(crate) fn new(id: Id, command: public_run::Command) -> Self {
        Self { id, command }
    }

    fn identity(&self) -> Value {
        json!({
            "request_id": format!("req_{}", self.id),
            "repository": self.command.repo,
            "sha": self.command.sha,
            "publication": "public",
            "disposable": true
        })
    }

    fn start(&self) -> Record {
        public_run::dispatch(
            self.id,
            &self.command,
            ReadMode::Online,
            |journal, claim| match self.verify_public(claim) {
                Ok(()) => status::resolve(self.id, ReadMode::Online, journal, claim, None),
                Err(reason) => self.public_read_error(claim, reason).into_dispatch(),
            },
        )
    }

    fn status(&self) -> Record {
        let (journal, claim) = match self.load() {
            Ok(saved) => saved,
            Err(error) => return error.into_record(self.id),
        };
        match status::saved_binding(&journal, &claim) {
            Ok(binding) => status::refresh_bound(self.id, &claim, binding),
            Err(Error::RefreshNeedsBinding) => {
                status::resolve(self.id, ReadMode::Online, &journal, &claim, None)
            }
            Err(error) => {
                Record::status_error(self.id, Some(claim.repository().1.to_string()), error, None)
            }
        }
    }

    fn wait(&self) -> io::Result<Record> {
        match self.load() {
            Ok((journal, claim)) => wait::for_agent(self.id, WAIT_TIMEOUT, journal, claim),
            Err(error) => Ok(error.into_record(self.id).into_wait()),
        }
    }

    fn load(&self) -> Result<(Journal, Claim), TaskReadError> {
        let (journal, claim) = status::load(self.id).map_err(TaskReadError::Journal)?;
        self.command
            .verify_claim(&claim)
            .map_err(TaskReadError::Journal)?;
        self.verify_public(&claim)
            .map_err(|reason| TaskReadError::PublicRepository(claim.repository().1, reason))?;
        Ok((journal, claim))
    }

    fn verify_public(&self, claim: &Claim) -> Result<(), ReadIssue> {
        let (_, repo_id) = claim.repository();
        let http = Http::authenticated()?;
        Client::read_with(&http, |mut client| {
            let project = client.project(&self.command.repo)?;
            if project.metadata.id.nonzero() != repo_id {
                return Err(ReadIssue::IdentityMismatch);
            }
            if project.metadata.visibility != Visibility::Public {
                return Err(ReadIssue::RepositoryIneligible);
            }
            Ok(())
        })
    }

    fn public_read_error(&self, claim: &Claim, reason: ReadIssue) -> Record {
        TaskReadError::PublicRepository(claim.repository().1, reason).into_record(self.id)
    }
}

enum TaskReadError {
    Journal(Error),
    PublicRepository(std::num::NonZeroU64, ReadIssue),
}

impl TaskReadError {
    fn into_record(self, id: Id) -> Record {
        match self {
            Self::Journal(error) => Record::status_error(id, None, error, None),
            Self::PublicRepository(repo_id, reason) => Record::status_error(
                id,
                Some(repo_id.to_string()),
                Error::AgentToolReadUnavailable,
                Some(reason),
            ),
        }
    }
}

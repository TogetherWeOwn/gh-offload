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
    let local = crate::journal::request_path().and_then(|path| {
        let Some(journal) = Journal::open_existing(&path)? else {
            return Ok(None);
        };
        Ok(ClaimRecord::read(&journal, request_id)?.map(|claim| (journal, claim)))
    });
    match local {
        Ok(Some((journal, claim))) => match mode {
            Mode::Online => resolve(request_id, ReadMode::Online, &journal, &claim),
            Mode::Offline => resolve(request_id, ReadMode::Offline, &journal, &claim),
            Mode::Refresh => refresh(request_id, &journal, &claim),
        },
        Ok(None) => Record::status_error(request_id, None, Error::SubmissionMissing, None),
        Err(error) => Record::status_error(request_id, None, journal_error(error), None),
    }
}

#[cfg(unix)]
fn refresh(request_id: Id, journal: &Journal, claim: &ClaimRecord) -> Record {
    let (_, repo_id) = claim.repository();
    let binding = match claim.binding(journal) {
        Ok(Some(binding)) => binding,
        Ok(None) => {
            return Record::status_error(
                request_id,
                Some(repo_id.to_string()),
                Error::RefreshNeedsBinding,
                None,
            );
        }
        Err(error) => {
            return Record::status_error(
                request_id,
                Some(repo_id.to_string()),
                journal_error(error),
                None,
            );
        }
    };
    bound(request_id, claim, binding).with_refresh(crate::actions::observe::refresh(claim, binding))
}

#[cfg(unix)]
pub(crate) fn resolve(
    request_id: Id,
    mode: ReadMode,
    journal: &Journal,
    claim: &ClaimRecord,
) -> Record {
    let mut reader = RunReader::default();
    let result = claim.resolve(journal, |query, page| match mode {
        ReadMode::Offline => Err(ReadIssue::Offline),
        ReadMode::Online => reader.list(query, page),
    });
    let (_, repo_id) = claim.repository();
    let error =
        |code, reason| Record::status_error(request_id, Some(repo_id.to_string()), code, reason);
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

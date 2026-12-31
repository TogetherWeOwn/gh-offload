use crate::journal::Id;
use crate::output::{Error, Record};
use crate::request::ReadMode;

#[cfg(unix)]
pub(crate) fn inspect(request_id: Id, mode: ReadMode) -> Record {
    use crate::actions::{Record as ClaimRecord, Resolution};
    use crate::github::{ReadIssue, RunReader};
    use crate::journal::ClaimError;
    use crate::output::RemoteRun;

    let journal_error = |error| match error {
        ClaimError::Conflict => Error::SubmissionConflict,
        ClaimError::UnreadableClaim | ClaimError::Io(_) => Error::JournalUnavailable,
    };
    let local = locate().and_then(|journal| {
        let Some(journal) = journal else {
            return Ok(None);
        };
        Ok(ClaimRecord::read(&journal, request_id)?.map(|claim| (journal, claim)))
    });
    let (journal, claim) = match local {
        Ok(Some(pair)) => pair,
        Ok(None) => return Record::status_error(request_id, None, Error::SubmissionMissing, None),
        Err(error) => return Record::status_error(request_id, None, journal_error(error), None),
    };
    let (repository, repo_id) = claim.repository();
    let repo_id = repo_id.to_string();
    let mut reader = RunReader::default();
    let result = claim.resolve(&journal, |query, page| match mode {
        ReadMode::Offline => Err(ReadIssue::Offline),
        ReadMode::Online => reader.list(query, page),
    });
    let error =
        |code, reason| Record::status_error(request_id, Some(repo_id.clone()), code, reason);
    match result {
        Ok(Resolution::Bound(binding)) => Record::bound(
            request_id,
            repo_id,
            RemoteRun {
                run_id: binding.run_id.to_string(),
                attempt: binding.attempt,
                url: format!(
                    "https://github.com/{repository}/actions/runs/{}",
                    binding.run_id
                ),
            },
        ),
        Ok(Resolution::Uncertain(reason)) => error(Error::SubmissionUncertain, Some(reason)),
        Ok(Resolution::Conflict) => error(Error::SubmissionConflict, None),
        Err(cause) => error(journal_error(cause), None),
    }
}

#[cfg(unix)]
fn locate() -> Result<Option<crate::journal::Journal>, crate::journal::ClaimError> {
    use std::{env, path::PathBuf};

    use crate::journal::{ClaimError, Journal};

    let base = match env::var_os("GH_OFFLOAD_DATA_DIR") {
        Some(path) => PathBuf::from(path),
        None => directories::BaseDirs::new()
            .ok_or(ClaimError::UnreadableClaim)?
            .data_local_dir()
            .join("gh-offload"),
    };
    if !base.is_absolute() {
        return Err(ClaimError::UnreadableClaim);
    }
    Journal::open_existing(&base.join("journal-v1"))
}

#[cfg(not(unix))]
pub(crate) fn inspect(request_id: Id, _mode: ReadMode) -> Record {
    Record::status_error(request_id, None, Error::JournalUnsupported, None)
}

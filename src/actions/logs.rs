use std::borrow::Cow;
use std::num::NonZeroU64;

use serde::Serialize;

use super::observe::Observer;
use crate::github::ReadIssue;
use crate::github::transport::logs::LOG_LIMIT;
use crate::journal::Id;
use crate::output::{Error, Record};
use crate::status;

#[derive(Serialize)]
pub(crate) struct PublicLogs {
    pub(crate) job_id: String,
    pub(crate) text: String,
    pub(crate) truncated: bool,
    pub(crate) utf8_replaced: bool,
}

pub(crate) fn read(id: Id) -> Record {
    let (journal, claim) = match status::load(id) {
        Ok(saved) => saved,
        Err(error) => return Record::status_error(id, None, error, None).into_logs(),
    };
    let (_, repo_id) = claim.repository();
    let local_error =
        |error| Record::status_error(id, Some(repo_id.to_string()), error, None).into_logs();
    let binding = match status::saved_binding(&journal, &claim) {
        Ok(binding) => binding,
        Err(error) => return local_error(error),
    };
    let record = status::bound(id, &claim, binding).into_logs();
    let result = (|| {
        let observer = Observer::for_public_logs(&claim, binding)?;
        let timeline = observer.read(|| Ok(None))?;
        if timeline.terminal()?.is_none() {
            return Err(ReadIssue::PublicLogPending);
        }
        let job = timeline.public_log_job()?;
        Ok(PublicLogs::from_bytes(job, observer.log_bytes(job)?))
    })();

    match status::saved_binding(&journal, &claim) {
        Ok(current) if current == binding => record.with_logs(result),
        Ok(_) => local_error(Error::SubmissionConflict),
        Err(error) => local_error(error),
    }
}

impl PublicLogs {
    fn from_bytes(job: NonZeroU64, mut bytes: Vec<u8>) -> Self {
        let truncated = bytes.len() > LOG_LIMIT;
        bytes.truncate(LOG_LIMIT);
        let decoded = String::from_utf8_lossy(&bytes);
        let utf8_replaced = matches!(decoded, Cow::Owned(_));
        Self {
            job_id: job.to_string(),
            text: display_text(&decoded),
            truncated,
            utf8_replaced,
        }
    }
}

pub(crate) fn display_text(decoded: &str) -> String {
    let mut text = String::with_capacity(decoded.len());
    for ch in decoded.replace("\r\n", "\n").chars() {
        match ch {
            '\n' => text.push(ch),
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => {
                text.extend(ch.escape_default());
            }
            ch if ch.is_control() => text.extend(ch.escape_default()),
            _ => text.push(ch),
        }
    }
    text.replace("::", "\\x3a\\x3a").replace("##[", "\\x23#[")
}

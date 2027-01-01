mod inspect;

use std::ffi::OsString;
use std::io::{self, Write};

use crate::output::{Error, Format};
use crate::request::CommitSha;
use inspect::{CHOICES, Failure, Report};
use serde_json::{Value, json};

pub(crate) fn parse(args: &[OsString]) -> Result<CommitSha, Error> {
    let Some((action, options)) = args.split_first() else {
        return Err(Error::InvalidOption);
    };
    if action != "inspect" {
        return Err(Error::InvalidOption);
    }
    let raw = match options {
        [] => return Err(Error::FullCommitRequired),
        [flag, value] if flag == "--sha" => value.to_str(),
        [flag] if flag == "--sha" => return Err(Error::FullCommitRequired),
        [inline] => inline.to_str().and_then(|s| s.strip_prefix("--sha=")),
        _ => return Err(Error::InvalidOption),
    };
    raw.and_then(CommitSha::parse)
        .ok_or(Error::FullCommitRequired)
}

pub(crate) fn run(sha: CommitSha, format: Format, out: &mut impl Write) -> io::Result<u8> {
    let base = sha.as_str();
    let result = inspect::inspect(base);
    let code = if result.is_ok() { 0 } else { 2 };
    match format {
        Format::Terminal => match result {
            Ok(report) => report.write(base, out)?,
            Err(Failure(_, message)) => writeln!(out, "{message}")?,
        },
        Format::Json | Format::Jsonl => {
            let mut record = json!({
                "schema_version": 1, "phase": "source_inspect", "backend": "local",
                "request_id": null, "repo_id": null, "snapshot_digest": null,
                "remote": null, "exit_code": null, "outputs": [], "error": null,
                "next_action": null, "outcome": "inspected", "source": null
            });
            if matches!(format, Format::Jsonl) {
                record["sequence"] = json!(1);
                record["event"] = json!("result");
            }
            match result {
                Ok(report) => record["source"] = source(base, report),
                Err(Failure(code, message)) => {
                    record["outcome"] = json!("refused");
                    record["error"] = json!({"code": code, "message": message});
                }
            }
            serde_json::to_writer(&mut *out, &record)?;
            writeln!(out)?;
        }
    }
    Ok(code)
}

fn source(base: &str, report: Report) -> Value {
    let required = report.decision_required(base);
    let changes = report.changes;
    json!({
        "sha": base, "head": report.head, "offline": true, "push_state": "unknown",
        "remote_availability": "unknown", "shallow": report.shallow,
        "head_only_commits": report.head_only, "base_only_commits": report.base_only,
        "decision_required": required, "choices": if required { &CHOICES[..] } else { &[] },
        "committed": entries(changes.committed),
        "staged": entries(changes.staged),
        "unstaged": entries(changes.unstaged),
        "untracked": entries(changes.untracked),
        "conflicts": entries(changes.conflicts),
    })
}

fn entries(changes: Vec<inspect::Change>) -> Vec<Value> {
    changes
        .into_iter()
        .map(|change| {
            json!({
                "status": change.status,
                "path": change.path,
                "previous_path": change.previous_path,
                "kind": change.kind,
            })
        })
        .collect()
}

//! A Worker binding proves that GitHub accepted dispatch. GitHub can still
//! refuse to allocate a runner, leaving the Worker waiting for a claim.

use super::*;
use crate::{github::transport::Http, request::Repository};

const WORKFLOW: &str = ".github/workflows/gh-offload-private.yml";

#[derive(PartialEq, Debug)]
enum Attempt {
    Active,
    Finished,
    BillingBlocked,
}

pub(super) fn bound_state(status: &Value) -> Result<&str> {
    match status["state"].as_str() {
        Some(state @ ("bound" | "running" | "succeeded" | "failed" | "cancelled")) => Ok(state),
        _ => Err(BAD_BINDING),
    }
}

pub(super) fn status(
    saved: &Saved,
    run: u64,
    record: &mut Value,
    refresh: impl FnOnce() -> Result<Value>,
) -> Result<&'static str> {
    let http = Http::authenticated().ok();
    let attempt = observe(saved, run, |path| {
        // Keep the last successful response. Only the next GitHub read must
        // wait for quota. Refreshing private storage is independent of it.
        let http = http.as_ref().filter(|client| !client.exhausted())?;
        let bytes = http
            .run_metadata(path, std::time::Duration::from_secs(5))
            .ok()?;
        serde_json::from_slice(&bytes).ok()
    });
    report(attempt, saved, run, record, refresh)
}

fn report(
    attempt: Option<Attempt>,
    saved: &Saved,
    run: u64,
    record: &mut Value,
    refresh: impl FnOnce() -> Result<Value>,
) -> Result<&'static str> {
    match attempt {
        None => {
            record["next_action"] = json!(
                "Only the private storage state is available. Check the original GitHub attempt and retry status with Actions read access. Do not resubmit."
            );
            return Ok("observed");
        }
        Some(Attempt::Active) => return Ok("observed"),
        _ => {}
    }
    // Completion may have reached storage during the GitHub reads.
    let latest = refresh()?;
    saved.verify(&latest, run)?;
    let state = bound_state(&latest)?;
    record["state"] = json!(state);
    if matches!(state, "succeeded" | "failed" | "cancelled") {
        return Ok("observed");
    }
    if state == "bound" && attempt == Some(Attempt::BillingBlocked) {
        record["next_action"] = json!(
            "GitHub could not start the private runner. Check Actions billing and spending limits with the account owner. Keep the original request ID and do not resubmit automatically."
        );
        return Err("github_billing_blocked");
    }
    record["next_action"] = json!(
        "The original GitHub attempt ended without a final private result. Check private events and saved work before deciding whether to start a new task."
    );
    Err("private_result_missing")
}

fn observe(saved: &Saved, run: u64, mut get: impl FnMut(&str) -> Option<Value>) -> Option<Attempt> {
    let identity = &saved.identity;
    let (workflow, branch) = identity.workflow_ref.rsplit_once("@refs/heads/")?;
    let repo = Repository::parse(workflow.strip_suffix(WORKFLOW)?.strip_suffix('/')?).ok()?;
    let repo = repo.as_str();
    let path = format!("/repos/{repo}/actions/runs/{run}/attempts/1");
    let attempt = get(&path)?;
    if attempt["id"] != run
        || attempt["run_attempt"] != 1
        || attempt["event"] != "workflow_dispatch"
        || attempt["path"] != WORKFLOW
        || attempt["actor"]["id"] != identity.actor_id.parse::<u64>().ok()?
        || attempt["repository"]["id"] != identity.repository_id.parse::<u64>().ok()?
        || attempt["repository"]["private"] != true
        || attempt["repository"]["full_name"] != repo
        || attempt["head_sha"] != identity.workflow_sha
        || attempt["head_branch"] != branch
        || attempt["display_title"] != format!("private {}", saved.worker)
    {
        return None;
    }
    match attempt["status"].as_str()? {
        "completed" if attempt["conclusion"] == "failure" => {}
        "completed" => return Some(Attempt::Finished),
        "queued" | "requested" | "waiting" | "pending" | "in_progress" => {
            return Some(Attempt::Active);
        }
        _ => return None,
    }
    let mut blocked = || -> Option<bool> {
        let page = get(&format!("{path}/jobs?per_page=2"))?;
        let [job] = page["jobs"].as_array()?.as_slice() else {
            return None;
        };
        let id = job["id"].as_u64()?;
        if page["total_count"] != 1
            || job["run_id"] != run
            || job["run_attempt"] != 1
            || job["head_sha"] != identity.workflow_sha
            || job["name"] != "private-task"
            || job["status"] != "completed"
            || job["conclusion"] != "failure"
            || !job["steps"].as_array()?.is_empty()
            || job["check_run_url"]
                != format!("https://api.github.com/repos/{repo}/check-runs/{id}")
        {
            return None;
        }
        let notes = get(&format!(
            "/repos/{repo}/check-runs/{id}/annotations?per_page=100"
        ))?;
        Some(notes.as_array()?.iter().any(|note| {
            note["annotation_level"] == "failure" && note["path"] == ".github"
                && note["message"].as_str().is_some_and(|text| text.starts_with(
                    "The job was not started because recent account payments have failed or your spending limit needs to be increased."
                ))
        }))
    };
    Some(if blocked() == Some(true) {
        Attempt::BillingBlocked
    } else {
        Attempt::Finished
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved() -> Saved {
        Saved {
            worker: "d".repeat(32),
            storage: "https://example.net".into(),
            selected: vec![],
            identity: Identity {
                repository_id: "2".into(),
                actor_id: "4".into(),
                workflow_ref: format!("Example/Test/{WORKFLOW}@refs/heads/main"),
                workflow_sha: "a".repeat(40),
            },
        }
    }

    fn fixture(change: impl FnOnce(&mut Value, &mut Value, &mut Value)) -> [Value; 3] {
        let saved = saved();
        let mut run = json!({
            "id":9,"run_attempt":1,"event":"workflow_dispatch","path":WORKFLOW,
            "actor":{"id":4},"repository":{"id":2,"private":true,"full_name":"Example/Test"},
            "head_sha":saved.identity.workflow_sha,"head_branch":"main",
            "display_title":format!("private {}",saved.worker),"status":"completed","conclusion":"failure"
        });
        let mut job = json!({
            "id":8,"run_id":9,"run_attempt":1,"head_sha":saved.identity.workflow_sha,"name":"private-task",
            "status":"completed","conclusion":"failure","steps":[],
            "check_run_url":"https://api.github.com/repos/Example/Test/check-runs/8"
        });
        let mut notes = json!([{
            "message":"The job was not started because recent account payments have failed or your spending limit needs to be increased. synthetic sensitive detail",
            "annotation_level":"failure","path":".github"
        }]);
        change(&mut run, &mut job, &mut notes);
        [run, json!({"total_count":1,"jobs":[job]}), notes]
    }

    fn observe_fixture(change: impl FnOnce(&mut Value, &mut Value, &mut Value)) -> Option<Attempt> {
        let [run, jobs, notes] = fixture(change);
        observe(&saved(), 9, |path| match path {
            "/repos/Example/Test/actions/runs/9/attempts/1" => Some(run.clone()),
            "/repos/Example/Test/actions/runs/9/attempts/1/jobs?per_page=2" => Some(jobs.clone()),
            "/repos/Example/Test/check-runs/8/annotations?per_page=100" => {
                (!notes.is_null()).then(|| notes.clone())
            }
            other => panic!("unexpected lookup {other}"),
        })
    }

    #[test]
    fn last_api_response_preserves_evidence_and_allows_storage_refresh() {
        use crate::actions::public_run::tests::{Reply, loopback};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let saved = saved();
        let mut bound = json!(saved.identity);
        bound["run_id"] = json!("9");
        bound["run_attempt"] = json!("1");
        for (limit, conclusion, latest, expected) in [
            (1, "success", "succeeded", Ok("observed")),
            (1, "success", "bound", Err("private_result_missing")),
            (1, "failure", "failed", Ok("observed")),
            (2, "failure", "bound", Err("private_result_missing")),
            (3, "failure", "bound", Err("github_billing_blocked")),
            (3, "failure", "cancelled", Ok("observed")),
        ] {
            let replies = fixture(|run, _, _| run["conclusion"] = json!(conclusion));
            let calls = AtomicUsize::new(0);
            loopback(
                |_, _, n, _| {
                    let index = calls.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(n, 1);
                    assert!(index < limit);
                    let headers = if index + 1 == limit {
                        "X-RateLimit-Remaining: 0\r\n"
                    } else {
                        ""
                    };
                    Reply::Http(200, headers.into(), replies[index].to_string().into_bytes())
                },
                |ep| {
                    let mut record = json!({"state":"bound"});
                    let result = ep.scope(|| {
                        status(&saved, 9, &mut record, || {
                            Ok(json!({"state":latest,"bound":bound}))
                        })
                    });
                    assert_eq!(calls.load(Ordering::SeqCst), limit);
                    assert_eq!(result, expected);
                    assert_eq!(record["state"], latest);
                    assert!(record["exit_code"].is_null());
                },
            );
        }
    }

    #[test]
    fn only_a_matching_pre_start_failure_can_report_billing() {
        assert_eq!(observe_fixture(|_, _, _| {}), Some(Attempt::BillingBlocked));
        assert_eq!(observe_fixture(|r, _, _| r["run_attempt"] = json!(2)), None);
        assert_eq!(
            observe_fixture(|r, _, _| r["head_sha"] = json!("b".repeat(40))),
            None
        );
        assert_eq!(
            observe_fixture(|r, _, _| r["repository"]["private"] = json!(false)),
            None
        );
        assert_eq!(
            observe_fixture(|r, _, _| r["status"] = json!("queued")),
            Some(Attempt::Active)
        );
        assert_eq!(
            observe_fixture(|_, j, _| j["steps"] = json!([{}])),
            Some(Attempt::Finished)
        );
        assert_eq!(
            observe_fixture(|_, j, _| j["check_run_url"] = json!("https://example.org/8")),
            Some(Attempt::Finished)
        );
        assert_eq!(
            observe_fixture(|_, _, n| *n = Value::Null),
            Some(Attempt::Finished)
        );
        assert_eq!(
            observe_fixture(|_, _, n| n[0]["message"] = json!("unrelated failure")),
            Some(Attempt::Finished)
        );
    }

    #[test]
    fn rejects_unrecognized_worker_state_before_copying_it_to_the_record() {
        let saved = saved();
        let mut bound = json!(saved.identity);
        bound["run_id"] = json!("9");
        bound["run_attempt"] = json!("1");
        for bad in [json!("private detail"), json!("pending"), Value::Null] {
            let value = json!({"state":bad,"bound":bound});
            assert_eq!(bound_state(&value), Err(BAD_BINDING));
            let mut record = json!({"state":"running"});
            assert_eq!(
                report(Some(Attempt::Finished), &saved, 9, &mut record, || Ok(
                    value
                )),
                Err(BAD_BINDING)
            );
            assert_eq!(record, json!({"state":"running"}));
        }
    }

    #[test]
    fn late_completion_takes_precedence_and_no_diagnostic_escapes() {
        let saved = saved();
        let mut bound = json!(saved.identity);
        bound["run_id"] = json!("9");
        bound["run_attempt"] = json!("1");
        for (state, expected) in [
            ("bound", Err("github_billing_blocked")),
            ("running", Err("private_result_missing")),
            ("cancelled", Ok("observed")),
            ("failed", Ok("observed")),
            ("succeeded", Ok("observed")),
        ] {
            let mut record = json!({"state":"bound"});
            let result = report(
                observe_fixture(|_, _, _| {}),
                &saved,
                9,
                &mut record,
                || Ok(json!({"state":state,"bound":bound})),
            );
            assert_eq!(result, expected);
            assert_eq!(record["state"], state);
            assert!(record["exit_code"].is_null());
            assert!(!record.to_string().contains("sensitive detail"));
        }
        let mut record = json!({"state":"bound"});
        assert_eq!(
            report(None, &saved, 9, &mut record, || panic!()),
            Ok("observed")
        );
        assert!(record["next_action"].is_string());
        assert_eq!(
            report(Some(Attempt::Finished), &saved, 9, &mut record, || Ok(
                json!({"state":"succeeded"})
            )),
            Err(BAD_BINDING)
        );
    }
}

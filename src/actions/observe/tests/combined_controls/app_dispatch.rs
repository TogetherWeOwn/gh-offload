use sha2::{Digest, Sha256};

use super::*;
use crate::actions::public_run::tests::repo;

const APP: &str = "/apps/synthetic-runner";
const BOT: &str = "/users/synthetic-runner%5Bbot%5D";
const INSTALLATION: &str = "/installation/repositories?per_page=2";
const PROJECT: &str = "/repos/example/checks";
const BOT_ID: u64 = 657;

const DISPATCH_ARGS: &[&str] = &[
    "run",
    "--public",
    "--disposable",
    "--detach",
    "--github-app-installation",
    "--repo",
    REPO,
    "--sha",
    SOURCE_SHA,
    "--request-id",
    ID,
    "--json",
    "--",
    COMMAND,
    APPROVED_ARG,
];

fn grant() -> Value {
    let token_sha256: String = Sha256::digest(TOKEN.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    json!({
        "version": 1,
        "identity": {
            "app_id": 707, "app_owner_id": 824, "installation_id": 935, "repository_owner_id": 146
        },
        "repository_id": 11,
        "app_slug": "synthetic-runner",
        "expires_at": (OffsetDateTime::now_utc() + time::Duration::minutes(20))
            .format(&Rfc3339).unwrap(),
        "token_sha256": token_sha256,
        "permissions": {
            "actions": "write", "administration": "read", "contents": "read", "metadata": "read"
        }
    })
}

fn installed_repo() -> Value {
    json!({
        "id": 11, "full_name": REPO, "owner": {"id": 146}, "private": false, "fork": false
    })
}

fn app_metadata(path: &str) -> ApiReply {
    match path {
        "/user" => panic!("installation mode tried the user endpoint"),
        PROJECT => {
            let mut repo = repo();
            repo.as_object_mut().unwrap().remove("permissions");
            ApiReply::json(repo)
        }
        INSTALLATION => {
            ApiReply::json(json!({"total_count": 1, "repositories": [installed_repo()]}))
        }
        APP => ApiReply::json(json!({
            "id": 707, "slug": "synthetic-runner", "owner": {"id": 824},
            "permissions": { "actions": "write", "contents": "write" }
        })),
        BOT => {
            ApiReply::json(json!({"id": BOT_ID, "login": "synthetic-runner[bot]", "type": "Bot"}))
        }
        path if path.contains("/git/blobs/") => {
            let workflow = WorkflowPolicy::new(
                REPO,
                11.try_into().unwrap(),
                BOT_ID.try_into().unwrap(),
                "main",
                Some(SOURCE_SHA),
            )
            .unwrap()
            .render();
            ApiReply::Http(200, String::new(), workflow.into_bytes())
        }
        _ => metadata(path, true),
    }
}

fn app_cli(endpoint: &Endpoint, grant: Option<&Value>, args: &[&str], code: i32) -> Value {
    let mut child = cli_process(endpoint, None, args);
    if let Some(grant) = grant {
        child.env("GH_OFFLOAD_TRUSTED_APP_GRANT", grant.to_string());
    }
    let output = check_output(child.output().unwrap(), args, code);
    assert!(!output.contains("token_sha256"));
    json_record(&output)
}

fn with_field(mut value: Value, pointer: &str, replacement: Value) -> Value {
    *value.pointer_mut(pointer).unwrap() = replacement;
    value
}

#[test]
fn github_app_refuses_untrusted_grants_and_changed_preflight() {
    let valid = grant();
    let mut missing = valid.clone();
    missing["permissions"]
        .as_object_mut()
        .unwrap()
        .remove("actions");
    let mut oversized_grant = valid.clone();
    oversized_grant["permissions"]["issues"] = json!("write");
    let mut caller_actor = valid.clone();
    caller_actor["actor_id"] = json!(BOT_ID);
    loopback_with_auth(
        || true,
        |_, path, _, _| panic!("untrusted handoff requested {path}"),
        |endpoint| {
            let result = app_cli(
                endpoint,
                Some(&valid),
                &["doctor", "--github-app-installation", "--json"],
                2,
            );
            assert_eq!(result["error"]["code"], "invalid_option");
            for input in [
                None,
                Some(missing),
                Some(oversized_grant),
                Some(caller_actor),
                Some(with_field(
                    valid.clone(),
                    "/permissions/actions",
                    json!("read"),
                )),
                Some(with_field(
                    valid.clone(),
                    "/token_sha256",
                    json!("0".repeat(64)),
                )),
                Some(with_field(
                    valid.clone(),
                    "/expires_at",
                    json!("2025-01-01T00:00:00Z"),
                )),
                Some(with_field(
                    valid.clone(),
                    "/app_slug",
                    json!("../malformed"),
                )),
            ] {
                let result = app_cli(endpoint, input.as_ref(), DISPATCH_ARGS, 2);
                assert_eq!(result["error"]["reason"], "installation_grant_unverified");
                assert!(!endpoint.journal.exists());
            }
        },
    );

    loopback_with_auth(
        || true,
        |_, path, _, _| {
            assert_eq!(path, "/user");
            ApiReply::Http(403, String::new(), vec![])
        },
        |endpoint| {
            let without_opt_in: Vec<_> = DISPATCH_ARGS
                .iter()
                .copied()
                .filter(|flag| *flag != "--github-app-installation")
                .collect();
            let result = app_cli(endpoint, Some(&valid), &without_opt_in, 2);
            assert_eq!(result["error"]["reason"], "forbidden");
            assert!(!endpoint.journal.exists());
        },
    );

    let mut private = repo();
    private["private"] = json!(true);
    private["visibility"] = json!("private");
    for (route, call, reply, reason) in [
        (PROJECT, 1, private, "repository_ineligible"),
        (
            PROJECT,
            1,
            with_field(repo(), "/fork", json!(true)),
            "repository_ineligible",
        ),
        (
            INSTALLATION,
            1,
            json!({"total_count": 0, "repositories": []}),
            "installation_repository_unverified",
        ),
        (
            INSTALLATION,
            1,
            json!({
                "total_count": 1, "repositories": [with_field(installed_repo(), "/id", json!(48))]
            }),
            "installation_repository_unverified",
        ),
        (
            INSTALLATION,
            1,
            json!({
                "total_count": 2, "repositories": [installed_repo(), installed_repo()]
            }),
            "installation_repository_unverified",
        ),
        (
            INSTALLATION,
            2,
            json!({
                "total_count": 1, "repositories": [with_field(installed_repo(), "/owner/id", json!(147))]
            }),
            "installation_repository_unverified",
        ),
        (
            APP,
            1,
            json!({"id": 708, "slug": "synthetic-runner", "owner": {"id": 824}}),
            "identity_mismatch",
        ),
        (
            APP,
            1,
            json!({"id": 707, "slug": "synthetic-runner", "owner": {"id": 825}}),
            "identity_mismatch",
        ),
        (
            BOT,
            1,
            json!({"id": 658, "login": "synthetic-runner[bot]", "type": "Bot"}),
            "workflow_drift",
        ),
        (
            BOT,
            2,
            json!({"id": 658, "login": "synthetic-runner[bot]", "type": "Bot"}),
            "changed",
        ),
        (
            BOT,
            1,
            json!({"id": BOT_ID, "login": "synthetic-runner[bot]", "type": "User"}),
            "identity_mismatch",
        ),
        (
            "/repos/example/checks/actions/permissions",
            2,
            json!({"enabled": false}),
            "actions_disabled",
        ),
        (
            "/repos/example/checks/git/ref/heads/main",
            2,
            json!({
                "ref": "refs/heads/main", "object": {"type": "commit", "sha": SOURCE_SHA}
            }),
            "changed",
        ),
    ] {
        loopback_with_auth(
            || true,
            |_, path, count, _| {
                assert_ne!(path, DISPATCH);
                if path == route && count == call {
                    return ApiReply::json(reply.clone());
                }
                app_metadata(path)
            },
            |endpoint| {
                let result = app_cli(endpoint, Some(&valid), DISPATCH_ARGS, 2);
                assert_eq!(result["error"]["reason"], reason, "{route} call {call}");
                assert!(!endpoint.journal.join(format!("{ID}.claim")).exists());
                assert!(!endpoint.journal.join(format!("{ID}.run")).exists());
            },
        );
    }
}

fn completed_run(created_at: &Mutex<Option<String>>) -> Value {
    let mut result = run("completed", Some("failure"));
    result["actor"] = json!({"id": BOT_ID, "type": "Bot"});
    result["triggering_actor"] = result["actor"].clone();
    result["created_at"] = json!(*created_at.lock().unwrap());
    result["repository"]["private"] = json!(false);
    result["head_repository"]["private"] = json!(false);
    result
}

#[test]
fn github_app_accepted_reply_cannot_bind_an_unverified_run() {
    for (pointer, value) in [
        ("/actor/id", json!(658)),
        ("/triggering_actor/id", json!(658)),
        ("/repository/private", json!(true)),
        ("/id", json!(422)),
    ] {
        let created_at = Mutex::new(None);
        loopback_with_auth(
            || true,
            |_, path, count, _| match path {
                DISPATCH => {
                    assert_eq!(count, 1);
                    *created_at.lock().unwrap() =
                        Some(OffsetDateTime::now_utc().format(&Rfc3339).unwrap());
                    ack(421)
                }
                path if path.starts_with("/repos/example/checks/actions/workflows/33/runs?") => {
                    let run = with_field(completed_run(&created_at), pointer, value.clone());
                    ApiReply::json(json!({"total_count": 1, "workflow_runs": [run]}))
                }
                _ => app_metadata(path),
            },
            |endpoint| {
                let grant = grant();
                for args in [DISPATCH_ARGS, &["status", ID, "--json"]] {
                    let result = app_cli(endpoint, Some(&grant), args, 3);
                    assert_eq!(result["error"]["code"], "submission_conflict");
                    assert!(result["remote"].is_null());
                }
                assert!(!endpoint.journal.join(format!("{ID}.run")).exists());
            },
        );
    }
}

#[test]
fn github_app_public_dispatch_status_and_wait_over_loopback() {
    for lost_reply in [false, true] {
        let created_at = Mutex::new(None);
        let visible = AtomicBool::new(!lost_reply);
        let stall_inventory = AtomicBool::new(false);
        let jobs = jobs_path(1);
        let command = json!({"state": "exited", "exit_code": 17});
        let mut receipt = verified_wait::receipt(command.clone());
        receipt["actor_id"] = json!(BOT_ID.to_string());
        let ([artifacts, archive], receipt_storage) = verified_wait::transfer(&receipt);
        loopback_with_auth(
            || true,
            |endpoint, path, count, body| match path {
                DISPATCH => {
                    assert_eq!(count, 1, "repeated start sent another POST");
                    assert!(endpoint.journal.join(format!("{ID}.claim")).is_file());
                    assert_eq!(body["inputs"]["marker"], ID);
                    let request: Value =
                        serde_json::from_str(body["inputs"]["request"].as_str().unwrap()).unwrap();
                    assert_eq!(request["argv"], json!([COMMAND, APPROVED_ARG]));
                    assert_eq!(request["actor_id"], BOT_ID.to_string());
                    assert_eq!(request["source_sha"], SOURCE_SHA);
                    assert_eq!(request["publication"], "public");
                    assert_eq!(request.as_object().unwrap().len(), 11);
                    assert!(!body.to_string().contains(TOKEN));
                    *created_at.lock().unwrap() =
                        Some(OffsetDateTime::now_utc().format(&Rfc3339).unwrap());
                    if lost_reply { ApiReply::Drop } else { ack(421) }
                }
                path if path.starts_with("/repos/example/checks/actions/workflows/33/runs?") => {
                    if visible.load(Ordering::Acquire) {
                        ApiReply::json(
                            json!({"total_count": 1, "workflow_runs": [completed_run(&created_at)]}),
                        )
                    } else {
                        ApiReply::json(json!({"total_count": 0, "workflow_runs": []}))
                    }
                }
                RUN => ApiReply::json(completed_run(&created_at)),
                INSTALLATION if stall_inventory.load(Ordering::Acquire) => ApiReply::Timeout,
                path if path == jobs => ApiReply::json(
                    json!({"total_count": 1, "jobs": [verified_wait::completed_job("failure", "failure", None)]}),
                ),
                path if path == artifacts.path || path == archive.path => {
                    assert_eq!(count, 1);
                    let reply = if path == artifacts.path {
                        &artifacts
                    } else {
                        &archive
                    };
                    ApiReply::Http(reply.status, reply.headers.clone(), reply.body.clone())
                }
                _ => app_metadata(path),
            },
            |endpoint| {
                let grant = grant();
                if lost_reply {
                    let started = mcp_with_grant(
                        endpoint,
                        None,
                        APPROVED_ARG,
                        &[
                            INITIALIZE,
                            INITIALIZED,
                            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"start","arguments":{"actor_id":657}}}"#,
                            APP_START,
                            APP_START,
                            APP_STATUS,
                        ],
                        Some(&grant),
                    );
                    assert_eq!(started[1]["error"]["code"], -32602);
                    assert_eq!(
                        tool_result(&started[2], json!(3), true)["error"]["code"],
                        "submission_uncertain"
                    );
                    assert_eq!(
                        tool_result(&started[3], json!(3), true)["error"]["reason"],
                        "no_matching_run"
                    );
                    assert_eq!(
                        tool_result(&started[4], json!(4), true)["error"]["reason"],
                        "no_matching_run"
                    );
                    assert!(!endpoint.journal.join(format!("{ID}.run")).exists());
                    visible.store(true, Ordering::Release);
                    let denied = app_cli(endpoint, None, &["status", ID, "--json"], 3);
                    assert_eq!(denied["error"]["reason"], "installation_grant_unverified");
                    let other_installation =
                        with_field(grant.clone(), "/identity/installation_id", json!(936));
                    let denied = app_cli(
                        endpoint,
                        Some(&other_installation),
                        &["status", ID, "--json"],
                        3,
                    );
                    assert_eq!(denied["error"]["reason"], "identity_mismatch");
                    assert!(!endpoint.journal.join(format!("{ID}.run")).exists());
                } else {
                    let sent = app_cli(endpoint, Some(&grant), DISPATCH_ARGS, 0);
                    assert_eq!(sent["remote"]["run_id"], "421");
                }

                let without_opt_in: Vec<_> = DISPATCH_ARGS
                    .iter()
                    .copied()
                    .filter(|flag| *flag != "--github-app-installation")
                    .collect();
                let conflict = app_cli(endpoint, Some(&grant), &without_opt_in, 3);
                assert_eq!(conflict["error"]["code"], "submission_conflict");

                let status = app_cli(endpoint, Some(&grant), &["status", ID, "--json"], 0);
                assert_eq!(status["remote"]["run_id"], "421");
                assert_eq!(status["remote"]["attempt"], 1);
                let repeated = app_cli(endpoint, Some(&grant), DISPATCH_ARGS, 0);
                assert_eq!(repeated["remote"], status["remote"]);
                if !lost_reply {
                    stall_inventory.store(true, Ordering::Release);
                    let timed_out = app_cli(
                        endpoint,
                        Some(&grant),
                        &["wait", ID, "--timeout=1", "--json"],
                        3,
                    );
                    assert_eq!(timed_out["error"]["reason"], "wait_timed_out");
                    assert_eq!(timed_out["remote"]["run_id"], status["remote"]["run_id"]);
                    assert_eq!(timed_out["remote"]["attempt"], status["remote"]["attempt"]);
                    stall_inventory.store(false, Ordering::Release);
                }
                with_storage_endpoint(receipt_storage, |address| {
                    let result = mcp_with_grant(
                        endpoint,
                        Some(address),
                        APPROVED_ARG,
                        &[INITIALIZE, INITIALIZED, APP_STATUS, APP_WAIT],
                        Some(&grant),
                    );
                    let status = tool_result(&result[1], json!(4), false);
                    assert_eq!(status["provider"]["conclusion"], "failure");
                    let waited = tool_result(&result[2], json!("receipt"), true);
                    assert_eq!(waited["command"], command);
                    assert_eq!(waited["exit_code"], 17);
                    assert_eq!(waited["collection"]["state"], "verified");
                });
                let waited = app_cli(endpoint, Some(&grant), &["wait", ID, "--json"], 17);
                assert_eq!(waited["command"], command);
                for bytes in journal_files(endpoint).values() {
                    let text = String::from_utf8_lossy(bytes);
                    assert!(!text.contains(TOKEN));
                    assert!(!text.contains(grant["token_sha256"].as_str().unwrap()));
                    assert!(!text.contains(APPROVED_ARG));
                }
            },
        );
    }
}

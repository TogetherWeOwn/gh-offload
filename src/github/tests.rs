use serde_json::{Value, json};

use super::*;
use crate::{output::Record, policy::Preparation};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn target() -> Target {
    Target {
        repo: Repository::parse("Example/Fixture").ok().unwrap(),
        sha: CommitSha::parse(SHA),
    }
}

fn repo(visibility: &str, private: bool) -> Value {
    json!({
        "id": 42, "full_name": "example/fixture", "default_branch": "main",
        "visibility": visibility, "private": private, "fork": false, "archived": false
    })
}

fn inspect(repo: Value, workflow_state: &str) -> Metadata {
    read(Some(&target()), true, false, |endpoint| match endpoint {
        Endpoint::Repository(_) => Ok(repo.to_string().into_bytes()),
        Endpoint::Commit(_, _) => Ok(SHA.as_bytes().to_vec()),
        Endpoint::Workflow(_) => Ok(json!({
            "id": 75, "path": WORKFLOW_PATH, "state": workflow_state
        })
        .to_string()
        .into_bytes()),
        Endpoint::User => panic!("a public preview unexpectedly checked user identity"),
    })
}

#[test]
fn public_reads_resolve_exact_source_without_authentication() {
    let checked = inspect(repo("public", false), "active");
    let value = serde_json::to_value(&checked).unwrap();
    assert_eq!(value["authentication"]["state"], "anonymous");
    assert_eq!(value["repository"]["value"]["visibility"], "public");
    assert_eq!(checked.repository.value().unwrap().id.to_string(), "42");
    assert_eq!(value["commit"]["value"], "exact_sha_returned");
    assert_eq!(value["workflow"]["value"]["state"], "active");
}

#[test]
fn renamed_ambiguous_or_inaccessible_repositories_stop_dependent_reads() {
    let mut renamed = repo("public", false);
    renamed["full_name"] = json!("Another/Fixture");
    let mut conflicting = repo("private", false);
    conflicting["id"] = json!(999);
    for (response, reason) in [
        (Ok(renamed.to_string().into_bytes()), "identity_mismatch"),
        (Ok(conflicting.to_string().into_bytes()), "invalid_response"),
        (
            Err(ReadIssue::MissingOrInaccessible),
            "missing_or_inaccessible",
        ),
        (Err(ReadIssue::Redirected), "redirected"),
    ] {
        let checked = read(Some(&target()), true, false, |endpoint| {
            assert_eq!(endpoint.path(), "/repos/Example/Fixture");
            response.clone()
        });
        let value = serde_json::to_value(checked).unwrap();
        assert_eq!(value["repository"]["reason"], reason);
        assert_eq!(value["commit"]["reason"], "repository_unresolved");
        assert_eq!(value["workflow"]["reason"], "repository_unresolved");
    }
}

#[test]
fn different_or_malformed_commit_metadata_never_confirms_the_requested_sha() {
    let checked = read(Some(&target()), false, false, |endpoint| match endpoint {
        Endpoint::Repository(_) => Ok(repo("public", false).to_string().into_bytes()),
        Endpoint::Commit(_, _) => Ok(b"1111111111111111111111111111111111111111".to_vec()),
        _ => panic!("unexpected endpoint in commit preview"),
    });
    let value = serde_json::to_value(checked).unwrap();
    assert_eq!(value["commit"]["reason"], "identity_mismatch");
}

#[test]
fn opted_in_app_credential_can_read_a_private_repo_with_user_identity_unknown() {
    let checked = read(Some(&target()), true, true, |endpoint| match endpoint {
        Endpoint::User => Err(ReadIssue::Forbidden),
        Endpoint::Repository(_) => Ok(repo("private", true).to_string().into_bytes()),
        Endpoint::Commit(_, _) => Ok(SHA.as_bytes().to_vec()),
        Endpoint::Workflow(_) => Err(ReadIssue::MissingOrInaccessible),
    });
    let value = serde_json::to_value(checked).unwrap();
    assert_eq!(
        value["authentication"]["state"],
        "credential_identity_unknown"
    );
    assert_eq!(value["repository"]["value"]["visibility"], "private");
    assert_eq!(value["commit"]["value"], "exact_sha_returned");
    assert_eq!(value["workflow"]["reason"], "missing_or_inaccessible");
}

#[test]
fn user_identity_is_a_string_id_and_ignores_profile_data() {
    let checked = read(None, false, true, |endpoint| {
        assert_eq!(endpoint.path(), "/user");
        Ok(br#"{"id":123,"login":"fixture-user","email":"fixture@example.com"}"#.to_vec())
    });
    let value = serde_json::to_value(checked).unwrap();
    assert_eq!(
        value["authentication"],
        json!({"state": "user", "user_id": "123"})
    );
}

#[test]
fn stale_and_unreviewed_workflows_never_approve_dispatch() {
    for (state, expected) in [("active", false), ("disabled_inactivity", true)] {
        let mut repository = repo("public", false);
        repository["fork"] = json!(true);
        let prepared = Preparation::for_test(target(), inspect(repository, state), None);
        let value = serde_json::to_value(Record::prepared(prepared)).unwrap();
        let plan = &value["plan"];
        let prereqs = plan["prerequisites"].as_array().unwrap();
        assert_eq!(prereqs.contains(&json!("workflow_inactive")), expected);
        assert!(prereqs.contains(&json!("reviewed_workflow_revision")));
        assert!(prereqs.contains(&json!("fork_approval")));
        assert!(prereqs.contains(&json!("source_trust")));
        assert!(plan["workflow_revision"].is_null());
        assert!(value["remote"].is_null());
        assert!(value["exit_code"].is_null());
    }
}

#[test]
fn agent_refusals_cover_each_public_and_private_provider_pair() {
    use crate::request::Provider::*;
    for (provider, public_status, public_message, private_message) in [
        (
            Codex,
            "blocked_by_provider_policy",
            "excludes public",
            "fresh runner",
        ),
        (
            ClaudeCode,
            "unproven",
            "private output",
            "subscription billing",
        ),
        (
            Antigravity,
            "unproven",
            "public runner",
            "restricted runner",
        ),
    ] {
        for (visibility, private) in [("public", false), ("private", true)] {
            let metadata = read(Some(&target()), false, false, |endpoint| match endpoint {
                Endpoint::Repository(_) => Ok(repo(visibility, private).to_string().into_bytes()),
                Endpoint::Commit(_, _) => Ok(SHA.as_bytes().to_vec()),
                _ => panic!("agent preview requested unrelated metadata"),
            });
            let record =
                Record::prepared(Preparation::for_test(target(), metadata, Some(provider)));
            assert_eq!(record.code(), 2);
            let value = serde_json::to_value(record).unwrap();
            let decision = &value["plan"]["task"]["decision"];
            assert_eq!(value["outcome"], "refused");
            assert_eq!(value["error"]["code"], "agent_unavailable");
            let next_action = value["next_action"].as_str().unwrap();
            assert!(next_action.contains("GitHub runner"));
            assert!(!next_action.contains("locally"));
            assert!(
                !decision["message"]
                    .as_str()
                    .unwrap()
                    .contains("credential isolation")
            );
            assert_eq!(
                decision["status"],
                if private { "unproven" } else { public_status }
            );
            assert!(decision["message"].as_str().unwrap().contains(if private {
                private_message
            } else {
                public_message
            }));
            assert!(value["remote"].is_null());
            assert!(value["exit_code"].is_null());
        }
    }
}

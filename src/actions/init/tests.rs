use serde_json::{Value, json};

use super::*;
use crate::output::{Format, Record, write};

const REPO: &str = "/repos/Example/Fixture";
const REF: &str = "/repos/Example/Fixture/git/ref/heads/release/main";
const PULLS: &str =
    "/repos/Example/Fixture/pulls?state=open&head=Example%3Agh-offload%2Fsetup&per_page=2";
const BASE: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "2222222222222222222222222222222222222222";
const ROOT: &str = "3333333333333333333333333333333333333333";
const GITHUB: &str = "4444444444444444444444444444444444444444";
const WORKFLOWS: &str = "5555555555555555555555555555555555555555";
const BLOB: &str = "6666666666666666666666666666666666666666";
const BRANCH: &str = "release/main";
const MARKER: &str = "SYNTHETIC_REMOTE_VALUE";
const REVIEW_URL: &str = "https://github.com/Example/Fixture/pull/42";

struct Fixture {
    repo: Value,
    pulls: Value,
    files: Value,
    settings: Result<Value, ReadIssue>,
    workflow: bool,
    installed: bool,
    blob: String,
}

impl Fixture {
    fn new() -> Self {
        Self {
            repo: json!({
                "id": 17, "full_name": "Example/Fixture", "visibility": "public", "private": false,
                "default_branch": BRANCH, "fork": false, "archived": false,
                "permissions": {"push": true}
            }),
            pulls: json!([]),
            files: json!([{"filename": WORKFLOW_PATH, "status": "added", "sha": BLOB}]),
            settings: Ok(json!({"enabled": true})),
            workflow: true,
            installed: false,
            blob: expected_workflow(),
        }
    }

    fn respond(&self, path: &str, media: &str) -> Result<Vec<u8>, ReadIssue> {
        let value = match path {
            "/user" => json!({"id": 19, "login": MARKER}),
            "/repos/example/fixture" | REPO => self.repo.clone(),
            REF => git_ref(BASE),
            PULLS => self.pulls.clone(),
            "/repos/Example/Fixture/actions/permissions" => self.settings.clone()?,
            "/repos/Example/Fixture/actions/workflows/gh-offload.yml" => json!({
                "id": 30, "path": WORKFLOW_PATH,
                "state": if self.workflow {"active"} else {"disabled_manually"}
            }),
            _ => {
                let (endpoint, oid) = path.rsplit_once('/').unwrap();
                match (endpoint.strip_prefix(REPO).unwrap(), oid) {
                    ("/git/commits", BASE) => json!({
                        "sha": BASE, "tree": {"sha": if self.installed { ROOT } else { BASE }}
                    }),
                    ("/git/commits", HEAD) => json!({"sha": HEAD, "tree": {"sha": ROOT}}),
                    ("/git/trees", BASE) => json!({"sha": BASE, "tree": [], "truncated": false}),
                    ("/git/trees", ROOT) => tree(ROOT, ".github", GITHUB, "tree", "040000"),
                    ("/git/trees", GITHUB) => {
                        tree(GITHUB, "workflows", WORKFLOWS, "tree", "040000")
                    }
                    ("/git/trees", WORKFLOWS) => {
                        tree(WORKFLOWS, "gh-offload.yml", BLOB, "blob", "100644")
                    }
                    ("/git/blobs", BLOB) => {
                        assert_eq!(media, "application/vnd.github.raw+json");
                        return Ok(self.blob.as_bytes().to_vec());
                    }
                    ("/compare", _) if oid == format!("{BASE}...{HEAD}?per_page=1") => json!({
                        "status": "ahead", "base_commit": {"sha": BASE},
                        "merge_base_commit": {"sha": BASE}, "files": self.files
                    }),
                    _ => panic!("unexpected REST request for {path}"),
                }
            }
        };
        assert_eq!(media, "application/vnd.github+json");
        Ok(value.to_string().into_bytes())
    }

    fn inspect(&self, intent: Intent, authenticated: bool) -> Report {
        inspect_fixture(intent, authenticated, |path, media| {
            self.respond(path, media)
        })
    }
}

fn expected_workflow() -> String {
    let policy = concat!(
        r#"{"repository":"Example/Fixture","repository_id":17,"actor_id":19,"default_branch":"release/main","#,
        r#""workflow_ref":"Example/Fixture/.github/workflows/gh-offload.yml@refs/heads/release/main","source_sha":null}"#
    );
    include_str!("../../../templates/actions/gh-offload.yml")
        .replace("\r\n", "\n")
        .replacen("            {}", &format!("            {policy}"), 1)
}

fn tree(parent: &str, path: &str, sha: &str, kind: &str, mode: &str) -> Value {
    json!({
        "sha": parent, "truncated": false,
        "tree": [{"path": path, "sha": sha, "type": kind, "mode": mode}]
    })
}

fn git_ref(sha: &str) -> Value {
    json!({"ref": "refs/heads/release/main", "object": {"type": "commit", "sha": sha}})
}

fn pull() -> Value {
    let repo = json!({"id": 17,"full_name": "Example/Fixture"});
    json!({
        "number": 42, "state": "open", "html_url": format!("https://example.invalid/{MARKER}"),
        "head": {"repo": repo, "ref": "gh-offload/setup", "sha": HEAD},
        "base": {"repo": repo, "ref": BRANCH, "sha": BASE}
    })
}

fn inspect_fixture(
    intent: Intent,
    authenticated: bool,
    mut get: impl FnMut(&str, &str) -> Result<Vec<u8>, ReadIssue>,
) -> Report {
    let request = Request {
        repo: Repository::parse("example/fixture").ok().unwrap(),
        mode: ReadMode::Online,
        intent,
    };
    inspect_with(request, Client::new(authenticated, &mut get), None)
}

fn structured(report: Report, exit_code: u8) -> Value {
    let record = Record::setup(report);
    assert_eq!(record.code(), exit_code);
    let mut buffer = Vec::new();
    write(&mut buffer, Format::Jsonl, &record).unwrap();
    let output = String::from_utf8(buffer).unwrap();
    assert!(!output.contains(MARKER));
    let value: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["event"], "result");
    assert_eq!(value["sequence"], 1);
    assert!(value["exit_code"].is_null());
    value["setup"].clone()
}

#[test]
fn first_use_is_a_repeatable_exact_preview_even_when_open_is_requested() {
    let fixture = Fixture::new();
    let first = structured(fixture.inspect(Intent::Preview, true), 0);
    let second = structured(fixture.inspect(Intent::Preview, true), 0);
    assert_eq!(first, second);
    assert_eq!(first["repository"], "Example/Fixture");
    assert_eq!(first["repository_id"], "17");
    assert_eq!(first["base_sha"], BASE);
    assert_eq!(first["authentication"]["user_id"], "19");
    assert_eq!(first["state"]["state"], "missing");
    assert_eq!(first["state"]["preview"]["path"], WORKFLOW_PATH);
    assert_eq!(first["state"]["preview"]["contents"], expected_workflow());
    assert_eq!(first["write_permissions"], "unknown");
    let requested = structured(fixture.inspect(Intent::OpenPullRequest, true), 2);
    assert_eq!(requested["state"], first["state"]);
    assert_eq!(requested["submission"], "blocked");

    let record = Record::setup(fixture.inspect(Intent::Preview, true));
    let mut buffer = Vec::new();
    write(&mut buffer, Format::Terminal, &record).unwrap();
    let output = String::from_utf8(buffer).unwrap();
    assert!(output.contains(&format!(
        "Proposed new file {WORKFLOW_PATH}.\n{}",
        expected_workflow()
    )));
    assert!(output.contains("Review the proposed file and base commit"));
}

#[test]
fn a_dropped_read_recovers_the_same_existing_pull_request() {
    let mut fixture = Fixture::new();
    fixture.pulls = json!([pull()]);
    let dropped = inspect_fixture(Intent::OpenPullRequest, true, |path, media| {
        if path == PULLS {
            return Err(ReadIssue::TransportFailure);
        }
        fixture.respond(path, media)
    });
    let unknown = structured(dropped, 2);
    assert_eq!(unknown["state"]["reason"], "transport_failure");
    assert_eq!(unknown["submission"], "blocked");
    for _ in 0..2 {
        let result = structured(fixture.inspect(Intent::OpenPullRequest, true), 0);
        assert_eq!(result["state"]["state"], "pending");
        assert_eq!(result["state"]["review_url"], REVIEW_URL);
        assert_eq!(result["state"]["policy_matches_preview"], true);
        assert_eq!(result["submission"], "existing_pull_request");
    }
    let anonymous = structured(fixture.inspect(Intent::Preview, false), 0);
    assert_eq!(anonymous["state"]["review_url"], REVIEW_URL);
    assert!(anonymous["state"]["policy_matches_preview"].is_null());
}

#[test]
fn a_moved_ref_or_changed_pull_list_invalidates_the_preview() {
    let fixture = Fixture::new();
    for affected in [REF, PULLS, REPO] {
        let mut seen = false;
        let moved = inspect_fixture(Intent::OpenPullRequest, true, |path, media| {
            if path == affected && (affected == REPO || std::mem::replace(&mut seen, true)) {
                let response = match path {
                    REF => git_ref(HEAD),
                    PULLS => json!([pull()]),
                    REPO => {
                        let mut repo = fixture.repo.clone();
                        repo["visibility"] = json!("private");
                        repo["private"] = json!(true);
                        repo
                    }
                    _ => unreachable!(),
                };
                return Ok(response.to_string().into_bytes());
            }
            fixture.respond(path, media)
        });
        let value = structured(moved, 2);
        assert_eq!(value["state"]["reason"], "changed", "{affected}");
        assert!(value["base_sha"].is_null());
        assert_eq!(value["submission"], "blocked");
    }
}

#[test]
fn existing_workflow_is_classified_from_exact_bytes_and_actions_state() {
    let mut fixture = Fixture::new();
    fixture.installed = true;
    let active = structured(fixture.inspect(Intent::Preview, true), 0);
    assert_eq!(active["state"]["state"], "ready");
    fixture.settings = Ok(json!({"enabled": false}));
    let disabled = structured(fixture.inspect(Intent::Preview, true), 0);
    assert_eq!(disabled["state"]["state"], "disabled");
    fixture.settings = Err(ReadIssue::Forbidden);
    fixture.workflow = false;
    let disabled = structured(fixture.inspect(Intent::Preview, true), 0);
    assert_eq!(disabled["state"]["state"], "disabled");
    assert_eq!(disabled["repository_actions"]["reason"], "forbidden");
    fixture.workflow = true;
    fixture.blob.push_str(MARKER);
    let drift = structured(fixture.inspect(Intent::OpenPullRequest, true), 2);
    assert_eq!(drift["state"]["state"], "drift");
    assert!(drift["state"]["preview"].is_null());
}

#[test]
fn unknown_or_ineligible_repositories_do_not_read_contents() {
    for visibility in ["private", "internal", "contradictory"] {
        let mut fixture = Fixture::new();
        fixture.repo["visibility"] = json!(visibility);
        fixture.repo["private"] = json!(true);
        let report = inspect_fixture(Intent::OpenPullRequest, true, |path, media| {
            assert!(matches!(path, "/user" | "/repos/example/fixture"));
            fixture.respond(path, media)
        });
        let value = structured(report, 2);
        assert_eq!(value["submission"], "blocked");
        let reason = if visibility == "contradictory" {
            "invalid_response"
        } else {
            "non_public"
        };
        assert_eq!(value["state"]["reason"], reason);
    }

    let report = inspect_fixture(Intent::OpenPullRequest, true, |path, _| {
        assert!(matches!(path, "/user" | "/repos/example/fixture"));
        Err(ReadIssue::MissingOrInaccessible)
    });
    let inaccessible = structured(report, 2);
    assert_eq!(inaccessible["state"]["state"], "unknown");
    assert!(inaccessible["visibility"].is_null());
}

#[test]
fn unknown_actor_and_denied_repository_access_are_reported_separately() {
    let mut fixture = Fixture::new();
    fixture.repo["permissions"]["push"] = json!(false);
    fixture.settings = Err(ReadIssue::Forbidden);
    let report = fixture.inspect(Intent::OpenPullRequest, true);
    assert!(report.next_action().contains("repository maintainer"));
    let denied = structured(report, 2);
    assert_eq!(denied["write_permissions"], "denied");
    assert_eq!(denied["repository_actions"]["reason"], "forbidden");

    let anonymous = inspect_fixture(Intent::Preview, false, |path, media| {
        assert_ne!(path, "/user");
        assert!(!path.ends_with("/actions/permissions"));
        fixture.respond(path, media)
    });
    let unknown_actor = structured(anonymous, 0);
    assert_eq!(unknown_actor["authentication"]["state"], "anonymous");
    assert_eq!(unknown_actor["state"]["state"], "missing");
    assert!(unknown_actor["state"]["preview"].is_null());
}

#[test]
fn mismatched_and_multiple_pull_candidates_do_not_yield_review_links() {
    let mut fixture = Fixture::new();
    fixture.pulls = json!([pull(), pull()]);
    let multiple = structured(fixture.inspect(Intent::OpenPullRequest, true), 2);
    assert_eq!(multiple["state"]["reason"], "invalid_response");

    let mut foreign = pull();
    foreign["head"]["repo"]["id"] = json!(18);
    fixture.pulls = json!([foreign]);
    let mismatched = structured(fixture.inspect(Intent::OpenPullRequest, true), 2);
    assert_eq!(mismatched["state"]["reason"], "identity_mismatch");
    assert!(mismatched["state"]["review_url"].is_null());

    fixture.pulls = json!([pull()]);
    fixture.files.as_array_mut().unwrap().push(json!({
        "filename": MARKER, "status": "added", "sha": BLOB
    }));
    let drift = structured(fixture.inspect(Intent::OpenPullRequest, true), 2);
    assert_eq!(drift["state"]["state"], "drift");
    assert_eq!(drift["state"]["review_url"], REVIEW_URL);
}

#[test]
fn an_ambiguous_malformed_or_occupied_path_never_yields_an_addition() {
    let fixture = Fixture::new();
    let root = format!("{REPO}/git/trees/{BASE}");
    for (response, reason) in [
        (
            Err(ReadIssue::MissingOrInaccessible),
            "missing_or_inaccessible",
        ),
        (
            Ok(json!({"sha": BASE, "tree": [], "truncated": true})),
            "invalid_response",
        ),
        (Ok(tree(BASE, ".github", BLOB, "blob", "120000")), ""),
        (Ok(tree(BASE, ".GitHub", GITHUB, "tree", "040000")), ""),
    ] {
        let report = inspect_fixture(Intent::OpenPullRequest, true, |path, media| {
            if path == root {
                return response.clone().map(|value| value.to_string().into_bytes());
            }
            fixture.respond(path, media)
        });
        let value = structured(report, 2);
        assert!(value["state"]["preview"].is_null());
        if reason.is_empty() {
            assert_eq!(value["state"]["state"], "drift");
        } else {
            assert_eq!(value["state"]["reason"], reason);
        }
    }
}

#[test]
fn unsafe_default_branch_names_never_become_rest_paths() {
    let mut fixture = Fixture::new();
    fixture.repo["default_branch"] = json!(format!("main?ref={MARKER}"));
    let report = inspect_fixture(Intent::OpenPullRequest, true, |path, media| {
        assert!(matches!(path, "/user" | "/repos/example/fixture"));
        fixture.respond(path, media)
    });
    assert!(matches!(
        report.state,
        State::Unsupported {
            reason: Unsupported::DefaultBranch
        }
    ));
    assert!(report.refused());
}

#[cfg(unix)]
mod proposal;

#![cfg(unix)]

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::num::NonZeroU64;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use gh_offload::actions::{
    ActionsTransport, Dispatch, PublicRequest, Response, RunBinding, RunPage, Submission,
    SubmissionError, WORKFLOW_PATH, WorkflowPolicy, recover, submit,
};
use gh_offload::journal::{Claim, ClaimError, Id, Journal};
use serde_json::{Value, json};

const REPO: &str = "example/checks";
const VERSION: &str = "2026-03-10";
const REQUEST: &str = "ab1234567890ab1234567890ab123456";
const INTENT: &str = "cd1234567890cd1234567890cd123456";
const WORKFLOW_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SOURCE_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ISSUED: u64 = 1735689600;
const CLAIMED: u64 = ISSUED + 10;
const EXPIRES: u64 = ISSUED + 60;
const POST_PATH: &str = "/repos/example/checks/actions/workflows/33/dispatches";
const LIST_PATH: &str = "/repos/example/checks/actions/workflows/33/runs?created=2025-01-01T00:00:10Z..2025-01-01T00:01:00Z&per_page=100&page=";
const ARG: &str = "fixture literal ; $(echo example)";

fn id() -> Id {
    REQUEST.parse().unwrap()
}

fn nonzero(id: u64) -> NonZeroU64 {
    NonZeroU64::new(id).unwrap()
}

fn binding(run_id: u64) -> Submission {
    Submission::Bound(RunBinding {
        run_id: nonzero(run_id),
        attempt: 1,
    })
}

fn policy() -> WorkflowPolicy {
    WorkflowPolicy::new(REPO, nonzero(11), nonzero(22), "main", Some(SOURCE_SHA)).unwrap()
}

fn submit_at(
    journal: &Journal,
    intent: &str,
    workflow_id: u64,
    now: u64,
    endpoint: &mut impl ActionsTransport,
) -> Result<Submission, SubmissionError> {
    submit(
        journal,
        &policy(),
        nonzero(workflow_id),
        intent.parse().unwrap(),
        PublicRequest {
            id: id(),
            workflow_sha: WORKFLOW_SHA,
            source_sha: SOURCE_SHA,
            issued_at: ISSUED,
            expires_at: EXPIRES,
            argv: &["echo".to_owned(), ARG.to_owned()],
            public_outputs: None,
        },
        now,
        endpoint,
    )
}

fn start(journal: &Journal, endpoint: &mut impl ActionsTransport) -> Submission {
    submit_at(journal, INTENT, 33, CLAIMED, endpoint).unwrap()
}

fn response(status: u16, body: Value) -> Response {
    Response {
        status,
        body: serde_json::to_vec(&body).unwrap(),
    }
}

fn acknowledgement() -> Value {
    json!({
        "workflow_run_id": 421,
        "run_url": "https://api.github.com/repos/example/checks/actions/runs/421",
        "html_url": "https://github.com/example/checks/actions/runs/421",
        "unused": "fixture response body",
    })
}

fn run(run_id: u64, title: &str) -> Value {
    json!({
        "id": run_id,
        "display_title": title,
        "workflow_id": 33,
        "event": "workflow_dispatch",
        "path": WORKFLOW_PATH,
        "head_branch": "main",
        "head_sha": WORKFLOW_SHA,
        "created_at": "2025-01-01T00:00:10Z",
        "repository": { "id": 11, "full_name": REPO },
        "head_repository": { "id": 11, "full_name": REPO },
        "actor": { "id": 22 },
        "triggering_actor": { "id": 22 },
        "run_attempt": 1,
    })
}

fn candidate() -> Value {
    run(421, &format!("gh-offload {REQUEST}"))
}

fn filler() -> Vec<Value> {
    (100..200).map(|id| run(id, "unrelated run")).collect()
}

fn page(total: usize, runs: Vec<Value>, next_page: Option<u32>) -> RunPage {
    RunPage {
        response: response(200, json!({ "total_count": total, "workflow_runs": runs })),
        next_page,
    }
}

#[derive(Default)]
struct Endpoint {
    ack: Option<Response>,
    pages: VecDeque<RunPage>,
    posts: usize,
    reads: Vec<String>,
}

fn check_post(version: &str, path: &str, body: &Dispatch<'_>) {
    assert_eq!(version, VERSION);
    assert_eq!(path, POST_PATH);
    let inputs: Value = serde_json::to_value(body).unwrap();
    assert_eq!(inputs["ref"], "main");
    assert_eq!(inputs["inputs"]["marker"], REQUEST);
    let request: Value =
        serde_json::from_str(inputs["inputs"]["request"].as_str().unwrap()).unwrap();
    assert_eq!(request["marker"], REQUEST);
    assert_eq!(request["workflow_sha"], WORKFLOW_SHA);
    assert_eq!(request["source_sha"], SOURCE_SHA);
    assert_eq!(request["argv"], json!(["echo", ARG]));
}

impl ActionsTransport for Endpoint {
    fn post_dispatch(
        &mut self,
        version: &str,
        path: &str,
        body: &Dispatch<'_>,
    ) -> Option<Response> {
        check_post(version, path, body);
        self.posts += 1;
        self.ack.take()
    }

    fn list_runs(&mut self, version: &str, path: &str) -> Option<RunPage> {
        assert_eq!(version, VERSION);
        self.reads.push(path.to_owned());
        self.pages.pop_front()
    }
}

#[test]
fn pinned_acknowledgement_is_saved_and_intent_conflicts_never_post() {
    let dir = tempfile::tempdir().unwrap();
    let mut endpoint = Endpoint {
        ack: Some(response(200, acknowledgement())),
        ..Endpoint::default()
    };
    assert_eq!(
        start(
            &Journal::open(&dir.path().join("journal")).unwrap(),
            &mut endpoint
        ),
        binding(421)
    );

    let journal = Journal::open(&dir.path().join("journal")).unwrap();
    assert_eq!(
        submit_at(&journal, INTENT, 33, EXPIRES + 1, &mut endpoint).unwrap(),
        binding(421)
    );
    assert_eq!(
        recover(&journal, id(), &mut endpoint).unwrap(),
        binding(421)
    );
    for (intent, workflow_id) in [(REQUEST, 33), (INTENT, 44)] {
        assert!(matches!(
            submit_at(&journal, intent, workflow_id, CLAIMED, &mut endpoint),
            Err(SubmissionError::Journal(ClaimError::Conflict))
        ));
    }
    assert_eq!(endpoint.posts, 1);
    assert!(endpoint.reads.is_empty());

    for entry in fs::read_dir(dir.path().join("journal")).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let metadata = fs::read_to_string(path).unwrap();
        for forbidden in [
            "echo",
            "argv",
            "fixture response body",
            "https://",
            "token",
            "prompt",
        ] {
            assert!(!metadata.contains(forbidden));
        }
    }
}

#[test]
fn conflicting_recovery_and_acknowledgement_stay_unresolved_after_restart() {
    struct DuringSend<'a>(&'a Journal);

    impl ActionsTransport for DuringSend<'_> {
        fn post_dispatch(&mut self, _: &str, _: &str, _: &Dispatch<'_>) -> Option<Response> {
            let other = run(422, &format!("gh-offload {REQUEST}"));
            let mut reader = Endpoint {
                pages: [page(1, vec![other], None)].into(),
                ..Endpoint::default()
            };
            assert_eq!(recover(self.0, id(), &mut reader).unwrap(), binding(422));
            Some(response(200, acknowledgement()))
        }

        fn list_runs(&mut self, _: &str, _: &str) -> Option<RunPage> {
            panic!("submission must not list runs");
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal");
    let journal = Journal::open(&path).unwrap();
    let result = submit_at(&journal, INTENT, 33, CLAIMED, &mut DuringSend(&journal));
    assert!(matches!(
        result,
        Err(SubmissionError::Journal(ClaimError::Conflict))
    ));
    let reopened = Journal::open(&path).unwrap();
    let mut endpoint = Endpoint::default();
    for result in [
        recover(&reopened, id(), &mut endpoint),
        submit_at(&reopened, INTENT, 33, CLAIMED, &mut endpoint),
    ] {
        assert!(
            matches!(result, Err(SubmissionError::Journal(ClaimError::Conflict))),
            "{result:?}"
        );
    }
    assert_eq!(endpoint.posts, 0);
    assert!(endpoint.reads.is_empty());
}

#[test]
fn lost_or_unusable_acknowledgements_leave_the_claim_uncertain() {
    let mut wrong_url = acknowledgement();
    wrong_url["run_url"] = json!("https://api.github.com/repos/example/checks/actions/runs/422");
    let mut wrong_id = acknowledgement();
    wrong_id["workflow_run_id"] = json!(0);
    for ack in [
        None,
        Some(response(202, acknowledgement())),
        Some(response(204, Value::Null)),
        Some(response(403, json!({"message": "fixture denied"}))),
        Some(response(429, json!({"message": "fixture throttled"}))),
        Some(response(503, Value::Null)),
        Some(response(200, wrong_url)),
        Some(response(200, wrong_id)),
        Some(Response {
            status: 200,
            body: b"{".to_vec(),
        }),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(&dir.path().join("journal")).unwrap();
        let mut endpoint = Endpoint {
            ack,
            ..Endpoint::default()
        };
        assert_eq!(start(&journal, &mut endpoint), Submission::Uncertain);
        assert_eq!(start(&journal, &mut endpoint), Submission::Uncertain);
        assert_eq!(endpoint.posts, 1);
        assert!(endpoint.reads.is_empty());
    }
}

#[test]
fn recovery_scans_page_two_and_persists_the_same_first_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::open(&dir.path().join("journal")).unwrap();
    let mut endpoint = Endpoint::default();
    assert_eq!(start(&journal, &mut endpoint), Submission::Uncertain);
    endpoint.pages = [
        page(0, vec![], None),
        page(101, filler(), Some(2)),
        page(101, vec![candidate()], None),
    ]
    .into();
    assert_eq!(
        recover(&journal, id(), &mut endpoint).unwrap(),
        Submission::Uncertain
    );
    assert_eq!(
        recover(&journal, id(), &mut endpoint).unwrap(),
        binding(421)
    );
    assert_eq!(
        endpoint.reads,
        [
            format!("{LIST_PATH}1"),
            format!("{LIST_PATH}1"),
            format!("{LIST_PATH}2")
        ]
    );
    let reopened = Journal::open(&dir.path().join("journal")).unwrap();
    assert_eq!(
        recover(&reopened, id(), &mut endpoint).unwrap(),
        binding(421)
    );
    assert_eq!(endpoint.posts, 1);
    assert_eq!(endpoint.reads.len(), 3);
}

#[test]
fn a_marker_requires_every_identity_and_the_creation_window() {
    for (field, forged) in [
        (
            "display_title",
            json!(format!("gh-offload {REQUEST} suffix")),
        ),
        ("workflow_id", json!(44)),
        ("event", json!("push")),
        ("path", json!(".github/workflows/other.yml")),
        ("path", json!(format!("{WORKFLOW_PATH}@refs/tags/main"))),
        ("path", json!(format!("{WORKFLOW_PATH}@other"))),
        ("head_branch", json!("other")),
        ("head_branch", Value::Null),
        ("head_sha", json!(SOURCE_SHA)),
        ("created_at", json!("2025-01-01T00:00:09Z")),
        ("created_at", json!("2025-01-01T00:01:00Z")),
        ("created_at", json!("2025-02-31T00:00:10Z")),
        ("repository", json!({"id": 12, "full_name": REPO})),
        ("repository", json!({"id": 11, "full_name": "wrong/checks"})),
        ("head_repository", json!({"id": 12, "full_name": REPO})),
        ("head_repository", Value::Null),
        ("actor", json!({"id": 23})),
        ("triggering_actor", json!({"id": 23})),
        ("run_attempt", json!(2)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(&dir.path().join("journal")).unwrap();
        let mut endpoint = Endpoint::default();
        assert_eq!(start(&journal, &mut endpoint), Submission::Uncertain);
        let mut changed = candidate();
        changed[field] = forged;
        endpoint.pages = [page(1, vec![changed], None)].into();
        assert_eq!(
            recover(&journal, id(), &mut endpoint).unwrap(),
            Submission::Uncertain,
            "accepted a forged {field}"
        );
        assert_eq!(endpoint.posts, 1);
    }
}

#[test]
fn no_binding_is_saved_from_ambiguous_or_incomplete_scans() {
    let mut first = filler();
    first[0] = candidate();
    let mut duplicate_marker = candidate();
    duplicate_marker["id"] = json!(422);
    let missing_title = json!({"id": 422});
    for pages in [
        vec![
            page(101, first.clone(), Some(2)),
            page(101, vec![duplicate_marker], None),
        ],
        vec![
            page(101, first.clone(), Some(2)),
            page(101, vec![candidate()], None),
        ],
        vec![
            page(101, first.clone(), Some(2)),
            page(102, vec![run(422, "another")], None),
        ],
        vec![page(101, first.clone(), Some(2))],
        vec![page(101, first.clone(), None)],
        vec![page(101, first.clone(), Some(3))],
        vec![page(101, first, Some(1))],
        vec![page(1000, filler(), Some(2))],
        vec![page(2, vec![candidate(), missing_title], None)],
        vec![page(2, vec![candidate()], None)],
        vec![page(1, vec![candidate()], Some(2))],
        vec![RunPage {
            response: response(429, json!({})),
            next_page: None,
        }],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(&dir.path().join("journal")).unwrap();
        let mut endpoint = Endpoint::default();
        assert_eq!(start(&journal, &mut endpoint), Submission::Uncertain);
        endpoint.pages = pages.into();
        assert_eq!(
            recover(&journal, id(), &mut endpoint).unwrap(),
            Submission::Uncertain
        );
        assert_eq!(endpoint.posts, 1);
        assert!(
            !dir.path()
                .join("journal")
                .join(format!("{REQUEST}.run"))
                .exists()
        );
    }
}

#[test]
fn missing_legacy_and_invalid_local_records_cannot_send_or_bind() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::open(&dir.path().join("journal")).unwrap();
    let mut endpoint = Endpoint::default();
    assert!(matches!(
        recover(&journal, id(), &mut endpoint),
        Err(SubmissionError::MissingClaim)
    ));
    assert!(matches!(
        submit_at(&journal, INTENT, 33, EXPIRES, &mut endpoint),
        Err(SubmissionError::Request(_))
    ));
    journal
        .claim(Claim {
            request_id: id(),
            intent_id: INTENT.parse().unwrap(),
        })
        .unwrap();
    assert!(matches!(
        submit_at(&journal, INTENT, 33, CLAIMED, &mut endpoint),
        Err(SubmissionError::Journal(ClaimError::UnreadableClaim))
    ));
    assert_eq!(endpoint.posts, 0);
    assert!(endpoint.reads.is_empty());

    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::open(&dir.path().join("journal")).unwrap();
    endpoint.ack = Some(response(200, acknowledgement()));
    assert_eq!(start(&journal, &mut endpoint), binding(421));
    let path = dir.path().join("journal").join(format!("{REQUEST}.run"));
    let original = fs::read(&path).unwrap();
    for (field, forged) in [
        ("request_id", json!(INTENT)),
        ("intent_id", json!(REQUEST)),
        ("claimed_at", json!(ISSUED)),
        ("binding", json!({ "run_id": 421, "attempt": 2 })),
    ] {
        let mut changed: Value = serde_json::from_slice(&original).unwrap();
        changed[field] = forged;
        fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(matches!(
            recover(&journal, id(), &mut endpoint),
            Err(SubmissionError::Journal(ClaimError::UnreadableClaim))
        ));
    }

    fs::write(&path, original).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        recover(&journal, id(), &mut endpoint),
        Err(SubmissionError::Journal(ClaimError::UnreadableClaim))
    ));

    let path = dir.path().join("journal").join(format!("{REQUEST}.claim"));
    let mut original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    original["request_id"] = json!(INTENT);
    fs::write(path, serde_json::to_vec(&original).unwrap()).unwrap();
    assert!(matches!(
        submit_at(&journal, INTENT, 33, CLAIMED, &mut endpoint),
        Err(SubmissionError::Journal(ClaimError::UnreadableClaim))
    ));
    assert_eq!(endpoint.posts, 1);
    assert!(endpoint.reads.is_empty());
}

#[test]
fn an_orphaned_binding_cannot_authorize_a_new_post() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("journal");
    let journal = Journal::open(&root).unwrap();
    let mut endpoint = Endpoint {
        ack: Some(response(200, acknowledgement())),
        ..Endpoint::default()
    };
    assert_eq!(start(&journal, &mut endpoint), binding(421));
    let claim_path = root.join(format!("{REQUEST}.claim"));
    fs::remove_file(&claim_path).unwrap();
    assert!(matches!(
        submit_at(&journal, INTENT, 33, CLAIMED, &mut endpoint),
        Err(SubmissionError::Journal(ClaimError::UnreadableClaim))
    ));
    assert_eq!(endpoint.posts, 1);
    assert!(!claim_path.exists());
}

fn child(root: &Path, mode: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .env_clear()
        .env("FIXTURE_ROOT", root)
        .env("FIXTURE_MODE", mode)
        .args(["--exact", "submission_process_fixture"]);
    command
}

#[test]
fn recovery_survives_exit_at_the_send_boundary_and_after_a_lost_reply() {
    for mode in ["exit-before-send", "exit-after-send"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(child(root, mode).output().unwrap().status.code(), Some(17));
        let sent = mode == "exit-after-send";
        let log = root.join("posts");
        assert_eq!(log.exists(), sent);
        let journal = Journal::open(&root.join("journal-v1")).unwrap();
        let mut endpoint = Endpoint::default();
        assert_eq!(start(&journal, &mut endpoint), Submission::Uncertain);
        endpoint.pages = if sent {
            [page(1, vec![candidate()], None)].into()
        } else {
            [page(0, vec![], None)].into()
        };
        let expected = if sent {
            binding(421)
        } else {
            Submission::Uncertain
        };
        assert_eq!(recover(&journal, id(), &mut endpoint).unwrap(), expected);
        if sent {
            let output = child(root, "verify-binding").output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert_eq!(fs::read_to_string(&log).unwrap(), "POST\n");
        }
        assert_eq!(endpoint.posts, 0);
    }
}

#[test]
fn status_cli_reopens_an_interrupted_submission() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let journal_path = root.join("journal-v1");
    let request_id = format!("req_{REQUEST}");
    let status = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
            .env_clear()
            .env("GH_OFFLOAD_DATA_DIR", root)
            .env("GH_OFFLOAD_GITHUB_TOKEN", "invalid synthetic token")
            .current_dir(root)
            .args(["status", &request_id])
            .args(args)
            .output()
            .unwrap();
        assert!(output.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&output.stdout).contains("invalid synthetic token"));
        output
    };

    let output = status(&["--json"]);
    assert_eq!(output.status.code(), Some(3));
    let record: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["error"]["code"], "submission_missing");
    assert!(!journal_path.exists());

    assert_eq!(
        child(root, "exit-after-send")
            .output()
            .unwrap()
            .status
            .code(),
        Some(17)
    );
    let output = status(&["--offline", "--jsonl"]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 1);
    let record: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["event"], "result");
    assert_eq!(record["sequence"], 1);
    assert_eq!(record["request_id"], request_id);
    assert_eq!(record["repo_id"], "11");
    assert_eq!(record["error"]["code"], "submission_uncertain");
    assert_eq!(record["error"]["reason"], "offline");
    assert!(record["remote"].is_null());

    let output = status(&["--json"]);
    assert_eq!(output.status.code(), Some(3));
    let record: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["error"]["reason"], "invalid_credential");

    let mut endpoint = Endpoint {
        pages: [page(1, vec![candidate()], None)].into(),
        ..Endpoint::default()
    };
    let journal = Journal::open_existing(&journal_path).unwrap().unwrap();
    assert_eq!(
        recover(&journal, id(), &mut endpoint).unwrap(),
        binding(421)
    );
    drop(journal);
    assert_eq!(endpoint.posts, 0);

    let output = status(&["--json"]);
    assert!(output.status.success());
    let record: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["outcome"], "bound");
    assert_eq!(
        record["remote"],
        json!({
            "run_id": "421", "attempt": 1, "url": "https://github.com/example/checks/actions/runs/421"
        })
    );
    assert!(record["exit_code"].is_null());
    let output = status(&["--offline"]);
    assert!(output.status.success());
    let text = std::str::from_utf8(&output.stdout).unwrap();
    assert!(text.contains("https://github.com/example/checks/actions/runs/421"));
    assert!(text.contains("Task execution result is unknown."));
    assert_eq!(fs::read_to_string(root.join("posts")).unwrap(), "POST\n");

    let conflict = journal_path.join(format!("{REQUEST}.conflict"));
    let bytes = fs::read(journal_path.join(format!("{REQUEST}.run"))).unwrap();
    fs::write(&conflict, bytes).unwrap();
    fs::set_permissions(&conflict, fs::Permissions::from_mode(0o600)).unwrap();
    let output = status(&["--offline", "--json"]);
    assert_eq!(output.status.code(), Some(3));
    let record: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["error"]["code"], "submission_conflict");
    assert!(record["remote"].is_null());
}

#[test]
fn concurrent_processes_share_one_claim_and_one_post() {
    let dir = tempfile::tempdir().unwrap();
    let children: Vec<_> = (0..8)
        .map(|_| {
            child(dir.path(), "race")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("posts")).unwrap(),
        "POST\n"
    );
}

#[test]
fn submission_process_fixture() {
    let Some(root) = std::env::var_os("FIXTURE_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    let mode = std::env::var("FIXTURE_MODE").unwrap();
    let journal = Journal::open(&root.join("journal-v1")).unwrap();
    if mode == "verify-binding" {
        let mut endpoint = Endpoint::default();
        assert_eq!(
            recover(&journal, id(), &mut endpoint).unwrap(),
            binding(421)
        );
        assert!(endpoint.reads.is_empty());
        assert_eq!(endpoint.posts, 0);
        return;
    }
    assert_eq!(
        start(&journal, &mut ProcessEndpoint { root, mode: &mode }),
        Submission::Uncertain
    );
}

struct ProcessEndpoint<'a> {
    root: &'a Path,
    mode: &'a str,
}

impl ActionsTransport for ProcessEndpoint<'_> {
    fn post_dispatch(
        &mut self,
        version: &str,
        path: &str,
        body: &Dispatch<'_>,
    ) -> Option<Response> {
        check_post(version, path, body);
        if self.mode == "exit-before-send" {
            std::process::exit(17);
        }
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("posts"))
            .unwrap();
        log.write_all(b"POST\n").unwrap();
        log.sync_all().unwrap();
        if self.mode == "exit-after-send" {
            std::process::exit(17);
        }
        None
    }

    fn list_runs(&mut self, _version: &str, _path: &str) -> Option<RunPage> {
        panic!("submission calls must not list runs");
    }
}

use std::path::Path;
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use super::*;
use crate::github::PostResponse;

mod https;

const NEW_TREE: &str = "/repos/Example/Fixture/git/trees";
const NEW_COMMIT: &str = "/repos/Example/Fixture/git/commits";
const NEW_REF: &str = "/repos/Example/Fixture/git/refs";
const NEW_PULL: &str = "/repos/Example/Fixture/pulls";
const HEAD_REFS: &str = "/repos/Example/Fixture/git/matching-refs/heads/gh-offload/setup";
const ALL_PULLS: &str =
    "/repos/Example/Fixture/pulls?state=all&head=Example%3Agh-offload%2Fsetup&per_page=2";
const PULL: &str = "/repos/Example/Fixture/pulls/42";
const FILES: &str = "/repos/Example/Fixture/pulls/42/files?per_page=2";
const COMPETING: &str = "7777777777777777777777777777777777777777";
const MERGED: &str = "8888888888888888888888888888888888888888";
const POSTS: [&str; 4] = [NEW_TREE, NEW_COMMIT, NEW_REF, NEW_PULL];
const DISPATCH: &str = "/repos/Example/Fixture/actions/workflows/30/dispatches";
const ATTEMPT: &str = "/repos/Example/Fixture/actions/runs/63/attempts/1";
const JOBS: &str = "/repos/Example/Fixture/actions/runs/63/attempts/1/jobs?per_page=20&page=1";
const RUN_URL: &str = "https://github.com/Example/Fixture/actions/runs/63";
const RUN_API: &str = "https://api.github.com/repos/Example/Fixture/actions/runs/63";
const ID: &str = "5a000000000000000000000000000017";
const PROGRAM: &str = "synthetic-program";

#[derive(Clone, Copy)]
enum Change {
    LostReply,
    MalformedReply,
    BaseMoved,
    HeadMoved,
    CompetingRef,
    CompetingPull,
    ForeignReply,
    ReplacedRepository,
    Denied,
    Throttled,
    Redirected,
    SecondaryLimit,
    UnexpectedSuccess,
    DifferentDiff,
    DifferentContent,
    DifferentParent,
}

struct GitHub {
    fixture: Fixture,
    gets: Vec<String>,
    posts: Vec<String>,
    base: &'static str,
    actor: u64,
    head: Option<&'static str>,
    parent: &'static str,
    pull: Option<Value>,
    change: Option<(&'static str, Change)>,
    attempt: Option<Value>,
}

impl GitHub {
    fn new() -> Self {
        Self {
            fixture: Fixture::new(),
            gets: Vec::new(),
            posts: Vec::new(),
            base: BASE,
            actor: 19,
            head: None,
            parent: BASE,
            pull: None,
            change: None,
            attempt: None,
        }
    }

    fn get(&self, path: &str, media: &str) -> Result<Vec<u8>, ReadIssue> {
        let response = match path {
            "/user" => json!({"id": self.actor}),
            REF => git_ref(self.base),
            _ if path == format!("{REPO}/commits/{}", self.base) => {
                assert_eq!(media, "application/vnd.github.sha");
                return Ok(self.base.as_bytes().to_vec());
            }
            HEAD_REFS => self
                .head
                .map_or_else(|| json!([]), |head| json!([head_ref(head)])),
            ALL_PULLS | PULLS => self
                .pull
                .as_ref()
                .map_or_else(|| json!([]), |pull| json!([pull])),
            PULL => self.pull.clone().ok_or(ReadIssue::MissingOrInaccessible)?,
            FILES => self.fixture.files.clone(),
            _ if path == format!("{REPO}/git/commits/{HEAD}") => self.commit(),
            _ if path == format!("{REPO}/git/commits/{MERGED}") && self.base == MERGED => {
                json!({"sha": MERGED, "tree": {"sha": ROOT}, "parents": [{"sha": BASE}, {"sha": HEAD}]})
            }
            ATTEMPT => self.attempt.clone().expect("dispatch must precede refresh"),
            JOBS => {
                let attempt = self
                    .attempt
                    .as_ref()
                    .expect("dispatch must precede refresh");
                json!({"total_count": 1, "jobs": [{
                    "id": 64, "run_id": attempt["id"], "run_attempt": attempt["run_attempt"],
                    "head_sha": attempt["head_sha"], "run_url": RUN_API,
                    "status": "completed", "conclusion": "success", "name": MARKER,
                    "steps": [
                        {"number": 1, "status": "completed", "conclusion": "success", "name": MARKER},
                        {"number": 2, "status": "completed", "conclusion": "success",
                         "name": "Validate and run the public check"}
                    ]
                }]})
            }
            _ => return self.fixture.respond(path, media),
        };
        Ok(response.to_string().into_bytes())
    }

    fn commit(&self) -> Value {
        json!({"sha": HEAD, "tree": {"sha": ROOT}, "parents": [{"sha": self.parent}]})
    }

    fn post(&mut self, path: &str, data: Value) -> Result<PostResponse, ReadIssue> {
        self.posts.push(path.to_owned());
        let change = self
            .change
            .filter(|(endpoint, _)| path == *endpoint)
            .map(|(_, change)| change);
        match change {
            Some(Change::Denied) => return Ok(reply(403, vec![])),
            Some(Change::Throttled) => return Ok(reply(429, vec![])),
            Some(Change::Redirected) => return Ok(reply(307, vec![])),
            Some(Change::SecondaryLimit) => return Ok(reply(403, vec![])),
            Some(Change::CompetingRef) => self.head = Some(COMPETING),
            Some(Change::CompetingPull) => self.pull = Some(pull()),
            Some(Change::DifferentDiff) => self.fixture.files[0]["filename"] = json!("other.yml"),
            Some(Change::DifferentContent) => self.fixture.blob.push_str("different bytes"),
            Some(Change::DifferentParent) => self.parent = COMPETING,
            Some(Change::ReplacedRepository) => self.fixture.repo["id"] = json!(18),
            _ => {}
        }
        let mut response = match path {
            NEW_TREE => {
                assert_eq!(
                    data,
                    json!({"base_tree": BASE, "tree": [{
                        "path": WORKFLOW_PATH, "mode": "100644", "type": "blob",
                        "content": expected_workflow()
                    }]})
                );
                self.fixture.blob = data["tree"][0]["content"].as_str().unwrap().to_owned();
                json!({"sha": ROOT})
            }
            NEW_COMMIT => {
                assert_eq!(data["tree"], ROOT);
                assert_eq!(data["parents"], json!([BASE]));
                assert!(
                    data["message"]
                        .as_str()
                        .unwrap()
                        .starts_with("Propose gh-offload setup\n\nSetup request ")
                );
                self.commit()
            }
            NEW_REF => {
                assert_eq!(
                    data,
                    json!({"ref": "refs/heads/gh-offload/setup", "sha": HEAD})
                );
                if self.head.is_some() {
                    return Ok(reply(422, vec![]));
                }
                self.head = Some(HEAD);
                head_ref(HEAD)
            }
            NEW_PULL => {
                assert_eq!(data["title"], "Propose gh-offload setup");
                assert_eq!(data["base"], BRANCH);
                assert_eq!(data["head"], "gh-offload/setup");
                assert_eq!(data["draft"], true);
                assert_eq!(data["maintainer_can_modify"], false);
                if self.pull.is_some() {
                    return Ok(reply(422, vec![]));
                }
                let mut pull = pull();
                pull["draft"] = json!(true);
                pull["user"] = json!({"id": self.actor});
                pull["body"] = data["body"].clone();
                self.pull = Some(pull.clone());
                pull
            }
            DISPATCH => return Ok(self.dispatch(data)),
            _ => panic!("unexpected write {path}"),
        };
        match change {
            Some(Change::LostReply) => return Err(ReadIssue::TransportFailure),
            Some(Change::MalformedReply) => return Ok(reply(201, b"{".to_vec())),
            Some(Change::BaseMoved) => self.base = COMPETING,
            Some(Change::HeadMoved) => self.head = Some(COMPETING),
            Some(Change::ForeignReply) => response["head"]["repo"]["id"] = json!(631),
            _ => {}
        }
        let status = if matches!(change, Some(Change::UnexpectedSuccess)) {
            200
        } else {
            201
        };
        Ok(reply(status, response.to_string().into_bytes()))
    }

    fn dispatch(&mut self, data: Value) -> PostResponse {
        assert_eq!(self.base, MERGED);
        assert!(self.attempt.is_none());
        assert_eq!(data["ref"], BRANCH);
        let marker = data["inputs"]["marker"].as_str().unwrap();
        let request: Value =
            serde_json::from_str(data["inputs"]["request"].as_str().unwrap()).unwrap();
        assert_eq!(request["marker"], marker);
        assert_eq!(marker, ID);
        assert_eq!(request["workflow_sha"], self.base);
        assert_eq!(request["source_sha"], self.base);
        assert_eq!(request["actor_id"], self.actor.to_string());
        assert_eq!(request["argv"], json!([PROGRAM]));
        let created_at =
            time::OffsetDateTime::from_unix_timestamp(request["issued_at"].as_i64().unwrap())
                .unwrap()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap();
        let repo =
            json!({"id": self.fixture.repo["id"], "full_name": self.fixture.repo["full_name"]});
        self.attempt = Some(json!({
            "id": 63, "run_attempt": 1, "display_title": format!("gh-offload {marker}"),
            "workflow_id": 30, "event": "workflow_dispatch",
            "path": format!("{WORKFLOW_PATH}@refs/heads/{BRANCH}"), "head_branch": data["ref"],
            "head_sha": self.base, "created_at": created_at,
            "repository": repo, "head_repository": repo,
            "actor": {"id": self.actor}, "triggering_actor": {"id": self.actor},
            "status": "completed", "conclusion": "success", "exit_code": 0, "name": MARKER
        }));
        reply(
            200,
            json!({"workflow_run_id": 63, "run_url": RUN_API, "html_url": RUN_URL})
                .to_string()
                .into_bytes(),
        )
    }
}

fn reply(status: u16, body: Vec<u8>) -> PostResponse {
    PostResponse {
        status,
        body,
        issue: None,
    }
}

fn head_ref(head: &str) -> Value {
    json!({"ref": "refs/heads/gh-offload/setup", "object": {"type": "commit", "sha": head}})
}

fn invoke(client: Client<'_>, home: &Path, intent: Intent) -> Report {
    let mut args = vec!["init".into(), "--repo".into(), "example/fixture".into()];
    match intent {
        Intent::Preview => {}
        Intent::OpenPullRequest => args.push("--open-pr".into()),
        Intent::Approved(approval) => {
            args.extend(["--open-pr".into(), "--approve".into(), approval.into()]);
        }
        Intent::Status => args.push("--setup-status".into()),
    }
    let Ok(crate::cli::Invocation::Init(request)) = crate::cli::parse(args).1 else {
        panic!("fixture command must parse as init");
    };
    inspect_with(request, client, Some(home))
}

fn inspect(server: &Mutex<GitHub>, home: &Path, intent: Intent, writes: bool) -> Report {
    let mut get = |path: &str, media: &str| server.lock().unwrap().get(path, media);
    let mut post = |path: &str, data: Value| server.lock().unwrap().post(path, data);
    let client = Client::new(true, &mut get);
    let client = if writes {
        client.with_post(&mut post)
    } else {
        client
    };
    invoke(client, home, intent)
}

fn approved(server: &Mutex<GitHub>, home: &Path) -> String {
    let report = structured(inspect(server, home, Intent::Preview, false), 0);
    report["state"]["preview"]["approval"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn run(server: &Mutex<GitHub>, home: &Path, approval: &str, code: u8) -> Value {
    structured(
        inspect(server, home, Intent::Approved(approval.to_owned()), true),
        code,
    )
}

fn status(server: &Mutex<GitHub>, home: &Path, code: u8) -> Value {
    structured(inspect(server, home, Intent::Status, false), code)
}

fn assert_no_link(report: &Value) {
    assert!(report["attempt"]["review_url"].is_null());
}

#[test]
fn approval_and_a_write_capability_are_required() {
    let server = Mutex::new(GitHub::new());
    let home = tempfile::tempdir().unwrap();
    let approval = approved(&server, home.path());
    let unapproved = inspect(&server, home.path(), Intent::OpenPullRequest, true);
    assert_eq!(structured(unapproved, 2)["submission"], "blocked");
    let result = structured(
        inspect(&server, home.path(), Intent::Approved(approval), false),
        2,
    );
    assert_eq!(result["attempt"]["reason"]["code"], "transport_disabled");
    assert_eq!(
        status(&server, home.path(), 0)["attempt"]["state"],
        "no_request"
    );
    assert!(server.lock().unwrap().posts.is_empty());
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}

#[test]
fn changed_actor_repository_base_or_rendered_bytes_invalidate_approval() {
    let home = tempfile::tempdir().unwrap();
    for change in [
        |s: &mut GitHub| s.actor = 20,
        |s: &mut GitHub| s.base = COMPETING,
        |s: &mut GitHub| s.fixture.repo["id"] = json!(18),
    ] {
        let server = Mutex::new(GitHub::new());
        let approval = approved(&server, home.path());
        change(&mut server.lock().unwrap());
        let result = run(&server, home.path(), &approval, 2);
        assert_eq!(result["attempt"]["reason"]["code"], "approval_changed");
        assert_no_link(&result);
        assert!(server.lock().unwrap().posts.is_empty());
    }

    let fixture = GitHub::new();
    let mut get = |path: &str, media: &str| fixture.get(path, media);
    let mut client = Client::new(true, &mut get);
    let project = client
        .project(&Repository::parse("Example/Fixture").unwrap())
        .unwrap();
    let actor = client.actor().unwrap();
    let base = client.default_head(&project).unwrap();
    let exact = Reviewed::new(&project, actor, &base, &expected_workflow());
    let changed = Reviewed::new(
        &project,
        actor,
        &base,
        &format!("{}\n", expected_workflow()),
    );
    assert_ne!(exact.approval(), changed.approval());
}

#[test]
fn permission_and_actions_states_refuse_prior_to_writes() {
    type AccessCase = (&'static str, fn(&mut GitHub));
    let cases: [AccessCase; 4] = [
        ("push_denied", |s| {
            s.fixture.repo["permissions"]["push"] = json!(false)
        }),
        ("push_unknown", |s| {
            s.fixture.repo["permissions"] = Value::Null
        }),
        ("actions_disabled", |s| {
            s.fixture.settings = Ok(json!({"enabled": false}))
        }),
        ("read", |s| s.fixture.settings = Err(ReadIssue::Forbidden)),
    ];
    for (reason, change) in cases {
        let home = tempfile::tempdir().unwrap();
        let server = Mutex::new(GitHub::new());
        let approval = approved(&server, home.path());
        change(&mut server.lock().unwrap());
        let result = run(&server, home.path(), &approval, 2);
        assert_eq!(result["attempt"]["reason"]["code"], reason);
        if reason == "read" {
            assert_eq!(result["attempt"]["reason"]["issue"], "forbidden");
        }
        assert!(server.lock().unwrap().posts.is_empty());
    }
}

#[test]
fn repeated_invocations_and_lost_or_malformed_pull_responses_reconcile_read_only() {
    for change in [None, Some(Change::LostReply), Some(Change::MalformedReply)] {
        let server = Mutex::new(GitHub::new());
        let home = tempfile::tempdir().unwrap();
        let approval = approved(&server, home.path());
        server.lock().unwrap().change = change.map(|change| (NEW_PULL, change));
        let result = run(
            &server,
            home.path(),
            &approval,
            if change.is_some() { 3 } else { 0 },
        );
        if change.is_some() {
            assert_no_link(&result);
        } else {
            assert_eq!(result["attempt"]["review_url"], REVIEW_URL);
        }
        for found in [
            status(&server, home.path(), 0),
            run(&server, home.path(), &approval, 0),
        ] {
            assert_eq!(found["attempt"]["review_url"], REVIEW_URL);
        }
        server.lock().unwrap().pull.as_mut().unwrap()["state"] = json!("closed");
        assert_eq!(status(&server, home.path(), 0)["attempt"]["closed"], true);
        assert_eq!(server.lock().unwrap().posts, POSTS);
    }
}

#[test]
fn interruption_or_denial_at_an_earlier_write_never_restarts_the_sequence() {
    for (endpoint, change, expected_code) in [
        (NEW_TREE, Change::MalformedReply, 3),
        (NEW_COMMIT, Change::LostReply, 3),
        (NEW_REF, Change::LostReply, 3),
        (NEW_REF, Change::Denied, 2),
        (NEW_PULL, Change::Throttled, 3),
    ] {
        let server = Mutex::new(GitHub::new());
        let home = tempfile::tempdir().unwrap();
        let approval = approved(&server, home.path());
        server.lock().unwrap().change = Some((endpoint, change));
        let result = run(&server, home.path(), &approval, expected_code);
        assert_no_link(&result);
        if endpoint == NEW_REF && expected_code == 2 {
            assert_eq!(result["attempt"]["reason"]["issue"]["status"], 403);
        }
        assert_no_link(&status(&server, home.path(), 3));
        assert_no_link(&run(&server, home.path(), &approval, 3));
        let posts = &server.lock().unwrap().posts;
        assert_eq!(
            posts,
            &POSTS[..=POSTS.iter().position(|path| *path == endpoint).unwrap()]
        );
    }
}

#[test]
fn an_existing_branch_or_pull_and_cross_device_competitors_cannot_be_overwritten() {
    for (head, existing_pull, reason) in [
        (Some(COMPETING), None, "existing_branch"),
        (None, Some(pull()), "existing_pull"),
    ] {
        let server = Mutex::new(GitHub::new());
        let home = tempfile::tempdir().unwrap();
        let approval = approved(&server, home.path());
        {
            let mut s = server.lock().unwrap();
            s.head = head;
            s.pull = existing_pull;
        }
        let refused = run(&server, home.path(), &approval, 2);
        assert_eq!(refused["attempt"]["reason"]["code"], reason);
        assert!(server.lock().unwrap().posts.is_empty());
    }

    for (change, step) in [
        (Change::CompetingRef, NEW_REF),
        (Change::CompetingPull, NEW_PULL),
    ] {
        let server = Mutex::new(GitHub::new());
        let home = tempfile::tempdir().unwrap();
        let approval = approved(&server, home.path());
        server.lock().unwrap().change = Some((step, change));
        let result = run(&server, home.path(), &approval, 3);
        assert_eq!(result["attempt"]["reason"]["issue"]["status"], 422);
        assert_no_link(&result);
        assert_no_link(&status(&server, home.path(), 3));
        let posts = &server.lock().unwrap().posts;
        assert_eq!(posts.iter().filter(|path| path.as_str() == step).count(), 1);
    }
}

#[test]
fn ref_and_diff_drift_during_submission_suppresses_success_even_after_restoration() {
    for (step, change) in [
        (NEW_TREE, Change::BaseMoved),
        (NEW_COMMIT, Change::DifferentParent),
        (NEW_COMMIT, Change::DifferentContent),
        (NEW_REF, Change::BaseMoved),
        (NEW_REF, Change::HeadMoved),
        (NEW_REF, Change::ReplacedRepository),
        (NEW_PULL, Change::BaseMoved),
        (NEW_PULL, Change::HeadMoved),
        (NEW_PULL, Change::ForeignReply),
        (NEW_PULL, Change::DifferentDiff),
    ] {
        let server = Mutex::new(GitHub::new());
        let home = tempfile::tempdir().unwrap();
        let approval = approved(&server, home.path());
        server.lock().unwrap().change = Some((step, change));
        assert_no_link(&run(&server, home.path(), &approval, 3));
        {
            let mut s = server.lock().unwrap();
            s.base = BASE;
            s.fixture.repo["id"] = json!(17);
            s.fixture.files = Fixture::new().files;
            if s.pull.is_some() {
                s.head = Some(HEAD);
            }
            assert_eq!(s.posts.contains(&NEW_PULL.to_owned()), step == NEW_PULL);
        }
        let found = status(&server, home.path(), 3);
        assert_eq!(found["attempt"]["reason"]["code"], "remote_changed");
        assert_no_link(&found);
    }
}

#[test]
fn concurrent_callers_share_the_durable_claim() {
    let server = Mutex::new(GitHub::new());
    let home = tempfile::tempdir().unwrap();
    let approval = approved(&server, home.path());
    let reached_write = Arc::new(Barrier::new(2));
    let release_write = Arc::new(Barrier::new(2));
    thread::scope(|scope| {
        let first = scope.spawn(|| {
            let mut get = |path: &str, media: &str| server.lock().unwrap().get(path, media);
            let mut post = |path: &str, data: Value| {
                if path == NEW_TREE {
                    reached_write.wait();
                    release_write.wait();
                }
                server.lock().unwrap().post(path, data)
            };
            let client = Client::new(true, &mut get).with_post(&mut post);
            invoke(client, home.path(), Intent::Approved(approval.clone()))
        });
        reached_write.wait();
        let competing = run(&server, home.path(), &approval, 3);
        release_write.wait();
        let finished = structured(first.join().unwrap(), 0);
        assert_eq!(competing["attempt"]["reason"]["code"], "head_unconfirmed");
        assert_eq!(finished["attempt"]["review_url"], REVIEW_URL);
    });
    assert_eq!(server.lock().unwrap().posts, POSTS);
}

#[test]
fn separate_state_directories_race_on_the_create_only_ref() {
    let server = Mutex::new(GitHub::new());
    let first_home = tempfile::tempdir().unwrap();
    let second_home = tempfile::tempdir().unwrap();
    let approval = approved(&server, first_home.path());
    let before_ref = Barrier::new(2);
    let run = |home: &Path| {
        let mut get = |path: &str, media: &str| server.lock().unwrap().get(path, media);
        let mut post = |path: &str, data: Value| {
            if path == NEW_REF {
                before_ref.wait();
            }
            server.lock().unwrap().post(path, data)
        };
        let client = Client::new(true, &mut get).with_post(&mut post);
        invoke(client, home, Intent::Approved(approval.clone()))
    };
    let (a, b) = thread::scope(|scope| {
        let first = scope.spawn(|| run(first_home.path()));
        let second = run(second_home.path());
        (first.join().unwrap(), second)
    });
    let first_won = a.verified_attempt();
    let (winner, loser, loser_home) = if first_won {
        (a, b, &second_home)
    } else {
        (b, a, &first_home)
    };
    assert_eq!(structured(winner, 0)["attempt"]["review_url"], REVIEW_URL);
    assert_eq!(
        structured(loser, 3)["attempt"]["reason"]["issue"]["status"],
        422
    );
    assert_no_link(&status(&server, loser_home.path(), 3));
    let posts = &server.lock().unwrap().posts;
    assert_eq!(
        posts.iter().filter(|path| path.as_str() == NEW_REF).count(),
        2
    );
    assert_eq!(
        posts
            .iter()
            .filter(|path| path.as_str() == NEW_PULL)
            .count(),
        1
    );
}

use std::cell::Cell;

use dispatch_recovery_probe::{
    Ambiguity, Intent, Page, Recovery, Reply, Request, RunId, Submission,
};
use serde_json::{json, Value};

const TITLE: &str = "gh-offload request synthetic-51d768ea";
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ACK: &str = include_str!("fixtures/dispatch-200.json");

fn request() -> Request {
    Request::new(Intent {
        display_title: TITLE.into(),
        repository_id: 9,
        repository_slug: "synthetic-org/dispatch-fixture".into(),
        workflow_id: 7,
        workflow_path: ".github/workflows/dispatch.yml".into(),
        head_branch: "main".into(),
        actor_id: 11,
        head_sha: SHA.into(),
        created: "2026-03-10T12:00:00Z".parse().unwrap()..="2026-03-10T12:01:00Z".parse().unwrap(),
    })
}

fn run() -> Value {
    serde_json::from_str(include_str!("fixtures/run.json")).unwrap()
}

fn run_id() -> RunId {
    RunId::new(421).unwrap()
}

fn page(total: usize, records: &[Value]) -> String {
    json!({ "total_count": total, "workflow_runs": records }).to_string()
}

#[derive(Default)]
struct Replay {
    posts: Cell<u32>,
    reads: Cell<u32>,
}

impl Replay {
    fn submit(&self, request: &mut Request, reply: Option<(u16, &str)>) -> Submission {
        request.submit(|version, intent| {
            assert_eq!(version, "2026-03-10");
            assert_eq!(intent.display_title, TITLE);
            self.posts.set(self.posts.get() + 1);
            reply.map(|(status, body)| Reply { status, body })
        })
    }

    fn recover(&self, request: &mut Request, pages: &[(u16, &str, Option<usize>)]) -> Recovery {
        request.recover(|version, intent, number| {
            assert_eq!(version, "2026-03-10");
            assert_eq!(intent.workflow_id, 7);
            self.reads.set(self.reads.get() + 1);
            pages
                .get(number - 1)
                .map(|&(status, body, next_page)| Page {
                    reply: Reply { status, body },
                    next_page,
                })
        })
    }
}

#[test]
fn versioned_replies_keep_run_id_refusal_and_ambiguity_distinct() {
    use Ambiguity::{MalformedReply, NoReply, UnexpectedStatus};
    use Submission::{Ambiguous, Refused, Returned};

    let wrong_url = ACK.replace("/421\"", "/422\"");
    let cases = [
        (Some((200, ACK)), Returned(run_id())),
        (Some((202, "")), Ambiguous(UnexpectedStatus(202))),
        (Some((204, "")), Ambiguous(UnexpectedStatus(204))),
        (
            Some((
                403,
                r#"{"message":"Resource not accessible by integration","status":"403"}"#,
            )),
            Refused(403),
        ),
        (
            Some((
                429,
                r#"{"message":"API rate limit exceeded","status":"429"}"#,
            )),
            Refused(429),
        ),
        (
            Some((403, "<html>proxy refusal</html>")),
            Ambiguous(MalformedReply),
        ),
        (None, Ambiguous(NoReply)),
        (Some((200, "{")), Ambiguous(MalformedReply)),
        (Some((200, r#"{"id":421}"#)), Ambiguous(MalformedReply)),
        (Some((200, wrong_url.as_str())), Ambiguous(MalformedReply)),
        (
            Some((503, r#"{"message":"Service unavailable"}"#)),
            Ambiguous(UnexpectedStatus(503)),
        ),
    ];
    for (reply, expected) in cases {
        let replay = Replay::default();
        let mut request = request();
        assert_eq!(replay.submit(&mut request, reply), expected, "{reply:?}");
        assert_eq!(replay.submit(&mut request, Some((200, ACK))), expected);
        if !matches!(expected, Ambiguous(_)) {
            assert_eq!(replay.recover(&mut request, &[]), Recovery::Skipped);
            assert_eq!(replay.reads.get(), 0);
        }
        assert_eq!(replay.posts.get(), 1);
    }
}

#[test]
fn dropped_ack_recovers_a_unique_run_beyond_the_first_page() {
    let replay = Replay::default();
    let mut request = request();
    let mut unrelated = run();
    unrelated["id"] = json!(420);
    unrelated["display_title"] = json!("Build");
    let first = page(2, &[unrelated]);
    let second = page(2, &[run()]);
    assert_eq!(
        replay.submit(&mut request, None),
        Submission::Ambiguous(Ambiguity::NoReply)
    );
    assert_eq!(
        replay.recover(
            &mut request,
            &[(200, &first, Some(2)), (200, &second, None)]
        ),
        Recovery::Recovered(run_id())
    );
    assert_eq!(request.state(), Submission::RecoveredFirstAttempt(run_id()));
    assert_eq!(replay.submit(&mut request, None), request.state());
    assert_eq!(replay.recover(&mut request, &[]), Recovery::Skipped);
    assert_eq!(replay.posts.get(), 1);
    assert_eq!(replay.reads.get(), 2);
}

#[test]
fn absence_and_late_visibility_never_repeat_the_post() {
    let replay = Replay::default();
    let mut request = request();
    replay.submit(&mut request, None);
    let mut first = run();
    first["display_title"] = json!("Build");
    first["id"] = json!(419);
    let mut second = first.clone();
    second["id"] = json!(420);
    let same_commit_title_and_time = page(2, &[first, second]);

    for body in [page(0, &[]), same_commit_title_and_time] {
        assert_eq!(
            replay.recover(&mut request, &[(200, &body, None)]),
            Recovery::Absent
        );
        assert_eq!(
            replay.submit(&mut request, Some((200, ACK))),
            Submission::Ambiguous(Ambiguity::NoReply)
        );
    }

    let visible = page(1, &[run()]);
    assert_eq!(
        replay.recover(&mut request, &[(200, &visible, None)]),
        Recovery::Recovered(run_id())
    );
    assert_eq!(replay.posts.get(), 1);
    assert_eq!(replay.reads.get(), 3);
}

#[test]
fn colliding_marker_on_a_later_page_blocks_binding() {
    let replay = Replay::default();
    let mut request = request();
    replay.submit(&mut request, None);
    let mut collision = run();
    collision["id"] = json!(422);
    let first = page(2, &[run()]);
    let second = page(2, &[collision]);
    assert_eq!(
        replay.recover(
            &mut request,
            &[(200, &first, Some(2)), (200, &second, None)]
        ),
        Recovery::Conflict
    );
    assert_eq!(
        replay.submit(&mut request, None),
        Submission::Ambiguous(Ambiguity::NoReply)
    );
    assert_eq!(replay.posts.get(), 1);
    assert_eq!(replay.reads.get(), 2);
}

#[test]
fn matching_title_with_conflicting_identity_stays_ambiguous() {
    let cases = [
        ("actor", json!({"id": 12})),
        ("triggering_actor", json!({"id": 12})),
        ("repository", json!({"id": 10})),
        ("workflow_id", json!(8)),
        ("path", json!(".github/workflows/other.yml")),
        ("head_branch", json!("other")),
        ("head_branch", Value::Null),
        ("run_attempt", json!(2)),
        ("event", json!("push")),
        (
            "head_sha",
            json!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        ),
        ("created_at", json!("2026-03-10T12:01:01Z")),
    ];
    for (field, value) in cases {
        let replay = Replay::default();
        let mut request = request();
        replay.submit(&mut request, None);
        let mut mismatch = run();
        mismatch[field] = value;
        let body = page(1, &[mismatch]);
        assert_eq!(
            replay.recover(&mut request, &[(200, &body, None)]),
            Recovery::Conflict,
            "{field}"
        );
        assert_eq!(
            replay.submit(&mut request, None),
            Submission::Ambiguous(Ambiguity::NoReply)
        );
        assert_eq!(replay.posts.get(), 1);
    }
}

#[test]
fn incomplete_pagination_never_adopts_an_early_match() {
    let matched = page(2, &[run()]);
    let short = page(1, &[]);
    let capped = page(1000, &[run()]);
    let scenarios = [
        vec![(200, matched.as_str(), Some(2))],
        vec![(200, matched.as_str(), None)],
        vec![(200, matched.as_str(), Some(1))],
        vec![
            (200, matched.as_str(), Some(2)),
            (200, matched.as_str(), None),
        ],
        vec![
            (200, matched.as_str(), Some(2)),
            (200, short.as_str(), None),
        ],
        vec![(200, matched.as_str(), Some(2)), (429, "{}", None)],
        vec![(200, matched.as_str(), Some(2)), (200, "{", None)],
        vec![(200, capped.as_str(), None)],
    ];
    for pages in scenarios {
        let replay = Replay::default();
        let mut request = request();
        replay.submit(&mut request, None);
        assert_eq!(
            replay.recover(&mut request, &pages),
            Recovery::Incomplete,
            "{pages:?}"
        );
        assert_eq!(
            replay.submit(&mut request, None),
            Submission::Ambiguous(Ambiguity::NoReply)
        );
        assert_eq!(replay.posts.get(), 1);
    }
}

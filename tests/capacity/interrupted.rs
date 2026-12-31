use gh_offload::actions::{
    ActionsTransport, Dispatch, PublicRequest, Response, RunPage, Submission, WorkflowPolicy,
    recover, submit,
};
use gh_offload::journal::Journal;

use super::*;

#[derive(Default)]
struct LostReply {
    writes: usize,
    reads: usize,
}

impl ActionsTransport for LostReply {
    fn post_dispatch(&mut self, _: &str, _: &str, _: &Dispatch<'_>) -> Option<Response> {
        self.writes += 1;
        None
    }

    fn list_runs(&mut self, _: &str, _: &str) -> Option<RunPage> {
        self.reads += 1;
        Some(RunPage {
            response: Response {
                status: 200,
                body: br#"{"total_count":0,"workflow_runs":[]}"#.to_vec(),
            },
            next_page: None,
        })
    }
}

#[test]
fn a_replayed_plan_after_a_lost_reply_cannot_bypass_the_journal() {
    let mut item = request(1, 11);
    let decide = |item| {
        plan(
            CAPACITY,
            NOW,
            complete(NOW, 0),
            complete(NOW, API),
            &BTreeMap::from([(repo(11), available(NOW, 3))]),
            &[item],
        )
        .unwrap()
    };
    let first_plan = decide(item);
    assert_eq!(first_plan, [(item.id, Decision::Candidate)]);

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("journal");
    let source = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let policy =
        WorkflowPolicy::new("example/checks", repo(11), repo(22), "main", Some(source)).unwrap();
    let send = |journal: &Journal, endpoint: &mut LostReply| {
        submit(
            journal,
            &policy,
            repo(33),
            id(2),
            PublicRequest {
                id: id(1),
                workflow_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                source_sha: source,
                issued_at: NOW - 10,
                expires_at: NOW + 50,
                argv: &["echo".to_owned(), "offline fixture".to_owned()],
                public_outputs: None,
            },
            NOW,
            endpoint,
        )
        .unwrap()
    };
    let mut endpoint = LostReply::default();
    {
        let journal = Journal::open(&path).unwrap();
        assert_eq!(send(&journal, &mut endpoint), Submission::Uncertain);
    }
    let reopened = Journal::open_existing(&path).unwrap().unwrap();
    assert_eq!(decide(item), first_plan);
    assert_eq!(send(&reopened, &mut endpoint), Submission::Uncertain);
    assert_eq!(
        recover(&reopened, item.id, &mut endpoint).unwrap(),
        Submission::Uncertain
    );
    item.state = RequestState::Uncertain;
    assert_eq!(
        decide(item),
        [(item.id, Decision::Deferred(Deferral::SubmissionUncertain))]
    );
    assert_eq!(endpoint.writes, 1);
    assert_eq!(endpoint.reads, 1);
}

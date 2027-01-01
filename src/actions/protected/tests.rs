use super::*;
use std::cell::{Cell, RefCell};

const ORIGIN: &str = "https://storage.example.net";
const WORKER: &str = "0123456789abcdef0123456789abcdef";

fn recipe() -> Value {
    json!({"version":1,"repo":"Example/Private","sha":"a".repeat(40),
          "argv":["printf","%s","synthetic private marker"],"timeout_seconds":45,
          "files":["Cargo.toml"],"outputs":["out/output.json"]})
}

fn task() -> Task {
    Task::read(recipe().to_string().as_bytes()).unwrap()
}

#[test]
fn offline_approval_covers_every_byte_and_destination() {
    let nonce = Id::generate().unwrap();
    let task = task();
    let token = task.approval(nonce, ORIGIN).unwrap();
    assert_eq!(token, task.approval(nonce, ORIGIN).unwrap());
    assert_ne!(
        token,
        task.approval(nonce, "https://other.example.net").unwrap()
    );
    let mut recipe = recipe();
    recipe["argv"][2] = json!("changed");
    let changed = Task::read(recipe.to_string().as_bytes()).unwrap();
    assert_ne!(token, changed.approval(nonce, ORIGIN).unwrap());
    for bad in [
        "http://storage.example.net",
        "https://u@storage.example.net",
        "https://storage.example.net/other",
        "https://storage.example.net?debug",
        "https://storage.example.net:3000",
    ] {
        assert!(client::checked_origin(bad).is_err());
    }
    assert_eq!(
        client::checked_origin(&format!("{ORIGIN}/")).unwrap(),
        ORIGIN
    );
}

#[test]
fn rejects_bad_manifests_before_contacting_the_worker() {
    for (field, bad) in [
        ("argv", json!([])),
        ("argv", json!(["echo", "\u{0}"])),
        ("timeout_seconds", json!(901)),
        ("repo", json!("example/../repo")),
        ("sha", json!("main")),
        ("files", json!(["../file"])),
        ("files", json!([".env"])),
        ("files", json!([".github/workflows/jobs.yml"])),
        ("outputs", json!(["Receipt.json/test"])),
        ("outputs", json!(["changes.patch"])),
        ("outputs", json!(["A/b", "a"])),
        ("outputs", json!(["Foo", "foo"])),
        ("outputs", json!(vec!["file"; 9])),
        ("not_allowed", json!(true)),
    ] {
        let mut body = recipe();
        body[field] = bad;
        assert!(Task::read(body.to_string().as_bytes()).is_err(), "{field}");
    }
}

#[derive(Default)]
struct Fixture {
    posts: RefCell<Vec<String>>,
    lose_dispatch: bool,
    delay_bind: Cell<bool>,
}
impl Remote for Fixture {
    fn origin(&self) -> &str {
        ORIGIN
    }
    fn preflight(&self, task: &Task) -> Result<Identity> {
        Ok(Identity {
            repository_id: "123".into(),
            workflow_ref: format!(
                "{}/.github/workflows/gh-offload-private.yml@refs/heads/main",
                task.repo
            ),
            workflow_sha: task.sha.clone(),
            actor_id: "7".into(),
        })
    }
    fn post(&self, path: &str, data: &Value) -> Result<Value> {
        self.posts.borrow_mut().push(path.to_string());
        if path.is_empty() {
            assert_eq!(data["input"]["argv"][2], "synthetic private marker");
            assert_eq!(data["input"]["files"][0]["path"], "Cargo.toml");
            return Ok(json!({"request_id":WORKER}));
        }
        assert_eq!(path, format!("{WORKER}/bind"));
        assert_eq!(data, &json!({"run_id":"55","run_attempt":"1"}));
        if self.delay_bind.replace(false) {
            return Err("storage_unavailable");
        }
        let mut bound = serde_json::to_value(self.preflight(&task())?).unwrap();
        bound["run_id"] = json!("55");
        bound["run_attempt"] = json!("1");
        Ok(json!({"bound":bound}))
    }
    fn dispatch(&self, _task: &Task, saved: &Saved) -> Result<u64> {
        self.posts.borrow_mut().push("github".into());
        assert_eq!(
            client::dispatch_body(saved).unwrap(),
            json!({"ref":"main","inputs":{"request_id":WORKER}})
        );
        if self.lose_dispatch {
            Err(UNCONFIRMED)
        } else {
            Ok(55)
        }
    }
}

#[test]
fn lost_acknowledgement_seals_input_and_a_repeat_never_posts() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::open(&dir.path().join("journal")).unwrap();
    let id = Id::generate().unwrap();
    let service = Fixture {
        lose_dispatch: true,
        ..Fixture::default()
    };
    let mut record = json!({});
    let task = task();
    let approval = task.approval(id, ORIGIN).unwrap();
    assert_eq!(
        submit(&journal, id, &service, &task, &approval, &mut record),
        Err(UNCONFIRMED)
    );
    assert_eq!(
        submit(&journal, id, &service, &task, &approval, &mut record),
        Err("private_request_already_claimed")
    );
    assert_eq!(
        Saved::load(&journal, id, ORIGIN).unwrap().run(&journal, id),
        Err(UNCONFIRMED)
    );
    assert_eq!(&*service.posts.borrow(), &["", "github"]);
    for item in std::fs::read_dir(dir.path().join("journal")).unwrap() {
        let bytes = std::fs::read_to_string(item.unwrap().path()).unwrap();
        assert!(
            !bytes.contains("synthetic private marker")
                && !bytes.contains("Cargo.toml")
                && !bytes.contains("output.json")
        )
    }
}

#[test]
fn delayed_bind_resumes_from_the_exact_run_and_rejects_mismatches() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::open(&dir.path().join("journal")).unwrap();
    let id = Id::generate().unwrap();
    let service = Fixture {
        delay_bind: Cell::new(true),
        ..Fixture::default()
    };
    let mut record = json!({});
    let task = task();
    assert_eq!(
        submit(
            &journal,
            id,
            &service,
            &task,
            &task.approval(id, ORIGIN).unwrap(),
            &mut record
        ),
        Err("storage_unavailable")
    );
    assert_eq!(record["remote"]["run_id"], "55");
    assert!(Saved::load(&journal, id, "https://other.invalid").is_err());
    let saved = Saved::load(&journal, id, ORIGIN).unwrap();
    saved
        .bind(&service, saved.run(&journal, id).unwrap())
        .unwrap();
    assert_eq!(
        service
            .posts
            .borrow()
            .iter()
            .filter(|s| *s == "github")
            .count(),
        1
    );
    let status = service
        .post(
            &format!("{WORKER}/bind"),
            &json!({"run_id":"55","run_attempt":"1"}),
        )
        .unwrap();
    for field in [
        "actor_id",
        "repository_id",
        "workflow_ref",
        "workflow_sha",
        "run_id",
        "run_attempt",
    ] {
        let mut invalid = status.clone();
        invalid["bound"][field] = json!("2");
        assert_eq!(saved.verify(&invalid, 55), Err(BAD_BINDING));
    }
}

use super::*;
use rusqlite::Connection;
use serde_json::{Value, json};

const SECRET: &str = "synthetic-webhook";

fn delivery() -> Value {
    json!({
        "action": "completed",
        "repository": {"id": 456, "private": false, "visibility": "public", "full_name": "marker/name"},
        "workflow_run": {
            "id": 789, "status": "completed", "event": "workflow_dispatch",
            "path": ".github/workflows/codex-agent.yml", "run_attempt": 1,
            "conclusion": "failure", "display_title": "marker-prompt",
            "logs_url": "https://marker.invalid/logs"
        },
        "claims": {"credential": "marker-credential"}
    })
}

fn signed(body: &[u8]) -> Hook {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(body);
    let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    let mut hook = Hook::new(SECRET, Some(&signature)).unwrap();
    for chunk in body.chunks(13) {
        hook.push(chunk).unwrap();
    }
    hook
}

fn submit(payload: &Value, allowed: &str) -> Option<Completion> {
    signed(&serde_json::to_vec(payload).unwrap())
        .finish("workflow_run", allowed)
        .unwrap()
}

#[test]
fn ping_requires_a_signature_over_the_exact_bytes() {
    // Independent synthetic HMAC from Python's hmac.digest.
    let signature = "sha256=4efca23fa3288f22274b1e78d9b3e58f1eb967b17dd2a5c36515cb15083e9db4";
    let mut ping = Hook::new(SECRET, Some(signature)).unwrap();
    ping.push(b"{ \"zen\": \"sample\" }\n").unwrap();
    assert_eq!(ping.finish("ping", ""), Ok(None));

    let mut changed = Hook::new(SECRET, Some(signature)).unwrap();
    changed.push(b"{ \"zen\": \"sample\" }").unwrap();
    assert_eq!(changed.finish("ping", ""), Err(Rejection::Unauthorized));
}

#[test]
fn authentication_precedes_json_parsing() {
    for header in [
        None,
        Some(""),
        Some("sha1=00"),
        Some("sha256=ff"),
        Some(&format!("sha256={}", "x".repeat(64))),
    ] {
        assert!(matches!(
            Hook::new(SECRET, header),
            Err(Rejection::Unauthorized)
        ));
    }
    let bogus = format!("sha256={}", "0".repeat(64));
    assert!(matches!(
        Hook::new("", Some(&bogus)),
        Err(Rejection::Unauthorized)
    ));
    let mut hook = Hook::new(SECRET, Some(&bogus)).unwrap();
    hook.push(b"{").unwrap();
    assert_eq!(
        hook.finish("workflow_run", "456"),
        Err(Rejection::Unauthorized)
    );
    assert_eq!(
        signed(b"{").finish("workflow_run", "456"),
        Err(Rejection::BadRequest)
    );
}

#[test]
fn body_limit_applies_across_chunks() {
    let mut hook = signed(b"");
    hook.push(&vec![0; MAX_BODY - 1]).unwrap();
    hook.push(&[0]).unwrap();
    assert_eq!(hook.push(&[0]), Err(Rejection::TooLarge));
    assert_eq!(
        signed(b"").push(&vec![0; MAX_BODY + 1]),
        Err(Rejection::TooLarge)
    );
}

#[test]
fn only_enrolled_public_repositories_match() {
    let mut payload = delivery();
    assert_eq!(
        submit(&payload, "5, 456,7"),
        Some(Completion {
            repo: Id(456),
            run: Id(789)
        })
    );
    for allowed in ["", "1456,4560", "0456,+456", "marker/name"] {
        assert_eq!(submit(&payload, allowed), None);
    }
    payload["repository"]["private"] = json!(true);
    assert_eq!(submit(&payload, "456"), None);
    payload["repository"]
        .as_object_mut()
        .unwrap()
        .remove("private");
    assert_eq!(submit(&payload, "456"), None);
    payload["repository"] = json!({"id":456, "private":false, "visibility":"internal"});
    assert_eq!(submit(&payload, "456"), None);
}

#[test]
fn unrelated_events_and_reruns_are_ignored() {
    let payload = delivery();
    for event in ["", "push", "workflow_job", "ping"] {
        assert_eq!(
            signed(payload.to_string().as_bytes()).finish(event, "456"),
            Ok(None)
        );
    }
    for (field, value) in [
        ("/action", json!("requested")),
        ("/workflow_run/status", json!("in_progress")),
        ("/workflow_run/event", json!("push")),
        (
            "/workflow_run/path",
            json!(".github/workflows/codex-agent.yml@main"),
        ),
        ("/workflow_run/run_attempt", json!(0)),
        ("/workflow_run/run_attempt", json!(2)),
        ("/workflow_run/run_attempt", json!("1")),
        ("/workflow_run/run_attempt", Value::Null),
    ] {
        let mut changed = payload.clone();
        *changed.pointer_mut(field).unwrap() = value;
        assert_eq!(submit(&changed, "456"), None, "{field}");
    }
}

#[test]
fn both_ids_must_be_positive_safe_json_integers() {
    for field in ["/repository/id", "/workflow_run/id"] {
        for bad in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!("456"),
            json!(null),
            json!(9007199254740992_u64),
        ] {
            let mut payload = delivery();
            *payload.pointer_mut(field).unwrap() = bad;
            assert_eq!(submit(&payload, "0,-1,1.5,456,9007199254740992"), None);
        }
    }
    let mut payload = delivery();
    payload["repository"]["id"] = json!(1);
    payload["workflow_run"]["id"] = json!(9007199254740991_u64);
    assert_eq!(
        submit(&payload, "1"),
        Some(Completion {
            repo: Id(1),
            run: Id(MAX_SAFE_INTEGER)
        })
    );
}

#[test]
fn read_requires_a_separate_exact_lowercase_hex_bearer() {
    let token = "ab01".repeat(16);
    for header in [
        None,
        Some(token.clone()),
        Some(format!("Basic {token}")),
        Some(format!("Bearer {SECRET}")),
        Some(format!("Bearer {token} ")),
        Some(format!("Bearer {}", "b".repeat(64))),
    ] {
        assert_eq!(
            read_cursor(&token, header.as_deref(), None),
            Err(Rejection::Unauthorized)
        );
    }
    for bad in [
        token.to_uppercase(),
        "x".repeat(64),
        "a".repeat(63),
        "0".repeat(65),
    ] {
        assert_eq!(
            read_cursor(&bad, Some(&format!("Bearer {bad}")), Some("after=0")),
            Err(Rejection::Unauthorized)
        );
    }
}

#[test]
fn cursor_is_required_unambiguous_and_safe() {
    let token = "ab01".repeat(16);
    let header = format!("Bearer {token}");
    let read = |q| read_cursor(&token, Some(&header), q);
    assert_eq!(read(Some("after=0")), Ok(0));
    assert_eq!(read(Some("after=9007199254740991")), Ok(MAX_SAFE_INTEGER));
    for query in [
        None,
        Some("after="),
        Some("after=-1"),
        Some("after=+1"),
        Some("after=1.5"),
        Some("after=1e2"),
        Some("after=1&after=2"),
        Some("after=9007199254740992"),
        Some("after=18446744073709551616"),
    ] {
        assert_eq!(read(query), Err(Rejection::BadRequest));
    }
}

fn database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../schema.sql")).unwrap();
    db
}

fn page(db: &Connection, after: u64) -> Page {
    let mut query = db.prepare(PAGE).unwrap();
    let events = query
        .query_map([after as f64], |row| {
            let id = |key| Id::try_from(row.get::<_, u64>(key).unwrap()).unwrap();
            Ok(Event {
                id: id("id"),
                repo: id("repo"),
                run: id("run"),
            })
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    Page { events }
}

#[test]
fn repeated_signed_delivery_stores_and_returns_only_the_permitted_fields() {
    let db = database();
    for expected in [1, 0] {
        let completion = submit(&delivery(), "456").unwrap();
        assert_eq!(
            db.execute(INSERT, [completion.repo.0 as f64, completion.run.0 as f64])
                .unwrap(),
            expected
        );
    }
    let rows = db.prepare("SELECT * FROM completions").unwrap();
    assert_eq!(rows.column_names(), ["id", "repo", "run", "created"]);
    let created: i64 = db
        .query_row("SELECT created FROM completions", [], |row| row.get(0))
        .unwrap();
    assert!(created > 0);
    let json = serde_json::to_string(&page(&db, 0)).unwrap();
    assert_eq!(json, r#"{"events":[{"id":1,"repo":456,"run":789}]}"#);
    assert!(!json.contains("marker") && !json.contains(SECRET));
    assert_eq!(db.execute(INSERT, [457, 789]).unwrap(), 1);
}

#[test]
fn pagination_is_bounded_ordered_and_exclusive() {
    let db = database();
    for run in (1..=258).rev() {
        db.execute(INSERT, [456, run]).unwrap();
    }
    let first = page(&db, 0);
    assert_eq!(first.events.len(), 256);
    for (i, event) in first.events.iter().enumerate() {
        assert_eq!(event.id.0, i as u64 + 1);
        assert_eq!(event.run.0, 258 - i as u64);
    }
    let rest = page(&db, 256);
    assert_eq!(
        serde_json::to_value(rest).unwrap(),
        json!({"events":[
            {"id":257, "repo":456, "run":2}, {"id":258, "repo":456, "run":1}
        ]})
    );
    assert!(page(&db, 258).events.is_empty());
}

#[test]
fn expiry_hides_then_deletes_old_events_without_reusing_cursors() {
    let db = database();
    db.execute(INSERT, [1, 2]).unwrap();
    assert_eq!(db.execute(EXPIRE, []).unwrap(), 0);
    db.execute("UPDATE completions SET created = unixepoch() - 86400", [])
        .unwrap();
    assert!(page(&db, 0).events.is_empty());
    assert_eq!(db.execute(EXPIRE, []).unwrap(), 1);
    assert_eq!(db.execute(EXPIRE, []).unwrap(), 0);
    db.execute(INSERT, [1, 3]).unwrap();
    assert_eq!(page(&db, 1).events[0].id, Id(2));
}

#[test]
fn database_preserves_the_largest_safe_id_and_rejects_out_of_range_values() {
    let db = database();
    let max = MAX_SAFE_INTEGER as f64;
    db.execute(INSERT, [max, max]).unwrap();
    assert_eq!(
        serde_json::to_value(page(&db, 0)).unwrap(),
        json!({"events":[{"id":1,"repo":MAX_SAFE_INTEGER,"run":MAX_SAFE_INTEGER}]})
    );
    for pair in [
        [0., 1.],
        [1., 0.],
        [max + 1., 1.],
        [1., max + 1.],
        [1., 1.5],
    ] {
        assert!(db.execute(INSERT, pair).is_err());
    }
}

#[test]
fn signed_arrays_do_not_substitute_for_named_github_fields() {
    let mut payload = delivery();
    payload["repository"] = json!([456, false, "public"]);
    assert_eq!(submit(&payload, "456"), None);
    let mut payload = delivery();
    payload["workflow_run"] = json!([
        789,
        "completed",
        "workflow_dispatch",
        ".github/workflows/codex-agent.yml",
        1
    ]);
    assert_eq!(submit(&payload, "456"), None);
    let payload = delivery();
    let array = json!(["completed", payload["repository"], payload["workflow_run"]]);
    assert_eq!(submit(&array, "456"), None);
}

use gh_offload::result::{ExpectedReceipt, MAX_RESULT_BYTES, ReceiptError, TaskOutcome};
use serde_json::{Value, json};

const RECEIPT: &str = r#"{
  "schema_version": 1,
  "request_id": "req_0123456789abcdef0123456789abcdef",
  "repository_id": "123",
  "actor_id": "456",
  "run_id": "789",
  "attempt": 1,
  "job": "public-check",
  "workflow_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "source_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "outcome": {"state": "exited", "exit_code": 17}
}"#;

fn expected() -> ExpectedReceipt<'static> {
    ExpectedReceipt {
        request_id: "0123456789abcdef0123456789abcdef".parse().unwrap(),
        repository_id: 123.try_into().unwrap(),
        actor_id: 456.try_into().unwrap(),
        run_id: 789.try_into().unwrap(),
        attempt: 1.try_into().unwrap(),
        workflow_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        source_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    }
}

fn receipt() -> Value {
    serde_json::from_str(RECEIPT).unwrap()
}

#[test]
fn verifies_known_outcomes_and_names_exact_attempt() {
    let expected = expected();
    assert_eq!(expected.artifact_name(), "gh-offload-result-v1-789-1");
    assert_eq!(
        expected.validate(RECEIPT.as_bytes()),
        Ok(TaskOutcome::Exited { exit_code: 17 }),
    );
    for (outcome, want) in [
        (
            json!({"state": "exited", "exit_code": 0}),
            TaskOutcome::Exited { exit_code: 0 },
        ),
        (
            json!({"state": "exited", "exit_code": 255}),
            TaskOutcome::Exited { exit_code: 255 },
        ),
        (
            json!({"state": "start_failed"}),
            TaskOutcome::StartFailed {},
        ),
        (json!({"state": "signaled"}), TaskOutcome::Signaled {}),
    ] {
        let mut receipt = receipt();
        receipt["outcome"] = outcome;
        assert_eq!(expected.validate(receipt.to_string().as_bytes()), Ok(want));
    }
}

#[test]
fn rejects_mismatched_and_noncanonical_identities() {
    let expected = expected();
    for (key, value) in [
        ("request_id", json!("req_1123456789abcdef0123456789abcdef")),
        ("request_id", json!("req_0123456789ABCDEF0123456789ABCDEF")),
        ("request_id", json!("0123456789abcdef0123456789abcdef")),
        ("repository_id", json!("124")),
        ("repository_id", json!("0123")),
        ("actor_id", json!("457")),
        ("actor_id", json!("456\n")),
        ("run_id", json!("790")),
        ("run_id", json!("0")),
        ("run_id", json!("+789")),
        ("attempt", json!(2)),
        ("workflow_sha", json!("c".repeat(40))),
        ("source_sha", json!("c".repeat(40))),
    ] {
        let mut receipt = receipt();
        receipt[key] = value;
        assert_eq!(
            expected.validate(receipt.to_string().as_bytes()),
            Err(ReceiptError::Identity),
            "{receipt}"
        );
    }
}

#[test]
fn rejects_inconsistent_and_malformed_receipts() {
    let expected = expected();
    for (key, value) in [
        ("schema_version", json!(2)),
        ("repository_id", json!(123)),
        ("attempt", json!(0)),
        ("attempt", json!("1")),
        ("job", json!("Validate and run the public check")),
        ("workflow_sha", json!("A".repeat(40))),
        ("source_sha", json!("b".repeat(39))),
        ("argv", json!(["synthetic command"])),
        ("outcome", json!(["exited", 17])),
        ("outcome", json!({"state": "exited"})),
        ("outcome", json!({"state": "exited", "exit_code": null})),
        ("outcome", json!({"state": "exited", "exit_code": -1})),
        ("outcome", json!({"state": "exited", "exit_code": 256})),
        ("outcome", json!({"state": "exited", "exit_code": 17.0})),
        ("outcome", json!({"state": "start_failed", "exit_code": 78})),
        ("outcome", json!({"state": "signaled", "exit_code": null})),
        ("outcome", json!({"state": "signaled", "signal": 15})),
        ("outcome", json!({"state": "cancelled"})),
    ] {
        let mut receipt = receipt();
        receipt[key] = value;
        assert_eq!(
            expected.validate(receipt.to_string().as_bytes()),
            Err(ReceiptError::Invalid),
            "{receipt}"
        );
    }

    for malformed in [
        RECEIPT.replace("\"attempt\": 1,", ""),
        RECEIPT.replace("\"attempt\": 1,", "\"attempt\": 1, \"attempt\": 1,"),
        RECEIPT.replace("\"state\": \"exited\"", "\"state\": \"exited\", \"state\": \"exited\""),
        RECEIPT.replace("\"exit_code\": 17", "\"exit_code\": 17, \"exit_code\": 17"),
        format!("{RECEIPT}{{}}"),
        json!([1, "req_0123456789abcdef0123456789abcdef", "123", "456", "789", 1, "public-check", expected.workflow_sha, expected.source_sha, {"state": "exited", "exit_code": 17}]).to_string(),
    ] {
        assert_eq!(expected.validate(malformed.as_bytes()), Err(ReceiptError::Invalid), "{malformed}");
    }
    assert_eq!(expected.validate(&[b'{', 0xff]), Err(ReceiptError::Invalid));
}

#[test]
fn bounds_uncompressed_bytes_before_parsing() {
    let expected = expected();
    let mut bytes = RECEIPT.as_bytes().to_vec();
    bytes.resize(MAX_RESULT_BYTES, b' ');
    assert_eq!(
        expected.validate(&bytes),
        Ok(TaskOutcome::Exited { exit_code: 17 })
    );
    bytes.push(b' ');
    assert_eq!(expected.validate(&bytes), Err(ReceiptError::Size));
    assert_eq!(expected.validate(b""), Err(ReceiptError::Size));
}

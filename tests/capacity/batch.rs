use std::process::Command;

use serde_json::{Value, json};

const ARGS: &[&str] = &[
    "--public",
    "--disposable",
    "--ceiling=4",
    "--headroom=2",
    "--dry-run",
];

fn task(index: usize) -> Value {
    json!({
        "request_id": format!("req_{index:032x}"),
        "repo": format!("fixture/project-{}", index % 3),
        "sha": "a".repeat(40),
        "argv": ["private-marker", "", "literal '雪' $(false)"]
    })
}

fn invoke(input: &str, args: &[&str], code: i32) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("batch.json");
    std::fs::write(&file, input).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
        .env_clear()
        .env("GH_OFFLOAD_DATA_DIR", dir.path())
        .args(["batch", "--json", "--manifest"])
        .arg(&file)
        .args(args)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(code), "{stdout}");
    assert!(output.stderr.is_empty());
    assert!(!stdout.contains("private-marker"));
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    serde_json::from_str(&stdout).unwrap()
}

#[test]
fn preview_bounds_the_first_wave_and_accounts_for_all_500_requests() {
    let tasks: Vec<_> = (1..=500).map(task).collect();
    let input = json!({"schema_version": 1, "tasks": tasks}).to_string();
    let report = invoke(&input, ARGS, 0);
    assert_eq!(report["outcome"], "previewed");
    assert_eq!(report["capacity"], 2);
    assert_eq!(report["counts"]["ready"], 2);
    assert_eq!(report["counts"]["pending"], 498);
    for (i, row) in report["tasks"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["request_id"], tasks[i]["request_id"]);
        assert_eq!(row["repo"], tasks[i]["repo"]);
        assert_eq!(row["state"], if i < 2 { "ready" } else { "pending" });
        assert!(row["exit_code"].is_null());
    }
}

#[test]
fn batch_rejects_missing_approval_bad_limits_and_unrelated_options() {
    let input = json!({"schema_version":1,"tasks":[task(1)]}).to_string();
    for flag in ["--public", "--disposable", "--ceiling=4"] {
        let args: Vec<_> = ARGS.iter().copied().filter(|arg| *arg != flag).collect();
        invoke(&input, &args, 2);
    }
    for flag in [
        "--ceiling=0",
        "--ceiling=501",
        "--headroom=4",
        "--headroom=-1",
        "--timeout=3601",
        "--detach",
        "--public",
        "--github-app-installation",
        "--",
    ] {
        let mut args = ARGS.to_vec();
        if flag.starts_with("--ceiling") {
            args.remove(2);
        } else if flag.starts_with("--headroom") {
            args.remove(3);
        }
        args.push(flag);
        invoke(&input, &args, 2);
    }
    invoke(
        &input,
        &["--offline", "--public", "--disposable", "--ceiling=1"],
        2,
    );
}

#[test]
fn manifest_is_strict_bounded_and_validated_through_the_last_task() {
    for input in [
        r#"{"schema_version":1,"tasks":[]}"#.to_owned(),
        format!(
            r#"{{"schema_version":1,"schema_version":1,"tasks":[{}]}}"#,
            task(1)
        ),
        format!(r#"{{"schema_version":2,"tasks":[{}]}}"#, task(1)),
        format!(
            r#"{{"schema_version":1,"extra":false,"tasks":[{}]}}"#,
            task(1)
        ),
        format!("[1,[{}]]", task(1)),
        json!({"schema_version":1,"tasks":(1..=501).map(task).collect::<Vec<_>>()}).to_string(),
        format!(
            "{}{}",
            " ".repeat(4 * 1024 * 1024),
            json!({"schema_version":1,"tasks":[task(1)]})
        ),
    ] {
        invoke(&input, ARGS, 2);
    }
    let mut missing = task(2);
    missing.as_object_mut().unwrap().remove("request_id");
    let mut invalid = vec![
        missing,
        json!([format!("{:032x}", 2), "fixture/a", "a".repeat(40), ["true"]]),
    ];
    for (key, value) in [
        ("request_id", json!("bad")),
        ("request_id", json!(format!("{:032X}", 10))),
        ("repo", json!("example.org/other/repo")),
        ("sha", json!("main")),
        ("argv", json!([])),
        ("argv", json!(["-bad"])),
        ("argv", json!(["run", "a\0b"])),
        ("argv", json!(["run", "a".repeat(4097)])),
        ("argv", json!(["run", "\n".repeat(4000)])),
        ("argv", json!(vec!["x"; 65])),
        ("env", json!({})),
    ] {
        let mut bad = task(2);
        bad[key] = value;
        invalid.push(bad);
    }
    for bad in invalid {
        invoke(
            &json!({"schema_version":1, "tasks":[task(10),bad]}).to_string(),
            ARGS,
            2,
        );
    }
}

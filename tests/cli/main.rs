use std::process::{Command, Output, Stdio};

use serde_json::Value;

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const REPO: &str = "Example/Fixture";
const MARKER: &str = "synthetic-秘密-do-not-echo";

fn invoke(args: &[&str]) -> Output {
    let sandbox = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
        .env_clear()
        .env("GH_OFFLOAD_DATA_DIR", sandbox.path())
        .env("GH_OFFLOAD_GITHUB_TOKEN", "deliberately invalid fixture")
        .current_dir(sandbox.path())
        .stdin(Stdio::null())
        .args(args)
        .output()
        .unwrap();
    assert!(sandbox.path().read_dir().unwrap().next().is_none());
    assert!(output.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&output.stdout).contains(MARKER));
    output
}

fn record(output: &Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code));
    let text = std::str::from_utf8(&output.stdout).unwrap();
    assert_eq!(text.lines().count(), 1);
    let value: Value = serde_json::from_str(text).unwrap();
    for field in [
        "schema_version",
        "request_id",
        "backend",
        "repo_id",
        "source",
        "snapshot_digest",
        "remote",
        "phase",
        "outcome",
        "exit_code",
        "outputs",
        "error",
        "next_action",
    ] {
        assert!(value.get(field).is_some(), "missing field {field}");
    }
    assert_eq!(value["schema_version"], 1);
    assert!(value["exit_code"].is_null());
    assert!(value["remote"].is_null());
    assert_eq!(value["outputs"], serde_json::json!([]));
    value
}

#[test]
fn offline_preview_uses_literal_argv_and_redacts_every_element() {
    let args = [
        "--json",
        "run",
        "--dry-run",
        "--offline",
        "--repo",
        REPO,
        "--sha",
        SHA,
        "--public",
        "--",
        MARKER,
        "space followed by 'quotes'",
        "",
        "café",
        "--jsonl",
        "--",
    ];
    let value = record(&invoke(&args), 0);
    assert_eq!(value["outcome"], "previewed");
    assert!(value["request_id"].as_str().unwrap().starts_with("req_"));
    assert_eq!(value["source"]["repo"], REPO);
    assert_eq!(value["source"]["sha"], SHA);
    assert_eq!(value["source"]["lookup"]["reason"], "offline");
    assert_eq!(value["authentication"]["state"], "not_checked");
    assert_eq!(value["plan"]["billing"], "unknown");
    assert_eq!(value["plan"]["publication"], "public_acknowledged");
    assert_eq!(
        value["plan"]["task"]["command"],
        serde_json::json!({
            "executable": "redacted", "argument_count": 5
        })
    );
    let output = invoke(&args[1..]);
    let terminal = String::from_utf8(output.stdout).unwrap();
    assert!(terminal.contains("The job did not run."));
    assert!(terminal.contains("Executable and 5 command arguments withheld."));
    assert!(!terminal.contains("café"));
    assert!(!terminal.contains("space followed"));
}

#[test]
fn offline_preview_validates_and_lists_explicit_public_outputs() {
    let base = [
        "run",
        "--dry-run",
        "--offline",
        "--repo",
        REPO,
        "--sha",
        SHA,
    ];
    let preview =
        |extra: &[&str]| invoke(&[&["--json"], &base[..], extra, &["--", MARKER]].concat());
    let output = record(
        &preview(&[
            "--public",
            "--public-output=report.xml",
            "--public-output",
            "target/tool",
        ]),
        0,
    );
    assert_eq!(
        output["public_outputs"],
        serde_json::json!(["report.xml", "target/tool"])
    );
    assert!(
        record(&preview(&["--public"]), 0)
            .get("public_outputs")
            .is_none()
    );
    assert_eq!(
        record(&preview(&["--public-output", "report.xml"]), 2)["error"]["code"],
        "public_output_opt_in_required"
    );
    for path in [
        "",
        "/root",
        "dir/../out",
        "dir/./out",
        "dir//out",
        "dir/",
        ".git/config",
        "dir/.env",
        "dir\\out",
        "C:/file",
        "dir/*",
        "dir/[a]",
        "dir/a?",
        "line\n",
        "dir/雪",
        &"a".repeat(241),
    ] {
        assert_eq!(
            record(
                &preview(&["--public", &format!("--public-output={path}")]),
                2
            )["error"]["code"],
            "invalid_public_output"
        );
    }
    assert_eq!(
        record(
            &preview(&["--public", "--public-output", "out", "--public-output=out"]),
            2
        )["error"]["code"],
        "invalid_public_output"
    );
    assert_eq!(
        record(
            &preview(&["--public", "--snapshot", "recipe", "--public-output=out"]),
            2
        )["error"]["code"],
        "public_output_opt_in_required"
    );
    let too_many = [
        "--public",
        "--public-output=a",
        "--public-output=b",
        "--public-output=c",
        "--public-output=d",
        "--public-output=e",
        "--public-output=f",
        "--public-output=g",
        "--public-output=h",
        "--public-output=i",
    ];
    assert_eq!(
        record(&preview(&too_many), 2)["error"]["code"],
        "invalid_public_output"
    );
}

#[test]
fn empty_executable_is_a_structured_usage_error() {
    let output = invoke(&[
        "run",
        "--dry-run",
        "--offline",
        "--repo",
        REPO,
        "--sha",
        SHA,
        "--json",
        "--",
        "",
    ]);
    assert_eq!(record(&output, 2)["error"]["code"], "command_required");
}

#[test]
fn option_like_executable_never_changes_output_mode() {
    let output = invoke(&[
        "run",
        "--dry-run",
        "--offline",
        "--repo",
        REPO,
        "--sha",
        SHA,
        "--jsonl",
        "--",
        "--help",
    ]);
    let value = record(&output, 0);
    assert_eq!(value["event"], "result");
    assert_eq!(value["sequence"], 1);
    assert_eq!(value["outcome"], "previewed");
    assert_eq!(value["plan"]["task"]["command"]["argument_count"], 0);
}

#[test]
fn invalid_options_and_ambiguous_sources_keep_the_requested_format() {
    for (args, expected) in [
        (
            vec!["run", "--dry-run", "--", "cargo"],
            "source_decision_required",
        ),
        (
            vec![
                "run",
                "--dry-run",
                "--repo",
                REPO,
                "--repo",
                "Different/Fixture",
                "--",
                "cargo",
            ],
            "duplicate_option",
        ),
        (
            vec![
                "run",
                "--dry-run",
                "--repo",
                "github.example/Example/Fixture",
                "--",
                "cargo",
            ],
            "unsupported_host",
        ),
        (
            vec!["run", "--dry-run", "--repo", "Example/%2f..", "--", "cargo"],
            "source_decision_required",
        ),
        (
            vec![
                "run",
                "--dry-run",
                "--repo",
                REPO,
                "--sha",
                "main",
                "--",
                "cargo",
            ],
            "full_commit_required",
        ),
        (vec![MARKER], "invalid_option"),
        (vec!["doctor", "--json"], "output_format_conflict"),
    ] {
        let mut invocation = vec!["--jsonl", "--offline"];
        invocation.extend(args);
        let value = record(&invoke(&invocation), 2);
        assert_eq!(value["error"]["code"], expected);
        assert_eq!(value["sequence"], 1);
        assert_eq!(value["outcome"], "refused");
    }
}

#[test]
fn agent_refusal_never_waits_for_or_echoes_a_prompt() {
    use std::time::{Duration, Instant};

    let mut child = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
        .env_clear()
        .args([
            "agent",
            "--provider",
            "codex",
            "--repo",
            REPO,
            "--offline",
            "--prompt-stdin",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let open_stdin = child.stdin.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("agent refusal waited for an open input stream");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(open_stdin);
    let output = child.wait_with_output().unwrap();
    let value = record(&output, 2);
    assert_eq!(value["outcome"], "refused");
    assert_eq!(value["plan"]["task"]["provider"], "codex");
    assert_eq!(
        value["plan"]["task"]["decision"]["status"],
        "visibility_unverified"
    );
    assert_eq!(value["error"]["code"], "agent_unavailable");
    assert!(
        value["next_action"]
            .as_str()
            .unwrap()
            .contains("GitHub runner")
    );
}

#[cfg(unix)]
#[test]
fn agent_stdio_requires_an_explicit_public_disposable_command_and_id() {
    let request_id = "0123456789abcdef0123456789abcdef";
    let valid = [
        "agent",
        "--provider",
        "codex",
        "--stdio",
        "--repo",
        REPO,
        "--sha",
        SHA,
        "--public",
        "--disposable",
        "--request-id",
        request_id,
        "--",
        MARKER,
    ];
    let idle = invoke(&valid);
    assert!(idle.status.success());
    assert!(idle.stdout.is_empty());

    for (removed, added, expected) in [
        (vec!["--public"], vec![], "agent_tool_opt_in_required"),
        (vec!["--disposable"], vec![], "agent_tool_opt_in_required"),
        (
            vec!["--request-id", request_id],
            vec![],
            "invalid_request_id",
        ),
        (vec!["--", MARKER], vec![], "command_required"),
        (
            vec!["--provider", "codex"],
            vec!["--provider=claude-code"],
            "agent_tool_provider",
        ),
        (vec![], vec!["--prompt-stdin"], "invalid_option"),
        (vec![], vec!["--offline"], "invalid_option"),
        (vec![], vec![], "output_format_conflict"),
    ] {
        let args: Vec<_> = ["--json"]
            .into_iter()
            .chain(added)
            .chain(valid.into_iter().filter(|arg| !removed.contains(arg)))
            .collect();
        assert_eq!(record(&invoke(&args), 2)["error"]["code"], expected);
    }
}

#[test]
fn claude_smoke_prepares_only_the_inactive_workflow() {
    let output = invoke(&["claude-smoke", "--dry-run", "--json"]);
    let value = record(&output, 2);
    assert_eq!(value["phase"], "preview");
    assert_eq!(value["outcome"], "refused");
    assert_eq!(value["error"]["code"], "claude_smoke_blocked");

    let output = invoke(&["claude-smoke", "--render-workflow"]);
    assert!(output.status.success());
    let workflow = String::from_utf8(output.stdout).unwrap();
    assert!(workflow.contains("${{ false &&"));
    assert!(workflow.contains("  workflow_dispatch:\n\npermissions:"));
    assert!(workflow.contains("    environment: claude-smoke"));
    assert!(workflow.contains("    runs-on: ubuntu-latest"));
    assert!(workflow.contains("          ref: bf3641a04f9edfdff59315c044093613ee960af8"));
    assert!(
        workflow.contains("anthropics/claude-code-action@bbf0250c9672175517039bce8e01e0ec1dfc7b23")
    );
    assert_eq!(workflow.matches("secrets.").count(), 1);
    assert!(workflow.contains("claude_code_oauth_token: ${{ secrets.CLAUDE_CODE_OAUTH_TOKEN }}"));
    assert!(workflow.contains("show_full_output: 'false'"));
    assert!(workflow.contains("display_report: 'false'"));
    assert!(!workflow.contains("upload-artifact"));
    assert!(!workflow.contains("anthropic_api_key:"));
    assert!(!workflow.contains('\r'));

    for args in [
        vec!["--dry-run", "--prompt-stdin"],
        vec!["--dry-run", "--repo", MARKER],
        vec!["--dry-run", "--token", MARKER],
        vec!["--dry-run", "--", MARKER],
        vec!["--render-workflow", "--json"],
        vec!["--dispatch"],
        vec![],
    ] {
        let args = [&["claude-smoke"][..], &args].concat();
        let output = invoke(&args);
        assert_eq!(output.status.code(), Some(2));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("workflow_dispatch"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn claude_smoke_report_discards_canaries_and_fails_closed() {
    use std::fs;

    let rendered = invoke(&["claude-smoke", "--render-workflow"]);
    let workflow = std::str::from_utf8(&rendered.stdout).unwrap();
    let (debug, rest) = workflow
        .split_once("      - name: Check out the selected smoke source\n")
        .unwrap();
    let debug_check = debug.split_once("        run: |\n").unwrap().1;
    for vars in [
        None,
        Some(("RUNNER_DEBUG", "1")),
        Some(("ACTIONS_STEP_DEBUG", "true")),
        Some(("ACTIONS_RUNNER_DEBUG", "true")),
    ] {
        let check = Command::new("bash")
            .args(["-ec", debug_check])
            .env_clear()
            .envs(vars)
            .output()
            .unwrap();
        assert_eq!(check.status.success(), vars.is_none());
        assert!(check.stdout.is_empty());
        assert!(check.stderr.is_empty());
    }

    let reporter = rest.split_once("        run: |\n").unwrap().1;
    let sandbox = tempfile::tempdir().unwrap();
    let runner_temp = sandbox.path().join("runner-temp");
    let prompt = runner_temp.join("claude-prompts/claude-prompt.txt");
    let transcript = runner_temp.join("claude-execution-output.json");
    fs::create_dir_all(prompt.parent().unwrap()).unwrap();

    for (status, discard_fails, expected) in [
        ("succeeded", false, "succeeded\n"),
        ("failed", false, "failed\n"),
        ("", false, "failed\n"),
        (MARKER, false, "failed\n"),
        ("succeeded", true, "failed\n"),
    ] {
        fs::write(&prompt, MARKER).unwrap();
        if discard_fails {
            fs::create_dir(&transcript).unwrap();
        } else {
            fs::write(&transcript, format!("stdout {MARKER}\nstderr {MARKER}")).unwrap();
        }
        let output = Command::new("bash")
            .args(["-ec", reporter])
            .env_clear()
            .env("SMOKE_STATUS", status)
            .env("RUNNER_TEMP", &runner_temp)
            .env("CLAUDE_CODE_OAUTH_TOKEN", MARKER)
            .env("GITHUB_OUTPUT", sandbox.path().join("output"))
            .env("GITHUB_STEP_SUMMARY", sandbox.path().join("summary"))
            .output()
            .unwrap();
        assert_eq!(output.stdout, expected.as_bytes());
        assert!(output.stderr.is_empty());
        assert_eq!(output.status.success(), expected == "succeeded\n");
        assert!(!prompt.exists());
        assert_eq!(transcript.exists(), discard_fails);
        assert_eq!(sandbox.path().read_dir().unwrap().count(), 1);
    }
}

#[test]
fn doctor_and_unavailable_operations_have_distinct_outcomes() {
    let value = record(&invoke(&["doctor", "--offline", "--json"]), 0);
    assert_eq!(value["outcome"], "diagnosed");
    let batch = record(&invoke(&["batch", "--json"]), 2);
    assert_eq!(
        batch["error"]["code"],
        if cfg!(unix) {
            "batch_opt_in_required"
        } else {
            "unavailable"
        }
    );
    for command in ["checkpoint", "recover", "run"] {
        let value = record(&invoke(&[command, "--json"]), 2);
        assert_eq!(value["error"]["code"], "unavailable");
    }
    let output = invoke(&["doctor", "--json"]);
    let value = record(&output, 2);
    assert_eq!(value["error"]["code"], "invalid_credential");
    assert!(
        !String::from_utf8(output.stdout)
            .unwrap()
            .contains("deliberately invalid")
    );
}

#[test]
fn cancel_requires_a_request_id_and_accepts_only_run_scope_acknowledgement() {
    let id = "req_00000000000000000000000000000001";
    for (args, reason) in [
        (&["cancel"][..], "invalid_request_id"),
        (&["cancel", "bad-id"], "invalid_request_id"),
        (
            &["cancel", id, "--repo", "example/elsewhere"],
            "invalid_option",
        ),
        (&["cancel", id, "--offline"], "invalid_option"),
        (&["cancel", id, "--refresh"], "invalid_option"),
        (&["cancel", id, "--force"], "invalid_option"),
        (&["cancel", id, "--ack-run-scope=true"], "invalid_option"),
        (
            &["cancel", id, "--ack-run-scope", "--ack-run-scope"],
            "duplicate_option",
        ),
        (&["status", id, "--ack-run-scope"], "invalid_option"),
        (&["wait", id, "--ack-run-scope"], "invalid_option"),
    ] {
        let output = invoke(&args.iter().copied().chain(["--json"]).collect::<Vec<_>>());
        assert_eq!(record(&output, 2)["error"]["code"], reason);
    }

    let result = record(&invoke(&["cancel", id, "--json"]), 2);
    assert_eq!(result["phase"], "cancel");
    #[cfg(unix)]
    assert_eq!(result["error"]["code"], "submission_missing");
    #[cfg(not(unix))]
    assert_eq!(result["error"]["code"], "journal_unsupported");
}

#[test]
fn logs_requires_one_request_id_and_accepts_only_output_options() {
    let id = "req_0123456789abcdef0123456789abcdef";
    for (args, error) in [
        (&["logs"][..], "invalid_request_id"),
        (&["logs", "bad-id"], "invalid_request_id"),
        (&["logs", id, id], "duplicate_option"),
        (&["logs", id, "--follow"], "invalid_option"),
        (&["logs", id, "--offline"], "invalid_option"),
        (&["logs", id, "--refresh"], "invalid_option"),
        (&["logs", id, "--timeout=15"], "invalid_option"),
        (&["logs", id, "--repo", "example/checks"], "invalid_option"),
        (&["logs", id, "--", "echo"], "invalid_option"),
        (&["logs", id, "--jsonl"], "output_format_conflict"),
    ] {
        let value = record(&invoke(&[&["--json"], args].concat()), 2);
        assert_eq!(value["error"]["code"], error);
    }
}

#[test]
fn fetch_requires_one_destination_for_one_saved_request() {
    let id = "req_0123456789abcdef0123456789abcdef";
    for (args, code) in [
        (&["fetch"][..], "invalid_request_id"),
        (
            &["fetch", "bad-id", "--output", "out"],
            "invalid_request_id",
        ),
        (&["fetch", id], "option_value_required"),
        (&["fetch", id, "--output"], "option_value_required"),
        (&["fetch", id, "--output="], "option_value_required"),
        (
            &["fetch", id, "--output=out", "--output=other"],
            "duplicate_option",
        ),
        (
            &["fetch", id, "--output=out", "--offline"],
            "invalid_option",
        ),
        (
            &["fetch", id, "--output=out", "--refresh"],
            "invalid_option",
        ),
        (&["fetch", id, "--output=out", "--"], "invalid_option"),
        (&["status", id, "--output=out"], "invalid_option"),
    ] {
        let args: Vec<_> = ["--json"].into_iter().chain(args.iter().copied()).collect();
        let value = record(&invoke(&args), 2);
        assert_eq!(value["error"]["code"], code, "{args:?}");
    }
}

#[test]
fn logs_without_a_journal_returns_one_result_without_creating_state() {
    let args = ["logs", "req_0123456789abcdef0123456789abcdef", "--jsonl"];
    #[cfg(unix)]
    let (code, error) = (3, "submission_missing");
    #[cfg(not(unix))]
    let (code, error) = (2, "journal_unsupported");
    let value = record(&invoke(&args), code);
    assert_eq!(value["event"], "result");
    assert_eq!(value["phase"], "logs");
    assert_eq!(value["error"]["code"], error);
    assert!(value.get("logs").is_none());
}

#[test]
fn wait_requires_a_request_id_and_rejects_conflicting_options() {
    let id = "req_0123456789abcdef0123456789abcdef";
    for (args, error) in [
        (&["wait"][..], "invalid_request_id"),
        (&["wait", "bad-id"], "invalid_request_id"),
        (&["wait", id, "--timeout"], "option_value_required"),
        (&["wait", id, "--timeout=0"], "invalid_wait_timeout"),
        (&["wait", id, "--timeout=3601"], "invalid_wait_timeout"),
        (&["wait", id, "--timeout=+1"], "invalid_wait_timeout"),
        (
            &["wait", id, "--timeout=1", "--timeout=2"],
            "duplicate_option",
        ),
        (&["wait", id, "--offline"], "invalid_option"),
        (&["wait", id, "--refresh"], "invalid_option"),
        (&["wait", id, "--detach"], "invalid_option"),
        (&["wait", id, "--jsonl"], "output_format_conflict"),
        (&["wait", id, "--"], "invalid_option"),
        (&["status", id, "--timeout=1"], "invalid_option"),
    ] {
        let output = invoke(&[&["--json"], args].concat());
        assert_eq!(record(&output, 2)["error"]["code"], error);
    }
    let output = invoke(&["wait", id, "--timeout=3600", "--jsonl"]);
    let value = if cfg!(unix) {
        let value = record(&output, 3);
        assert_eq!(value["error"]["code"], "submission_missing");
        value
    } else {
        let value = record(&output, 2);
        assert_eq!(value["error"]["code"], "journal_unsupported");
        value
    };
    assert_eq!(value["phase"], "wait");
    assert_eq!(value["event"], "result");
    assert_eq!(value["sequence"], 1);
}

#[test]
fn init_offline_is_read_only_and_supports_both_structured_formats() {
    let plain = record(&invoke(&["init", "--repo", REPO, "--offline", "--json"]), 0);
    let preview = record(
        &invoke(&["init", "--repo", REPO, "--dry-run", "--offline", "--jsonl"]),
        0,
    );
    assert_eq!(plain["phase"], "init");
    assert_eq!(plain["setup"]["repository"], REPO);
    assert_eq!(plain["setup"]["state"]["reason"], "offline");
    assert_eq!(plain["setup"]["submission"], "not_requested");
    assert_eq!(plain["setup"], preview["setup"]);
    assert_eq!(preview["sequence"], 1);
    assert_eq!(preview["event"], "result");

    let terminal = invoke(&["init", "--repo", REPO, "--offline"]);
    assert!(terminal.status.success());
    let terminal = String::from_utf8(terminal.stdout).unwrap();
    assert!(terminal.contains("GitHub Actions setup for Example/Fixture"));
    assert!(terminal.contains("Run init online to check GitHub metadata."));
}

#[test]
fn init_rejects_an_ambiguous_request_before_reading_credentials() {
    for flags in [
        vec!["--dry-run", "--open-pr"],
        vec!["--offline", "--open-pr"],
        vec!["--offline", "--setup-status"],
        vec!["--dry-run", "--setup-status"],
        vec!["--open-pr", "--setup-status"],
        vec!["--approve", "v1-ignored-without-open-pr"],
        vec!["--sha", SHA],
        vec!["--snapshot", "build"],
        vec!["--public"],
        vec!["--", "program"],
    ] {
        let mut args = vec!["init", "--repo", REPO, "--json"];
        args.extend(flags);
        assert_eq!(record(&invoke(&args), 2)["error"]["code"], "invalid_option");
    }
    let missing_repo = record(&invoke(&["init", "--open-pr", "--json"]), 2);
    assert_eq!(missing_repo["error"]["code"], "source_decision_required");
    let invalid_approval = record(
        &invoke(&[
            "init",
            "--repo",
            REPO,
            "--open-pr",
            "--approve",
            "fixture",
            "--json",
        ]),
        2,
    );
    assert_eq!(invalid_approval["error"]["code"], "invalid_setup_approval");
}

#[test]
fn status_rejects_invalid_ids_and_repository_overrides() {
    for args in [
        vec!["status", "--json"],
        vec!["status", "req_abcdef", "--json"],
        vec!["status", "req_../../fixture-marker", "--json"],
    ] {
        let value = record(&invoke(&args), 2);
        assert_eq!(value["error"]["code"], "invalid_request_id");
    }

    let id = "0123456789abcdef0123456789abcdef";
    for (flag, value) in [("--repo", REPO), ("--snapshot", "build")] {
        let value = record(&invoke(&["status", id, flag, value, "--json"]), 2);
        assert_eq!(value["error"]["code"], "invalid_option");
    }
}

#[test]
fn saved_snapshot_previews_can_coexist_with_setup_and_status() {
    let user = tempfile::tempdir().unwrap();
    let cwd = user.path().join("empty");
    let data = user.path().join("data");
    let recipe = user.path().join("recipe.toml");
    std::fs::create_dir(&cwd).unwrap();
    std::fs::write(
        &recipe,
        "version = 1\nruntime = 'native'\nplatform = 'windows/arm64'\n",
    )
    .unwrap();
    let run = |args: &[&str], code| {
        let output = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
            .env_clear()
            .env("GH_OFFLOAD_DATA_DIR", &data)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(output.stderr.is_empty());
        record(&output, code)
    };

    let saved = run(
        &[
            "snapshot",
            "create",
            "build",
            "--from",
            recipe.to_str().unwrap(),
            "--repo",
            REPO,
        ],
        0,
    );
    let setup = run(&["init", "--repo", REPO, "--offline"], 0);
    assert_eq!(setup["setup"]["state"]["reason"], "offline");
    assert!(setup.get("snapshot").is_none());
    assert!(setup["snapshot_digest"].is_null());

    let preview = run(
        &[
            "run",
            "--dry-run",
            "--snapshot",
            "build",
            "--repo",
            REPO,
            "--sha",
            SHA,
            "--",
            "fixture-command",
        ],
        0,
    );
    assert_eq!(preview["snapshot_digest"], saved["snapshot_digest"]);
    assert_eq!(preview["snapshot"]["platform"], "windows/arm64");
    assert_eq!(preview["plan"]["mode"], "offline");
    assert!(preview["plan"]["runner"].is_null());
    assert!(preview.get("setup").is_none());

    let id = preview["request_id"].as_str().unwrap();
    let (exit, reason) = if cfg!(unix) {
        (3, "submission_missing")
    } else {
        (2, "journal_unsupported")
    };
    let status = run(&["status", id, "--offline"], exit);
    assert_eq!(status["error"]["code"], reason);
    assert!(status["snapshot_digest"].is_null());
    assert!(!data.join("journal-v1").exists());
    assert!(cwd.read_dir().unwrap().next().is_none());
}

#[cfg(not(unix))]
#[test]
fn status_reports_unsupported_journal_platform() {
    let value = record(
        &invoke(&[
            "status",
            "0123456789abcdef0123456789abcdef",
            "--offline",
            "--json",
        ]),
        2,
    );
    assert_eq!(value["error"]["code"], "journal_unsupported");
}

#[cfg(unix)]
#[test]
fn non_utf8_command_args_are_treated_as_opaque_bytes() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let output = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
        .env_clear()
        .args([
            "run",
            "--dry-run",
            "--offline",
            "--repo",
            REPO,
            "--sha",
            SHA,
            "--json",
            "--",
            "cargo",
        ])
        .arg(OsStr::from_bytes(b"synthetic-\xff"))
        .output()
        .unwrap();
    let value = record(&output, 0);
    assert_eq!(value["plan"]["task"]["command"]["argument_count"], 1);
}

#[test]
#[cfg(unix)]
fn detached_binary_keeps_progress_on_stderr_and_offline_refusal_on_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let id = "fedcba9876543210fedcba9876543210";
    let output = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
        .env_clear()
        .env("GH_OFFLOAD_DATA_DIR", dir.path())
        .env("GH_OFFLOAD_GITHUB_TOKEN", "deliberately invalid fixture")
        .args([
            "run",
            "--public",
            "--disposable",
            "--detach",
            "--offline",
            "--repo",
            REPO,
            "--sha",
            SHA,
            "--request-id",
            id,
            "--json",
            "--",
            "printf",
            MARKER,
            "",
        ])
        .output()
        .unwrap();
    let result = record(&output, 2);
    assert_eq!(result["error"]["reason"], "offline");
    assert_eq!(result["request_id"], format!("req_{id}"));
    assert_eq!(
        output.stderr,
        format!("Submission request req_{id}\n").as_bytes()
    );
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn codex_requires_public_approval_and_one_prompt_source() {
    let base = ["agent", "--provider", "codex", "--repo", REPO, "--jsonl"];
    for (flags, code) in [
        (&["--prompt-stdin"][..], "agent_public_required"),
        (&["--", MARKER], "agent_public_required"),
        (&["--public"], "agent_prompt_required"),
        (&["--public", "--", "  "], "agent_prompt_required"),
        (
            &["--public", "--prompt-stdin", "--", MARKER],
            "agent_prompt_required",
        ),
        (
            &["--public", "--ref", "main", "--sha", SHA, "--", MARKER],
            "invalid_option",
        ),
        (
            &["--public", "--timeout", "4", "--", MARKER],
            "invalid_agent_timeout",
        ),
        (
            &["--public", "--timeout=301", "--", MARKER],
            "invalid_agent_timeout",
        ),
        (&["--public", "--ref=", "--", MARKER], "invalid_option"),
        (&["--public", "--ref", "", "--", MARKER], "invalid_option"),
        (&["--public", "--model=", "--", MARKER], "invalid_option"),
        (&["--public", "--model", "", "--", MARKER], "invalid_option"),
        (
            &["--public", "--ref=bad ref", "--", MARKER],
            "invalid_option",
        ),
        (
            &["--public", "--effort=extreme", "--", MARKER],
            "invalid_agent_effort",
        ),
        (
            &["--public", "--github-app-installation", "--", MARKER],
            "invalid_option",
        ),
        (
            &["--public", "--model=bad/model", "--", MARKER],
            "invalid_option",
        ),
        (
            &["--public", "--via=bad", "--", MARKER],
            "source_decision_required",
        ),
        (
            &[
                "--public",
                "--offline",
                "--detach",
                "--sha",
                SHA,
                "--prompt-stdin",
            ],
            "agent_offline",
        ),
        (
            &[
                "--public",
                "--offline",
                "--timeout=300",
                "--via",
                REPO,
                "--ref=fix/test@x",
                "--model=x:1",
                "--",
                MARKER,
                "--json",
            ],
            "agent_offline",
        ),
    ] {
        let value = record(&invoke(&[&base[..], flags].concat()), 2);
        assert_eq!(value["error"]["code"], code, "{flags:?}");
        assert_eq!(value["sequence"], 1);
    }
}

#[test]
fn fast_requires_an_explicit_astra_model_on_a_new_codex_job() {
    let base = [
        "agent",
        "--provider",
        "codex",
        "--public",
        "--repo",
        REPO,
        "--offline",
        "--json",
    ];
    for (flags, code) in [
        (&["--fast"][..], "invalid_agent_fast_model"),
        (&["--fast", "--model=custom:1"], "invalid_agent_fast_model"),
        (&["--fast", "--fast"], "duplicate_option"),
        (&["--fast=true"], "invalid_option"),
        (&["--fast=false"], "invalid_option"),
        (&["--fast", "--model", "gpt-6.3-astra"], "agent_offline"),
    ] {
        let args = [&base[..], flags, &["--", MARKER]].concat();
        assert_eq!(
            record(&invoke(&args), 2)["error"]["code"],
            code,
            "{flags:?}"
        );
    }
    for args in [
        &["doctor", "--offline"][..],
        &["agent", "--provider", "codex", "--stdio"],
        &["agent", "--provider", "claude-code"],
        &["wait", "1234567890abcdef1234567890abcdef"],
    ] {
        let args = [args, &["--fast", "--json"]].concat();
        assert_eq!(record(&invoke(&args), 2)["error"]["code"], "invalid_option");
    }
}

#[test]
fn effort_is_per_codex_dispatch_and_rejected_for_other_operations() {
    for effort in [
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "ultra",
        "persistent",
    ] {
        let value = record(
            &invoke(&[
                "agent",
                "--provider",
                "codex",
                "--public",
                "--repo",
                REPO,
                "--offline",
                "--json",
                "--effort",
                effort,
                "--",
                MARKER,
            ]),
            2,
        );
        assert_eq!(value["error"]["code"], "agent_offline", "{effort}");
    }
    for args in [
        &["doctor", "--offline", "--effort=high", "--json"][..],
        &[
            "agent",
            "--provider",
            "codex",
            "--stdio",
            "--effort=high",
            "--json",
        ],
        &[
            "agent",
            "--provider",
            "claude-code",
            "--effort=low",
            "--json",
        ],
    ] {
        assert_eq!(record(&invoke(args), 2)["error"]["code"], "invalid_option");
    }
}

#[test]
fn other_agents_keep_their_visibility_refusals() {
    for (provider, name) in [
        ("claude-code", "claude_code"),
        ("antigravity", "antigravity"),
    ] {
        let value = record(
            &invoke(&[
                "agent",
                "--provider",
                provider,
                "--repo",
                REPO,
                "--public",
                "--offline",
                "--prompt-stdin",
                "--json",
            ]),
            2,
        );
        assert_eq!(value["error"]["code"], "agent_unavailable");
        assert_eq!(value["plan"]["task"]["provider"], name);
        assert_eq!(
            value["plan"]["task"]["decision"]["status"],
            "visibility_unverified"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn explicit_agent_repo_overrides_the_environment() {
    for (flags, code) in [
        (&[][..], "source_decision_required"),
        (&["--via", REPO], "agent_preflight"),
        (&["--via", "another/project"], "agent_repository_mismatch"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
            .env_clear()
            .env("GH_OFFLOAD_AGENT_REPO", "invalid")
            .args([
                "agent",
                "--provider",
                "codex",
                "--public",
                "--repo",
                REPO,
                "--json",
            ])
            .args(flags)
            .args(["--", MARKER])
            .output()
            .unwrap();
        assert_eq!(record(&output, 2)["error"]["code"], code);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn cross_project_agent_environment_is_refused_before_github_access() {
    let output = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
        .env_clear()
        .env("GH_OFFLOAD_AGENT_REPO", "another/project")
        .args([
            "agent",
            "--provider",
            "codex",
            "--repo",
            REPO,
            "--json",
            "--public",
            "--prompt-stdin",
        ])
        .output()
        .unwrap();
    let value = record(&output, 2);
    assert_eq!(value["error"]["code"], "agent_repository_mismatch");
}

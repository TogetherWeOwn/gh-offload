#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const WORKFLOW: &str = include_str!("../.github/workflows/codex-agent.yml");

fn step(name: &str) -> String {
    WORKFLOW
        .split_once(&format!("      - name: {name}\n"))
        .unwrap()
        .1
        .split("      - name: ")
        .next()
        .unwrap()
        .split_once("        run: |\n")
        .unwrap()
        .1
        .lines()
        .map(|line| line.strip_prefix("          ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn dispatch_checks_budget_project_and_attempt_before_setup() {
    let temp = tempfile::tempdir().unwrap();
    let script = format!(
        "curl() {{ echo '{{\"private\":false}}'; }}\n{}",
        step("Check the inputs")
    );
    for (name, value, accepted) in [
        ("TIMEOUT_MINUTES", "5", true),
        ("TIMEOUT_MINUTES", "300", true),
        ("TIMEOUT_MINUTES", "060", false),
        ("TIMEOUT_MINUTES", "4", false),
        ("TIMEOUT_MINUTES", "301", false),
        ("TIMEOUT_MINUTES", "bad", false),
        ("SWITCHER_HOST", "", false),
        ("SWITCHER_HOST", "host with spaces", false),
        ("GITHUB_RUN_ATTEMPT", "2", false),
        ("TARGET_REPO", "owner/another", false),
    ] {
        let env = temp.path().join("env");
        fs::write(&env, "").unwrap();
        let output = Command::new("bash")
            .env_clear()
            .env("GITHUB_ENV", &env)
            .env("JOB_ID", "test_job")
            .env("GITHUB_RUN_ATTEMPT", "1")
            .env("GITHUB_REPOSITORY", "owner/project")
            .env("TARGET_REPO", "owner/project")
            .env("TARGET_REF", "")
            .env("MODEL", "")
            .env("EFFORT", "")
            .env("GH_READ_TOKEN", "")
            .env("SWITCHER_HOST", "test.invalid")
            .env("TIMEOUT_MINUTES", "60")
            .env(name, value)
            .args(["-ec", &script])
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            accepted,
            "{name} {value} {output:?}"
        );
        assert_eq!(
            fs::read_to_string(env)
                .unwrap()
                .starts_with("CODEX_DEADLINE="),
            accepted
        );
    }
}

#[test]
fn pairing_file_is_removed_on_success_and_startup_failure() {
    use base64::Engine;
    for mode in ["ready", "failed", "empty"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let sudo = root.join("sudo");
        fs::write(
            &sudo,
            r#"#!/bin/bash
set -eu
case "$1" in
    useradd) ;;
    install)
        if [[ $2 == -d ]]; then
            mkdir -p "${!#}"
        elif [[ ${@: -2:1} == /dev/stdin ]]; then
            cat > "${!#}"
        fi ;;
    systemd-run)
        jq -e '.addresses == ["test.invalid"]' "$HOME/.switcher/remote/client.json" > /dev/null
        touch "$HOME/started"
        [[ $MODE == ready ]] ;;
    -Hu) echo '{"accounts":[{"provider":"codex"}]}' ;;
    jq|test|rm) exec "$@" ;;
    *) exit 99 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&sudo, fs::Permissions::from_mode(0o700)).unwrap();
        let setup =
            step("Use the server's Switcher").replace("home=/run/offload-switcher", "home=$HOME");
        let fixture = if mode == "empty" {
            "{}"
        } else {
            r#"{"token":"fixture"}"#
        };
        let result = Command::new("bash")
            .env_clear()
            .env("HOME", root)
            .env("TOOLS", root)
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .env("SWITCHER_HOST", "test.invalid")
            .env("MODE", mode)
            .env(
                "SWITCHER_CLIENT_JSON",
                base64::engine::general_purpose::STANDARD.encode(fixture),
            )
            .args(["-eo", "pipefail", "-c", &setup])
            .output()
            .unwrap();
        assert_eq!(result.status.success(), mode == "ready", "{result:?}");
        assert_eq!(root.join("started").exists(), mode != "empty");
        assert!(!root.join(".switcher/remote/client.json").exists());
    }
}

#[test]
fn actions_errexit_preserves_the_child_exit_and_partial_work() {
    let prompts = ["--help", "-", "review", "resume", "first\nsecond\n"];
    for (index, code) in [17, 0, 1, 126, 127, 143, 17, -1, -2, -3, 124, -4, -5]
        .into_iter()
        .enumerate()
    {
        let prompt = prompts[index % prompts.len()];
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let checkout = root.join("work");
        fs::create_dir(&checkout).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&checkout)
                .env_clear()
                .env("HOME", root)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        };
        git(&["init", "--template="]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ]);
        let sha = git(&["rev-parse", "HEAD"]);
        let bin = root.join("codex/bin");
        fs::create_dir_all(&bin).unwrap();
        let stub = bin.join("codex");
        fs::write(
            &stub,
            r#"#!/bin/bash
set -eu
[[ ${@: -2:1} == -- && ${!#} == - && -z ${PROMPT+x} ]]
cat > "$RUNNER_TEMP/prompt"
echo called >> "$RUNNER_TEMP/calls"
echo work > partial
echo diagnostic-marker >&2
echo transcript-marker
if [[ $STUB_EXIT == 143 ]]; then kill -TERM "$$"; fi
if [[ $STUB_EXIT == 124 ]]; then sleep 120; fi
exit "$STUB_EXIT"
"#,
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        match code {
            -1 => fs::remove_file(stub).unwrap(),
            -2 => fs::set_permissions(stub, fs::Permissions::from_mode(0o600)).unwrap(),
            -3 => fs::create_dir_all(root.join("result/stderr.txt")).unwrap(),
            -5 => fs::write(checkout.join(".git/index.lock"), "").unwrap(),
            _ => {}
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let budget = match code {
            -4 => 0,
            124 => 3,
            _ => 60,
        };
        let result = Command::new("bash")
            .env_clear()
            .env("HOME", root)
            .env("RUNNER_TEMP", root)
            .env("GITHUB_WORKSPACE", root)
            .env("GITHUB_OUTPUT", root.join("outputs"))
            .env("GITHUB_RUN_ID", "42")
            .env("TOOLS", root)
            .env("JOB_ID", "test_job")
            .env("TARGET_REPO", "owner/project")
            .env("PROMPT", prompt)
            .env("CODEX_DEADLINE", (now + budget).to_string())
            .env("MODEL", "test")
            .env("EFFORT", "high")
            .env("STUB_EXIT", if code == -5 { 17 } else { code }.to_string())
            .args([
                "--noprofile",
                "--norc",
                "-eo",
                "pipefail",
                "-c",
                &step("Run Codex"),
            ])
            .output()
            .unwrap();
        if code == -5 {
            assert!(!result.status.success());
            assert_eq!(
                fs::read_to_string(root.join("outputs")).unwrap(),
                "exit=17\n"
            );
            let receipt: serde_json::Value =
                serde_json::from_slice(&fs::read(root.join("result/result.json")).unwrap())
                    .unwrap();
            assert_eq!(receipt["codex_exit"], 17);
            assert!(receipt["changed_files"].is_null());
            assert!(!root.join("result/changes.patch").exists());
            continue;
        }
        if code == -4 {
            assert!(result.status.success());
            assert!(!root.join("calls").exists());
            assert_eq!(
                fs::read_to_string(root.join("outputs")).unwrap(),
                "exit=124\n"
            );
            continue;
        }
        if code < 0 {
            assert!(!result.status.success());
            for file in ["calls", "outputs", "result/result.json"] {
                assert!(!root.join(file).exists());
            }
            continue;
        }
        assert!(
            result.status.success(),
            "runner stopped before recording {code}"
        );
        for stream in [&result.stdout, &result.stderr] {
            assert!(!String::from_utf8_lossy(stream).contains("-marker"));
        }
        let read = |file: &str| fs::read_to_string(root.join(file)).unwrap();
        assert_eq!(read("prompt"), prompt);
        assert_eq!(read("calls"), "called\n");
        assert_eq!(read("outputs"), format!("exit={code}\n"));
        let receipt: serde_json::Value = serde_json::from_str(&read("result/result.json")).unwrap();
        assert_eq!(receipt["base_sha"], sha.trim());
        assert_eq!(receipt["codex_exit"], code);
        assert_eq!(receipt["changed_files"], 1);
        assert!(read("result/changes.patch").contains("+work"));
        let stderr = read("result/stderr.txt");
        assert!(stderr.starts_with("diagnostic-marker\n"));
        assert_eq!(stderr.contains("exceeded its task budget"), code == 124);
        assert!(WORKFLOW.contains("if: steps.codex.outputs.exit != '0'"));
        if code != 0 {
            let report = Command::new("bash")
                .env_clear()
                .env("CODE", code.to_string())
                .args(["-ec", &step("Report Codex's exit")])
                .output()
                .unwrap();
            assert!(!report.status.success());
            assert!(String::from_utf8_lossy(&report.stdout).contains(&format!("code {code}.")));
        }
    }
}

#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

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
fn fast_is_validated_before_checkout_or_network_setup() {
    let check = step("Check the inputs");
    for (model, fast, allowed) in [
        ("", "false", true),
        ("custom", "false", true),
        ("gpt-6.3-astra", "true", true),
        ("", "true", false),
        ("custom", "true", false),
        ("gpt-6.3-astra", "", false),
        ("gpt-6.3-astra", "priority", false),
        ("gpt-6.3-astra", "TRUE", false),
    ] {
        let result = Command::new("bash")
            .env_clear()
            .env("JOB_ID", "test_job")
            .env("TARGET_REPO", "owner/project")
            .env("GITHUB_REPOSITORY", "owner/project")
            .env("TARGET_REF", "")
            .env("GH_READ_TOKEN", "synthetic")
            .env("MODEL", model)
            .env("EFFORT", "")
            .env("FAST", fast)
            .env("TIMEOUT_MINUTES", "60")
            .args([
                "-ec",
                &format!("curl() {{ echo '{{\"private\":false}}'; }}\n{check}"),
            ])
            .output()
            .unwrap();
        assert_eq!(
            result.status.success(),
            allowed,
            "{model} {fast} {result:?}"
        );
        if !allowed {
            assert!(result.stdout.starts_with(b"::error::"));
        }
    }
}

#[test]
fn actions_errexit_preserves_the_child_exit_and_partial_work() {
    for code in [17, 0, 1, 126, 127, 143, 17, -1, -2, -3] {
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
echo called >> "$RUNNER_TEMP/calls"
printf '%s\n' "$@" > "$RUNNER_TEMP/args"
echo work > partial
echo diagnostic-marker >&2
echo transcript-marker
if [[ $STUB_EXIT == 143 ]]; then kill -TERM "$$"; fi
exit "$STUB_EXIT"
"#,
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        match code {
            -1 => fs::remove_file(stub).unwrap(),
            -2 => fs::set_permissions(stub, fs::Permissions::from_mode(0o600)).unwrap(),
            -3 => fs::create_dir_all(root.join("result/stderr.txt")).unwrap(),
            _ => {}
        }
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
            .env("PROMPT", "--fast")
            .env("MODEL", "gpt-6.3-astra")
            .env("EFFORT", "high")
            .env("FAST", if code == 0 { "true" } else { "false" })
            .env("STUB_EXIT", code.to_string())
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
        let args = read("args");
        let model = args.split_once("--model\n").unwrap().1;
        let tier = if code == 0 {
            "-c\nservice_tier=\"fast\"\n"
        } else {
            ""
        };
        assert_eq!(
            model,
            format!("gpt-6.3-astra\n-c\nmodel_reasoning_effort=\"high\"\n{tier}--\n--fast\n")
        );
        assert_eq!(read("calls"), "called\n");
        assert_eq!(read("outputs"), format!("exit={code}\n"));
        let receipt: serde_json::Value = serde_json::from_str(&read("result/result.json")).unwrap();
        assert_eq!(receipt["base_sha"], sha.trim());
        assert_eq!(receipt["codex_exit"], code);
        assert_eq!(receipt["changed_files"], 1);
        assert!(read("result/changes.patch").contains("+work"));
        assert_eq!(read("result/stderr.txt"), "diagnostic-marker\n");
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

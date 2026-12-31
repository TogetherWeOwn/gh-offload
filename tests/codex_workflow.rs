#![cfg(target_os = "linux")]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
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
fn actions_errexit_preserves_the_child_exit_and_partial_work() {
    exercise_workflow(false);
}

#[test]
#[ignore = "requires a trusted Ubuntu checkout, passwordless sudo, bubblewrap, haproxy and socat"]
fn isolated_codex_workflow() {
    exercise_workflow(true);
}

fn exercise_workflow(isolate: bool) {
    let prompts = [
        "--help",
        "-",
        "resume",
        "review",
        "--model=other",
        "first\nsecond\n",
    ];
    for (index, code) in [17, 0, 1, 126, 127, 143, 17, -1, -2, -3, -4]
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
        let script = r#"#!/bin/bash
set -eu
echo called >> "$HOME/calls"
cat > "$HOME/prompt"
printf '%s\n' "$@" > "$HOME/args"
if [[ $STUB_EXIT == -4 ]]; then ln -s "$HOME/prompt" "$HOME/result/reply.md"; exit 0; fi
if [[ $ISOLATE == true ]]; then
    [[ $PWD == /work && $HOME == /home/agent && $UID != 0 ]]
    [[ ! -e "$HOME/.switcher" && ! -v GITHUB_OUTPUT && ! -v RUNNER_TEMP && ! -v PROMPT ]]
    [[ ! -w .git && -w /tmp ]]
    grep -q '^NoNewPrivs:[[:space:]]*1$' /proc/self/status
    [[ $(id -G) == "$(id -g)" && $(id -g) != 0 ]]
    for mask in CapInh CapPrm CapEff CapBnd CapAmb; do
        grep -q "^$mask:[[:space:]]*0\+$" /proc/self/status
    done
    [[ $(wc -l < /proc/net/route) == 1 ]]
    git status --short
    if [[ $STUB_EXIT == 0 ]]; then
        url=http://127.0.0.1:8787/codex/v1/responses
        [[ $(curl -sS --max-time 3 -o /dev/null -w '%{http_code}' "$url") == 403 ]]
        [[ $(curl -sS --max-time 3 -o /dev/null -w '%{http_code}' -X POST "$url/other") == 403 ]]
        curl -fsS --max-time 5 -X POST "$url" > "$HOME/result/reply.md"
    fi
fi
echo work > partial
echo diagnostic-marker >&2
echo transcript-marker
if [[ $STUB_EXIT == 143 ]]; then kill -TERM "$$"; fi
exit "$STUB_EXIT"
"#;
        fs::write(
            &stub,
            script.replace(
                "set -eu",
                &format!("set -eu\nSTUB_EXIT={code}\nISOLATE={isolate}"),
            ),
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        match code {
            -1 => fs::remove_file(stub).unwrap(),
            -2 => fs::set_permissions(stub, fs::Permissions::from_mode(0o600)).unwrap(),
            -3 => fs::create_dir_all(root.join("result/stderr.txt")).unwrap(),
            _ => {}
        }
        let mut run = Command::new("bash");
        run.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", root)
            .env("RUNNER_TEMP", root)
            .env("GITHUB_WORKSPACE", root)
            .env("GITHUB_OUTPUT", root.join("outputs"))
            .env("GITHUB_RUN_ID", "42")
            .env("TOOLS", root)
            .env("JOB_ID", "test_job")
            .env("TARGET_REPO", "owner/project")
            .env("PROMPT", prompt)
            .env("MODEL", "test")
            .env("EFFORT", "high")
            .args(["--noprofile", "--norc", "-eo", "pipefail", "-c"]);
        let mut setup = String::new();
        let mut task = step("Run Codex");
        if isolate {
            fs::create_dir(root.join(".switcher")).unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            // Only the synthetic fixture can report the launcher's raw diagnostics.
            setup = step("Prepare Codex isolation")
                .replace(
                    "server switcher 127.0.0.1:8787",
                    &format!("server switcher {address}"),
                )
                .replace(r#"2>"$gate/launcher.err""#, "");
            assert!(setup.contains(&format!("server switcher {address}")));
            if code == 0 {
                std::thread::spawn(move || {
                    let (mut client, _) = listener.accept().unwrap();
                    let mut reader = BufReader::new(&client);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert_eq!(line, "POST /codex/v1/responses HTTP/1.1\r\n");
                    while !line.ends_with("\r\n\r\n") {
                        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    client
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nfixture")
                        .unwrap();
                });
            }
        } else {
            task = task.replace("/opt/codex/bin/codex", bin.join("codex").to_str().unwrap());
            let wrapper = root.join("isolate");
            fs::write(
                &wrapper,
                r#"#!/bin/bash
export HOME="$RUNNER_TEMP/agent"
exec "$@"
"#,
            )
            .unwrap();
            fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let result = run.arg(format!("{setup}\n{task}")).output().unwrap();
        if code < 0 {
            assert!(!result.status.success(), "expected failure for {code}");
            assert_eq!(root.join("agent/calls").exists(), code == -4);
            for file in ["outputs", "result/result.json", "result/reply.md"] {
                assert!(!root.join(file).exists());
            }
            continue;
        }
        assert!(
            result.status.success(),
            "runner stopped before recording {code}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        for stream in [&result.stdout, &result.stderr] {
            assert!(!String::from_utf8_lossy(stream).contains("-marker"));
        }
        let read = |file: &str| fs::read_to_string(root.join(file)).unwrap();
        assert_eq!(read("agent/calls"), "called\n");
        assert_eq!(read("agent/prompt"), prompt);
        let args = read("agent/args");
        assert!(args.contains("--model=test\n--effort\nhigh\n"));
        assert!(args.ends_with("--\n-\n"));
        if isolate && code == 0 {
            assert_eq!(read("result/reply.md"), "fixture");
        }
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

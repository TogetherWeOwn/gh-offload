use gh_offload::actions::{PublicRequest, WorkflowError, WorkflowPolicy};

const REPO: &str = "example/public-check";
const MARKER: &str = "0123456789abcdef0123456789abcdef";
const WORKFLOW_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn policy(source: Option<&str>) -> WorkflowPolicy {
    WorkflowPolicy::new(
        REPO,
        123.try_into().unwrap(),
        456.try_into().unwrap(),
        "main",
        source,
    )
    .unwrap()
}

fn request<'a>(source_sha: &'a str, now: u64, argv: &'a [String]) -> PublicRequest<'a> {
    PublicRequest {
        id: MARKER.parse().unwrap(),
        workflow_sha: WORKFLOW_SHA,
        source_sha,
        issued_at: now,
        expires_at: now + 300,
        argv,
    }
}

#[test]
fn rejects_unsafe_policy_and_requests() {
    for branch in [
        "",
        "HEAD",
        "-main",
        "refs//main",
        "main.lock",
        "main'\n",
        "${{ inputs.marker }}",
    ] {
        assert!(matches!(
            WorkflowPolicy::new(
                REPO,
                123.try_into().unwrap(),
                456.try_into().unwrap(),
                branch,
                None
            ),
            Err(WorkflowError::DefaultBranch)
        ));
    }
    assert!(matches!(
        WorkflowPolicy::new(
            "other.example/example/public-check",
            123.try_into().unwrap(),
            456.try_into().unwrap(),
            "main",
            None
        ),
        Err(WorkflowError::Repository)
    ));
    let policy = policy(None);
    let argv = ["printf".into()];
    assert_eq!(
        policy
            .encode_request(request(WORKFLOW_SHA, 100, &argv), 400)
            .err(),
        Some(WorkflowError::Deadline)
    );
    let distant = PublicRequest {
        expires_at: 1001,
        ..request(WORKFLOW_SHA, 100, &argv)
    };
    assert_eq!(
        policy.encode_request(distant, 100).err(),
        Some(WorkflowError::Deadline)
    );
    assert_eq!(
        policy
            .encode_request(
                request("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", 100, &argv),
                100
            )
            .err(),
        Some(WorkflowError::SourceRevision)
    );

    for argv in [
        vec![],
        vec!["".into()],
        vec!["-test".into()],
        vec!["a\0b".into()],
        vec!["é".repeat(2049)],
        vec!["a".into(); 65],
    ] {
        assert_eq!(
            policy
                .encode_request(request(WORKFLOW_SHA, 100, &argv), 100)
                .err(),
            Some(WorkflowError::Argv)
        );
    }
    let argv = ["printf".into(), "a".repeat(4096), "b".repeat(4096)];
    assert_eq!(
        policy
            .encode_request(request(WORKFLOW_SHA, 100, &argv), 100)
            .err(),
        Some(WorkflowError::RequestSize)
    );
}

#[test]
fn rendered_workflow_contains_the_reviewed_policy_with_canonical_line_endings() {
    let workflow = policy(Some(WORKFLOW_SHA)).render();
    assert!(!workflow.contains('\r'));
    let policy = workflow
        .lines()
        .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .expect("embedded workflow policy");
    assert_eq!(
        policy,
        serde_json::json!({
            "repository": REPO,
            "repository_id": 123,
            "actor_id": 456,
            "default_branch": "main",
            "workflow_ref": "example/public-check/.github/workflows/gh-offload.yml@refs/heads/main",
            "source_sha": WORKFLOW_SHA,
        })
    );
}

#[cfg(target_os = "linux")]
mod runner {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::{Command, Output};
    use std::time::{SystemTime, UNIX_EPOCH};

    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;
    use gh_offload::actions::{Dispatch, WORKFLOW_PATH};
    use gh_offload::result::{ExpectedReceipt, RESULT_FILE_NAME, TaskOutcome};

    const SOURCE_URL: &str = "https://github.com/example/public-check.git";
    const CHECK: &str = r#"
import json, os, pathlib, sys
assert pathlib.Path("revision.txt").read_text() == "approved source"
assert set(os.environ) == {"CI", "HOME", "LANG", "PATH"}
print(json.dumps(sys.argv[2:], ensure_ascii=False))
print("::set-output name=receipt_path::result.json")
pathlib.Path("result.json").write_text("synthetic task-owned result")
sys.exit(int(sys.argv[1]))
"#;

    struct Runner {
        root: TempDir,
        source: String,
        other_source: String,
        workflow: String,
    }

    struct Run {
        output: Output,
        receipt: Option<Vec<u8>>,
    }

    impl Runner {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let repo = root.path().join("repo");
            fs::create_dir(&repo).unwrap();
            git(&repo, &["init", "-q", "--template="]);
            fs::write(repo.join("revision.txt"), "approved source").unwrap();
            git(&repo, &["add", "revision.txt"]);
            git(&repo, &["commit", "-qm", "approved fixture"]);
            let source = git(&repo, &["rev-parse", "HEAD"]);
            fs::write(repo.join("revision.txt"), "other source").unwrap();
            git(&repo, &["commit", "-qam", "other fixture"]);
            let other_source = git(&repo, &["rev-parse", "HEAD"]);
            let workflow = policy(Some(&source)).render();
            Self {
                root,
                source,
                other_source,
                workflow,
            }
        }

        fn dispatch(&self, argv: &[String]) -> Value {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let policy = policy(Some(&self.source));
            let dispatch = policy
                .encode_request(request(&self.source, now, argv), now)
                .unwrap();
            dispatch_event(&dispatch)
        }

        fn run(&self, event: &Value, env: &[(&str, &str)], workflow: &str, fetch_sha: &str) -> Run {
            let run = tempfile::tempdir_in(self.root.path()).unwrap();
            let (policy, rest) = workflow
                .split_once("          GH_OFFLOAD_POLICY: >-\n")
                .unwrap()
                .1
                .split_once('\n')
                .unwrap();
            let script = rest
                .strip_prefix("        run: |\n")
                .unwrap()
                .lines()
                .take_while(|line| !line.starts_with("      - name:"))
                .map(|line| line.strip_prefix("          ").unwrap_or(line))
                .collect::<Vec<_>>()
                .join("\n");
            let event_path = run.path().join("event.json");
            fs::write(&event_path, serde_json::to_vec(event).unwrap()).unwrap();

            let real_git = Command::new("sh")
                .args(["-c", "command -v git"])
                .output()
                .unwrap();
            assert!(real_git.status.success());
            let shim = format!(
                "#!/usr/bin/env python3\nimport os, sys\nargs = sys.argv[1:]\nif 'fetch' in args:\n    assert args[-3:] == ['--', {}, {}]\n    args[-2:] = [{}, {}]\nos.execv({}, ['git', *args])\n",
                json!(SOURCE_URL),
                json!(self.source),
                json!(self.root.path().join("repo")),
                json!(fetch_sha),
                json!(String::from_utf8(real_git.stdout).unwrap().trim()),
            );
            let git_path = run.path().join("git");
            fs::write(&git_path, shim).unwrap();
            fs::set_permissions(&git_path, fs::Permissions::from_mode(0o700)).unwrap();

            let workspace = run.path().join("workspace");
            let runner_temp = run.path().join("runner-temp");
            let step_output = run.path().join("step-output");
            fs::create_dir(&workspace).unwrap();
            fs::create_dir(&runner_temp).unwrap();
            fs::write(&step_output, "").unwrap();

            let inherited_path = std::env::var("PATH").unwrap();
            let output = Command::new("bash")
                .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", &script])
                .env_clear()
                .env("PATH", format!("{}:{inherited_path}", run.path().display()))
                .env("HOME", run.path())
                .env("LANG", "C.UTF-8")
                .env("GITHUB_TOKEN", "synthetic-token-sentinel")
                .env("ACTIONS_RUNTIME_TOKEN", "synthetic-artifact-token")
                .env("GITHUB_SERVER_URL", "https://github.com")
                .env("GITHUB_WORKSPACE", &workspace)
                .env("GITHUB_OUTPUT", &step_output)
                .env("GITHUB_ENV", run.path().join("step-env"))
                .env("RUNNER_TEMP", &runner_temp)
                .env("RUNNER_ENVIRONMENT", "github-hosted")
                .env("GITHUB_EVENT_NAME", "workflow_dispatch")
                .env("GITHUB_EVENT_PATH", event_path)
                .env("GITHUB_JOB", "public-check")
                .env("GITHUB_RUN_ID", "789")
                .env("GITHUB_RUN_ATTEMPT", "1")
                .env("GITHUB_REPOSITORY_ID", "123")
                .env("GITHUB_REPOSITORY", REPO)
                .env("GITHUB_ACTOR_ID", "456")
                .env("GITHUB_REF", "refs/heads/main")
                .env(
                    "GITHUB_WORKFLOW_REF",
                    format!("{REPO}/{WORKFLOW_PATH}@refs/heads/main"),
                )
                .env("GITHUB_WORKFLOW_SHA", WORKFLOW_SHA)
                .env("GITHUB_SHA", WORKFLOW_SHA)
                .env("GH_OFFLOAD_POLICY", policy.trim())
                .envs(env.iter().copied())
                .output()
                .unwrap();

            let step_output = fs::read_to_string(step_output).unwrap();
            let receipt = if step_output.is_empty() {
                assert_eq!(fs::read_dir(runner_temp).unwrap().count(), 0);
                None
            } else {
                let path = Path::new(
                    step_output
                        .strip_prefix("receipt_path=")
                        .unwrap()
                        .strip_suffix('\n')
                        .unwrap(),
                );
                assert_eq!(path.file_name().unwrap(), RESULT_FILE_NAME);
                let directory = path.parent().unwrap();
                assert_eq!(directory.parent(), Some(runner_temp.as_path()));
                assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
                assert!(!path.symlink_metadata().unwrap().file_type().is_symlink());
                Some(fs::read(path).unwrap())
            };
            Run { output, receipt }
        }

        fn expected_receipt(&self) -> ExpectedReceipt<'_> {
            ExpectedReceipt {
                request_id: MARKER.parse().unwrap(),
                repository_id: 123.try_into().unwrap(),
                actor_id: 456.try_into().unwrap(),
                run_id: 789.try_into().unwrap(),
                attempt: 1.try_into().unwrap(),
                workflow_sha: WORKFLOW_SHA,
                source_sha: &self.source,
            }
        }
    }

    fn git(repo: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn dispatch_event(dispatch: &Dispatch<'_>) -> Value {
        let body = serde_json::to_value(dispatch).unwrap();
        assert_eq!(body["ref"], "main");
        json!({
            "repository": {"id": 123, "private": false, "visibility": "public", "default_branch": "main"},
            "inputs": body["inputs"],
        })
    }

    fn edit_request(mut event: Value, edit: impl FnOnce(&mut Value)) -> Value {
        let mut request: Value =
            serde_json::from_str(event["inputs"]["request"].as_str().unwrap()).unwrap();
        edit(&mut request);
        event["inputs"]["request"] = json!(request.to_string());
        event
    }

    #[test]
    fn rendered_helper_runs_literal_argv_and_preserves_task_exit() {
        let runner = Runner::new();
        let args = [
            "a space",
            "double\" and single'",
            "雪 🐈",
            "",
            "--option",
            "$HOME; echo injected",
            "$(exit 93)",
            "a\nb",
        ];
        for exit in [0, 17, 78] {
            let argv = [
                "python3".into(),
                "-c".into(),
                CHECK.into(),
                exit.to_string(),
            ]
            .into_iter()
            .chain(args.map(String::from))
            .collect::<Vec<_>>();
            let event = runner.dispatch(&argv);
            let Run { output, receipt } = runner.run(&event, &[], &runner.workflow, &runner.source);
            assert_eq!(output.status.code(), Some(exit), "{output:?}");
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert!(stdout.contains("Task started\n"), "{stdout}");
            assert!(
                stdout.contains(&format!("Task exited: {exit}\n")),
                "{stdout}"
            );
            let echoed: Vec<String> =
                serde_json::from_str(stdout.lines().find(|line| line.starts_with('[')).unwrap())
                    .unwrap();
            assert_eq!(echoed, args);

            let mut lines = stdout.lines();
            let token = lines
                .next()
                .unwrap()
                .strip_prefix("::stop-commands::")
                .unwrap();
            assert_ne!(token, "");
            let mut lines =
                lines.skip_while(|line| *line != "::set-output name=receipt_path::result.json");
            assert!(lines.next().is_some(), "{stdout}");
            assert!(lines.any(|line| line == format!("::{token}::")), "{stdout}");

            let receipt = receipt.unwrap();
            assert_eq!(
                runner.expected_receipt().validate(&receipt),
                Ok(TaskOutcome::Exited {
                    exit_code: exit.try_into().unwrap(),
                }),
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&receipt).unwrap(),
                json!({
                    "schema_version": 1,
                    "request_id": format!("req_{MARKER}"),
                    "repository_id": "123",
                    "actor_id": "456",
                    "run_id": "789",
                    "attempt": 1,
                    "job": "public-check",
                    "workflow_sha": WORKFLOW_SHA,
                    "source_sha": runner.source,
                    "outcome": {"state": "exited", "exit_code": exit},
                })
            );
        }
    }

    #[test]
    fn rendered_helper_distinguishes_start_failure_and_signal_from_exit() {
        let runner = Runner::new();
        for (argv, step_code, outcome) in [
            (
                vec!["./missing-executable".into()],
                78,
                TaskOutcome::StartFailed {},
            ),
            (
                vec![
                    "python3".into(),
                    "-c".into(),
                    "import os, signal; os.kill(os.getpid(), signal.SIGTERM)".into(),
                ],
                143,
                TaskOutcome::Signaled {},
            ),
        ] {
            let event = runner.dispatch(&argv);
            let run = runner.run(&event, &[], &runner.workflow, &runner.source);
            assert_eq!(
                run.output.status.code(),
                Some(step_code),
                "{:?}",
                run.output
            );
            assert_eq!(
                runner.expected_receipt().validate(&run.receipt.unwrap()),
                Ok(outcome)
            );
        }
    }

    #[test]
    fn rendered_helper_never_publishes_a_path_when_receipt_write_fails() {
        let runner = Runner::new();
        let absent = runner.root.path().join("absent");
        for (child_exit, step_exit) in [("0", 1), ("17", 17)] {
            let event = runner.dispatch(&[
                "python3".into(),
                "-c".into(),
                format!("raise SystemExit({child_exit})"),
            ]);
            let run = runner.run(
                &event,
                &[("RUNNER_TEMP", absent.to_str().unwrap())],
                &runner.workflow,
                &runner.source,
            );
            assert_eq!(
                run.output.status.code(),
                Some(step_exit),
                "{:?}",
                run.output
            );
            let stdout = String::from_utf8(run.output.stdout).unwrap();
            assert!(
                stdout.contains(&format!("Task exited: {child_exit}\n")),
                "{stdout}"
            );
            assert!(
                stdout.contains("Result receipt could not be written\n"),
                "{stdout}"
            );
            assert!(run.receipt.is_none());
        }
    }

    fn assert_skipped(Run { output, receipt }: Run, reason: &str) {
        assert_eq!(output.status.code(), Some(78), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout, format!("Task skipped: {reason}\n"));
        assert!(receipt.is_none());
    }

    #[test]
    fn rendered_helper_refuses_invalid_contexts_and_requests() {
        let runner = Runner::new();
        let event = runner.dispatch(&[
            "python3".into(),
            "-c".into(),
            "print('unexpected task launch')".into(),
        ]);
        let run = |event: &Value, env: &[(&str, &str)]| {
            runner.run(event, env, &runner.workflow, &runner.source)
        };
        for (env, value, reason) in [
            ("GITHUB_RUN_ATTEMPT", "2", "reruns are refused"),
            ("GITHUB_RUN_ID", "0789", "invalid run ID"),
            ("GITHUB_JOB", "other-job", "unexpected job key"),
            ("GITHUB_REPOSITORY_ID", "124", "unexpected repository"),
            ("GITHUB_ACTOR_ID", "789", "actor is not approved"),
            ("GITHUB_REF", "refs/tags/main", "unexpected workflow ref"),
            (
                "GITHUB_WORKFLOW_REF",
                "example/public-check/.github/workflows/other.yml@refs/heads/main",
                "unexpected workflow ref",
            ),
            (
                "GITHUB_WORKFLOW_SHA",
                &runner.other_source,
                "unexpected workflow revision",
            ),
            (
                "GITHUB_SHA",
                &runner.other_source,
                "unexpected workflow revision",
            ),
            (
                "RUNNER_ENVIRONMENT",
                "self-hosted",
                "unexpected run context",
            ),
        ] {
            assert_skipped(run(&event, &[(env, value)]), reason);
        }

        assert_skipped(
            runner.run(
                &event,
                &[],
                &include_str!("../templates/actions/gh-offload.yml").replace("\r\n", "\n"),
                &runner.source,
            ),
            "missing project policy",
        );
        let mut private = event.clone();
        private["repository"]["private"] = json!(true);
        assert_skipped(run(&private, &[]), "repository must be public");
        let mut renamed = event.clone();
        renamed["repository"]["default_branch"] = json!("next");
        assert_skipped(run(&renamed, &[]), "unexpected workflow ref");
        let mut marker = event.clone();
        marker["inputs"]["marker"] = json!("different marker");
        assert_skipped(run(&marker, &[]), "invalid request marker");

        for (field, value, reason) in [
            (
                "source_sha",
                json!(runner.other_source),
                "source revision is not approved",
            ),
            (
                "workflow_sha",
                json!(runner.other_source),
                "unexpected workflow revision",
            ),
            (
                "publication",
                json!("protected"),
                "expected a version 1 public request",
            ),
            ("repository_id", json!("124"), "unexpected request identity"),
            ("actor_id", json!("789"), "unexpected request identity"),
            ("expires_at", json!(1), "invalid or expired deadline"),
            ("issued_at", json!(u64::MAX), "invalid or expired deadline"),
            ("argv", json!([]), "invalid argv"),
            ("argv", json!(["echo", "NUL\0value"]), "invalid argv"),
            ("argv", json!(["echo", "😺".repeat(1025)]), "invalid argv"),
            ("extra", json!(false), "unexpected request fields"),
        ] {
            let edited = edit_request(event.clone(), |request| request[field] = value);
            assert_skipped(run(&edited, &[]), reason);
        }

        let mut oversized = event.clone();
        oversized["inputs"]["request"] = json!(" ".repeat(8193));
        assert_skipped(run(&oversized, &[]), "invalid request size");
        let mut duplicate = event.clone();
        duplicate["inputs"]["request"] = json!(format!(
            "{{\"argv\": [],{}",
            &event["inputs"]["request"].as_str().unwrap()[1..]
        ));
        assert_skipped(run(&duplicate, &[]), "duplicate JSON field");
        assert_skipped(
            runner.run(&event, &[], &runner.workflow, &runner.other_source),
            "checkout or deadline failed",
        );
    }
}

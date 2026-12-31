use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

pub(crate) struct Source<'a> {
    pub(crate) parent: &'a Path,
    pub(crate) source_repo: &'a Path,
    pub(crate) approved_sha: &'a str,
    pub(crate) fetched_sha: &'a str,
    pub(crate) workflow_sha: &'a str,
    pub(crate) run_id: &'a str,
}

pub(crate) struct Run {
    pub(crate) output: Output,
    pub(crate) receipt: Option<Vec<u8>>,
    pub(crate) archive: Option<Vec<u8>>,
    pub(crate) collection_failed: bool,
}

impl Source<'_> {
    pub(crate) fn run(&self, event: &Value, env: &[(&str, &str)], workflow: &str) -> Run {
        let run = tempfile::tempdir_in(self.parent).unwrap();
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
        let policy_values: Value = serde_json::from_str(policy.trim()).unwrap();
        let repository = policy_values["repository"]
            .as_str()
            .unwrap_or("example/public-check");
        let repository_id = policy_values["repository_id"].as_u64().unwrap_or(123);
        let actor_id = policy_values["actor_id"].as_u64().unwrap_or(456);
        let event_path = run.path().join("event.json");
        fs::write(&event_path, serde_json::to_vec(event).unwrap()).unwrap();

        let real_git = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        assert!(real_git.status.success());
        let shim = format!(
            "#!/usr/bin/env python3\nimport os, sys\nargs = sys.argv[1:]\nif 'fetch' in args:\n    assert args[-3:] == ['--', {}, {}]\n    args[-2:] = [{}, {}]\nos.execv({}, ['git', *args])\n",
            json!(format!("https://github.com/{repository}.git")),
            json!(self.approved_sha),
            json!(self.source_repo),
            json!(self.fetched_sha),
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
            .env("GITHUB_RUN_ID", self.run_id)
            .env("GITHUB_RUN_ATTEMPT", "1")
            .env("GITHUB_REPOSITORY_ID", repository_id.to_string())
            .env("GITHUB_REPOSITORY", repository)
            .env("GITHUB_ACTOR_ID", actor_id.to_string())
            .env("GITHUB_REF", "refs/heads/main")
            .env(
                "GITHUB_WORKFLOW_REF",
                format!("{repository}/.github/workflows/gh-offload.yml@refs/heads/main"),
            )
            .env("GITHUB_WORKFLOW_SHA", self.workflow_sha)
            .env("GITHUB_SHA", self.workflow_sha)
            .env("GH_OFFLOAD_POLICY", policy.trim())
            .envs(env.iter().copied())
            .output()
            .unwrap();

        let mut receipt = None;
        let mut archive = None;
        let mut collection_failed = false;
        for line in fs::read_to_string(step_output).unwrap().lines() {
            let (key, value) = line.split_once('=').unwrap();
            assert_eq!(value, "true");
            let read = |kind, name: &str| {
                let path = runner_temp
                    .join(format!("gh-offload-{kind}-{}-1", self.run_id))
                    .join(name);
                assert_eq!(path.file_name().unwrap(), name);
                let directory = path.parent().unwrap();
                assert_eq!(directory.parent(), Some(runner_temp.as_path()));
                assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
                assert_eq!(
                    directory.metadata().unwrap().permissions().mode() & 0o777,
                    0o700
                );
                assert!(path.symlink_metadata().unwrap().is_file());
                fs::read(path).unwrap()
            };
            match key {
                "receipt_ready" if receipt.is_none() => {
                    receipt = Some(read("result", "result.json"))
                }
                "outputs_ready" if archive.is_none() => {
                    let name = format!("gh-offload-outputs-v1-{}-1.zip", self.run_id);
                    archive = Some(read("outputs", name.as_str()));
                }
                "public_output_failed" if !collection_failed => {
                    assert_eq!(value, "true");
                    collection_failed = true;
                }
                _ => panic!("unexpected step output {key}"),
            }
        }
        assert!(!(archive.is_some() && collection_failed));
        assert_eq!(
            fs::read_dir(runner_temp).unwrap().count(),
            usize::from(receipt.is_some()) + usize::from(archive.is_some())
        );
        Run {
            output,
            receipt,
            archive,
            collection_failed,
        }
    }
}

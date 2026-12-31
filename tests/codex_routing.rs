#![cfg(any(target_os = "linux", target_os = "macos"))]

#[path = "support/pre_fast.rs"]
mod pre_fast;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn helper_sends_only_to_the_enrolled_target_and_keeps_legacy_wait() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let gh = dir.join("gh");
    fs::write(&gh, r#"#!/bin/bash
set -eu
case "$1 $2" in
  'api repos/team/project')
    printf '{"full_name":"Team/Project","id":9,"visibility":"%s","private":false,"default_branch":"trunk"}' "$VISIBILITY" ;;
  'api repos/team/project/actions/variables/GH_OFFLOAD_CODEX_REPO_ID')
    echo "$ENROLLED" ;;
  'api -H')
    test "$4" = repos/team/project/contents/.github/workflows/codex-agent.yml
    cat "$FILE" ;;
  'workflow run')
    echo "$*" >> "$HOME/posted" ;;
  'run list')
    echo "$*" >> "$HOME/listed"
    echo 421 ;;
  'run view') echo 'completed success' ;;
  'run download')
    mkdir -p "$HOME/result"
    echo '{"codex_exit":0,"changed_files":0}' > "$HOME/result/result.json" ;;
  *) exit 99 ;;
esac
"#).unwrap();
    fs::set_permissions(gh, fs::Permissions::from_mode(0o700)).unwrap();
    let helper = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/gh-offload-codex");
    let file =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/codex-agent.yml");
    let command = || {
        let mut cmd = Command::new("/bin/bash");
        cmd.arg(&helper)
            .env_clear()
            .env(
                "PATH",
                format!(
                    "{}:/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin",
                    dir.display()
                ),
            )
            .env("HOME", dir)
            .env("FILE", &file)
            .env("ENROLLED", "9")
            .env("VISIBILITY", "public")
            .current_dir(dir);
        cmd
    };
    let args = ["--repo", "team/project", "--detach", "synthetic"];
    for flags in [
        &["--fast"][..],
        &["--fast", "--model", "custom"],
        &["--fast", "--fast", "--model", "gpt-6.3-astra"],
        &["--fast=true", "--model", "gpt-6.3-astra"],
        &["wait", "codex-job", "--fast", "--model", "gpt-6.3-astra"],
    ] {
        let output = command().args(flags).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{flags:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("--fast"));
    }
    for (name, value) in [
        ("GH_OFFLOAD_REPO", "other/project"),
        ("ENROLLED", "10"),
        ("VISIBILITY", "private"),
        ("FILE", "/dev/null"),
    ] {
        assert!(
            !command()
                .env(name, value)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    assert!(
        !command()
            .args(["--detach", "synthetic"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!dir.join("posted").exists());
    let output = command().args(args).output().unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let posts = fs::read_to_string(dir.join("posted")).unwrap();
    assert!(posts.contains("--repo team/project --ref trunk"));
    assert!(posts.contains("repo=team/project"));
    assert!(!posts.contains("fast="));
    let fast = ["--model", "gpt-6.3-astra", "--effort", "high", "--fast"];
    let output = command().args(fast).args(args).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let posts = fs::read_to_string(dir.join("posted")).unwrap();
    let post = posts.lines().last().unwrap();
    assert!(post.ends_with("-f fast=true"));
    assert!(post.contains("-f model=gpt-6.3-astra -f effort=high "));
    let legacy = dir.join("legacy.yml");
    fs::write(
        &legacy,
        pre_fast::workflow(&fs::read_to_string(&file).unwrap()),
    )
    .unwrap();
    let denied = command()
        .env("FILE", &legacy)
        .args(fast)
        .args(args)
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("before using --fast"));
    assert_eq!(fs::read_to_string(dir.join("posted")).unwrap(), posts);
    assert!(
        command()
            .env("FILE", &legacy)
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    );
    for host in ["TogetherWeOwn/gh-offload", "team/project"] {
        let mut cmd = command();
        cmd.args(["wait", "codex-job", "--json", "--out", "result"]);
        if host == "team/project" {
            cmd.args(["--repo", host]);
        }
        assert!(cmd.output().unwrap().status.success());
        let listings = fs::read_to_string(dir.join("listed")).unwrap();
        assert!(
            listings
                .lines()
                .last()
                .unwrap()
                .contains(&format!("--repo {host} "))
        );
    }
    assert_eq!(
        fs::read_to_string(dir.join("posted"))
            .unwrap()
            .lines()
            .count(),
        3
    );
}

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;
use tempfile::{TempDir, tempdir};

const MARKER: &str = "synthetic-SECRET-never-display";

fn command(program: &str, dir: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(dir).env_clear().stdin(Stdio::null());
    for name in ["PATH", "SystemRoot"] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = command("git", dir)
        .env("GIT_ALLOW_PROTOCOL", "")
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
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(dir: &Path) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", MARKER]);
    git(dir, &["rev-parse", "HEAD"])
}

fn fixture() -> (TempDir, String) {
    let repo = tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    for name in ["edit", "remove", "rename me", "binary"] {
        fs::write(repo.path().join(name), format!("{MARKER}-{name}")).unwrap();
    }
    fs::write(repo.path().join(".gitignore"), "private-*\n").unwrap();
    let sha = commit(repo.path());
    (repo, sha)
}

fn invoke(dir: &Path, args: &[&str], code: i32) -> String {
    let output = command(env!("CARGO_BIN_EXE_gh-offload"), dir)
        .env("GIT_TRACE", dir.join("trace-must-not-be-written"))
        .env("GIT_INDEX_FILE", dir.join("wrong-index"))
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_0", MARKER)
        .args(["source", "inspect"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.stderr.is_empty());
    assert_eq!(output.status.code(), Some(code));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains(MARKER));
    assert!(!dir.join("trace-must-not-be-written").exists());
    assert!(!dir.join("wrong-index").exists());
    text
}

fn json(dir: &Path, sha: &str, code: i32) -> Value {
    let output = invoke(dir, &["--sha", sha, "--json"], code);
    assert_eq!(output.lines().count(), 1);
    let value: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert!(value["remote"].is_null());
    value
}

#[test]
fn distinguishes_history_from_remote_state_even_when_the_tree_is_clean() {
    let (repo, base) = fixture();
    let dir = repo.path();
    let clean = json(dir, &base.to_uppercase(), 0);
    assert_eq!(clean["source"]["decision_required"], false);
    assert_eq!(clean["source"]["sha"], base);
    assert_eq!(clean["source"]["head"], base);
    git(dir, &["mv", "rename me", "renamed"]);
    fs::remove_file(dir.join("remove")).unwrap();
    let head = commit(dir);
    // A cached tracking ref is no evidence about the current remote.
    git(dir, &["update-ref", "refs/remotes/origin/main", &head]);
    let record = json(dir, &base, 0);
    let source = &record["source"];
    assert_eq!(source["head"], head);
    assert_eq!(source["push_state"], "unknown");
    assert_eq!(source["remote_availability"], "unknown");
    assert_eq!(source["head_only_commits"], 1);
    assert_eq!(source["base_only_commits"], 0);
    assert_eq!(source["decision_required"], true);
    assert_eq!(source["choices"].as_array().unwrap().len(), 3);
    assert_eq!(source["committed"][0]["status"], "deleted");
    assert_eq!(source["committed"][1]["previous_path"], "rename me");
    assert_eq!(source["committed"][1]["path"], "renamed");
    assert!(source["staged"].as_array().unwrap().is_empty());
    let text = invoke(dir, &["--sha", &base], 0);
    for phrase in [
        "GitHub's copy",
        "reviewed files privately",
        "Stop.",
        "push state are unknown",
    ] {
        assert!(text.contains(phrase));
    }

    git(dir, &["checkout", "-q", "--detach", &base]);
    fs::write(dir.join("different"), MARKER).unwrap();
    commit(dir);
    let diverged = json(dir, &head, 0);
    assert_eq!(diverged["source"]["head_only_commits"], 1);
    assert_eq!(diverged["source"]["base_only_commits"], 1);
}

#[test]
fn reports_each_layer_from_a_subdirectory_without_writes_or_ignored_names() {
    let (repo, base) = fixture();
    let dir = repo.path();
    git(dir, &["mv", "rename me", "renamed"]);
    fs::write(dir.join("edit"), "staged").unwrap();
    git(dir, &["add", "edit"]);
    fs::write(dir.join("edit"), "unstaged").unwrap();
    fs::write(dir.join("binary"), b"\0synthetic-SECRET-never-display").unwrap();
    fs::remove_file(dir.join("remove")).unwrap();
    fs::write(dir.join(format!("private-{MARKER}")), MARKER).unwrap();
    fs::create_dir(dir.join("nested")).unwrap();
    fs::write(dir.join("nested/new test"), MARKER).unwrap();
    git(dir, &["config", "core.fsmonitor", "./should-never-run"]);
    git(dir, &["config", "status.showUntrackedFiles", "no"]);
    let index = dir.join(".git/index");
    let before = fs::read(&index).unwrap();
    let modified = index.metadata().unwrap().modified().unwrap();
    let record = json(&dir.join("nested"), &base, 0);
    let s = &record["source"];
    assert_eq!(s["staged"][0]["path"], "edit");
    assert_eq!(s["staged"][1]["status"], "renamed");
    assert_eq!(s["unstaged"][0]["path"], "binary");
    assert_eq!(s["unstaged"][1]["path"], "edit");
    assert_eq!(s["unstaged"][2]["status"], "deleted");
    assert_eq!(s["untracked"][0]["path"], "nested/new test");
    assert_eq!(s["untracked"].as_array().unwrap().len(), 1);
    assert_eq!(fs::read(&index).unwrap(), before);
    assert_eq!(index.metadata().unwrap().modified().unwrap(), modified);
    assert!(!dir.join(".git/index.lock").exists());
    assert_eq!(fs::read(dir.join("edit")).unwrap(), b"unstaged");
    assert!(!dir.join("remove").exists());
}

#[cfg(unix)]
#[test]
fn preserves_opaque_path_bytes_and_never_displays_link_targets() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    let (repo, base) = fixture();
    let dir = repo.path();
    // macOS rejects invalid UTF-8 before Git can see the file. Exercise
    // non-ASCII bytes and control characters there, and raw bytes elsewhere.
    // The byte-level parser test covers invalid UTF-8 on every platform.
    let (strange, escaped) = if cfg!(target_os = "macos") {
        (OsStr::new("雪\n\x1b[31m\t"), r"\xe9\x9b\xaa\n\x1b[31m\t")
    } else {
        (OsStr::from_bytes(b"\xff\n\x1b[31m\t"), r"\xff\n\x1b[31m\t")
    };
    fs::write(dir.join(strange), MARKER).unwrap();
    symlink(format!("../{MARKER}"), dir.join("staged-link")).unwrap();
    git(dir, &["add", "staged-link"]);
    symlink(format!("../{MARKER}"), dir.join("loose-link")).unwrap();
    let record = json(dir, &base, 0);
    let source = &record["source"];
    assert_eq!(source["staged"][0]["kind"], "symlink");
    assert_eq!(source["untracked"][0]["kind"], "symlink");
    assert_eq!(source["untracked"][1]["path"], escaped);
    let text = invoke(dir, &["--sha", &base], 0);
    assert!(text.is_ascii());
    assert!(!text.contains('\x1b'));
    assert!(text.contains(escaped));
}

#[test]
fn dirty_submodule_is_one_entry_with_no_nested_names() {
    let (repo, _) = fixture();
    let dir = repo.path();
    let sub = dir.join("sub");
    fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    fs::write(sub.join("file"), MARKER).unwrap();
    commit(&sub);
    let base = commit(dir);
    git(&sub, &["config", "status.showUntrackedFiles", "no"]);
    assert_eq!(json(dir, &base, 0)["source"]["decision_required"], false);
    fs::write(sub.join(MARKER), "untracked").unwrap();
    let only_untracked = json(dir, &base, 0);
    assert_eq!(only_untracked["source"]["decision_required"], true);
    assert_eq!(only_untracked["source"]["unstaged"][0]["kind"], "submodule");
    fs::write(sub.join("file"), "changed").unwrap();
    let record = json(dir, &base, 0);
    let changes = record["source"]["unstaged"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["path"], "sub");
    assert_eq!(changes[0]["kind"], "submodule");
}

#[cfg(unix)]
#[test]
fn inspection_does_not_run_helpers_or_forward_git_diagnostics() {
    use std::os::unix::fs::PermissionsExt;

    let (repo, base) = fixture();
    let dir = repo.path();
    fs::write(dir.join("edit"), "committed").unwrap();
    commit(dir);
    let helper = dir.join("helper");
    fs::write(&helper, "#!/bin/sh\ntouch helper-ran\n").unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    for key in ["core.fsmonitor", "diff.external", "credential.helper"] {
        git(dir, &["config", key, "./helper"]);
    }
    fs::write(dir.join("edit"), MARKER).unwrap();
    let report = json(dir, &base, 0);
    assert_eq!(report["source"]["unstaged"][0]["path"], "edit");
    assert!(!dir.join("helper-ran").exists());
    // A Git configuration error normally prints the offending value.
    git(dir, &["config", "core.filemode", MARKER]);
    invoke(dir, &["--sha", &base], 2);
}

#[test]
fn rejects_missing_or_inexact_sources_and_active_filters() {
    let outside = tempdir().unwrap();
    let absent = "0".repeat(40);
    assert_eq!(
        json(outside.path(), &absent, 2)["error"]["code"],
        "worktree_required"
    );
    git(outside.path(), &["init", "-q"]);
    assert_eq!(
        json(outside.path(), &absent, 2)["error"]["code"],
        "head_required"
    );
    let (repo, base) = fixture();
    let dir = repo.path();
    for invalid in ["HEAD", &base[..12], MARKER] {
        assert_eq!(
            json(dir, invalid, 2)["error"]["code"],
            "full_commit_required"
        );
    }
    invoke(dir, &["--sha", &base, "--public"], 2);
    invoke(dir, &["--sha", &base, "--sha", &base], 2);
    invoke(dir, &[], 2);
    let tree = git(dir, &["rev-parse", "HEAD^{tree}"]);
    git(dir, &["tag", "-a", "fixture", "-m", MARKER]);
    let tag = git(dir, &["rev-parse", "fixture"]);
    for noncommit in [absent, tree, tag] {
        assert_eq!(
            json(dir, &noncommit, 2)["error"]["code"],
            "local_commit_required"
        );
    }
    git(dir, &["config", "filter.example.clean", MARKER]);
    assert_eq!(json(dir, &base, 2)["error"]["code"], "external_filter");
}

#[test]
fn oversized_status_fails_without_a_partial_report() {
    let (repo, base) = fixture();
    for index in 0..4100 {
        fs::write(repo.path().join(format!("{MARKER}-{index}")), []).unwrap();
    }
    let record = json(repo.path(), &base, 2);
    assert_eq!(record["error"]["code"], "inspection_too_large");
    assert!(record["source"].is_null());
}

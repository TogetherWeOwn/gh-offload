use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output};

use super::*;
use crate::snapshot::recipe;

fn checkout() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::create_dir(path.join("sub")).unwrap();
    fs::write(path.join("sub/source"), b"fixture\0\xff").unwrap();
    fs::write(path.join("lock"), "v1").unwrap();
    dir
}

fn prepare(root: &Path, steps: &str) -> Vec<String> {
    let path = root.join("recipe.toml");
    fs::write(
        &path,
        format!(
            r#"
version = 1
runtime = "native"
platform = "linux/amd64"
files = ["sub/source"]
cache_inputs = ["lock"]
{steps}
"#
        ),
    )
    .unwrap();
    let recipe = recipe::resolve(&path).unwrap();
    let digest = Digest::of(&serde_json::to_vec(&recipe).unwrap());
    bootstrap(&recipe, &digest).unwrap().argv
}

fn run(root: &Path, argv: &[String], task: &[&str]) -> Output {
    Command::new(&argv[0])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", root)
        .env("LANG", "C.UTF-8")
        .current_dir(root)
        .args(&argv[1..])
        .args(task)
        .output()
        .unwrap()
}

#[test]
fn fresh_checkouts_repeat_literal_setup_checks_and_task() {
    let local = checkout();
    let version = Command::new("python3").arg("--version").output().unwrap();
    let version = std::str::from_utf8(&version.stdout)
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap();
    let argv = prepare(
        local.path(),
        &format!(
            r#"
[[tools]]
name = "python3"
version = "{version}"
[[setup]]
cwd = "sub"
argv = ["python3", "-c", "import sys; open('marker','x').write(sys.argv[1])", "雪 ; touch injected"]
timeout_seconds = 5
[[setup]]
argv = ["cp", "sub/marker", "report.txt"]
timeout_seconds = 5
[[checks]]
argv = ["cat", "report.txt"]
expect_prefix = "雪 ; touch"
"#
        ),
    );
    assert!(!local.path().join("sub/marker").exists());
    for exit in ["0", "17"] {
        let fresh = checkout();
        let root = fresh.path();
        // Isolated Python must not import modules from the checkout.
        fs::write(root.join("json.py"), "raise RuntimeError()").unwrap();
        let result = run(
            root,
            &argv,
            &[
                "python3",
                "-c",
                "import sys; print(sys.argv[2:]); sys.exit(int(sys.argv[1]))",
                exit,
                "",
                "$(touch injected)",
                "雪",
            ],
        );
        assert_eq!(
            result.status.code(),
            Some(exit.parse().unwrap()),
            "{result:?}"
        );
        assert_eq!(
            result.stdout,
            "['', '$(touch injected)', '雪']\n".as_bytes()
        );
        assert_eq!(
            fs::read_to_string(root.join("report.txt")).unwrap(),
            "雪 ; touch injected"
        );
        assert!(!root.join("injected").exists());
        assert!(!root.join("sub/injected").exists());
    }
}

fn fails(root: &Path, argv: &[String], stage: &str) {
    let result = run(root, argv, &["touch", "ran-task"]);
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert_eq!(
        result.stderr,
        format!("Snapshot failed during {stage}\n").as_bytes()
    );
    assert!(!root.join("ran-task").exists());
}

#[test]
fn recipe_and_checkout_mismatches_stop_before_setup() {
    let local = checkout();
    let argv = prepare(
        local.path(),
        "[[setup]]\nargv=['touch','ran-setup']\ntimeout_seconds=3",
    );
    let mut damaged = argv.clone();
    damaged[5].push(' ');
    fails(local.path(), &damaged, "recipe");
    for change in ["source", "cache", "missing", "link", "parent", "hardlink"] {
        let fresh = checkout();
        let root = fresh.path();
        let lock = root.join("lock");
        match change {
            "source" => fs::write(root.join("sub/source"), b"Fixture\0\xff").unwrap(),
            "cache" => fs::write(lock, "v2").unwrap(),
            "missing" => fs::remove_file(lock).unwrap(),
            "link" => {
                fs::remove_file(&lock).unwrap();
                symlink(local.path().join("lock"), lock).unwrap();
            }
            "parent" => {
                fs::rename(root.join("sub"), root.join("old")).unwrap();
                symlink(local.path().join("sub"), root.join("sub")).unwrap();
            }
            "hardlink" => fs::hard_link(lock, root.join("other")).unwrap(),
            _ => unreachable!(),
        }
        fails(root, &argv, "input verification");
        assert!(!root.join("ran-setup").exists());
    }
    assert!(!local.path().join("ran-setup").exists());
}

#[test]
fn failed_steps_versions_and_checks_prevent_the_task() {
    let fresh = checkout();
    let root = fresh.path();
    symlink("sub", root.join("linked")).unwrap();
    for (stage, recipe) in [
        ("setup", "[[setup]]\nargv=['false']\ntimeout_seconds=5"),
        (
            "setup",
            "[[setup]]\nargv=['true']\ncwd='linked'\ntimeout_seconds=5",
        ),
        (
            "setup",
            "[[setup]]\nargv=['true']\ncwd='missing'\ntimeout_seconds=5",
        ),
        ("tool version", "[[tools]]\nname='python3'\nversion='3'"),
        (
            "check",
            "[[checks]]\nargv=['echo','unexpected']\nexpect_prefix='expected'",
        ),
        (
            "check",
            "[[checks]]\nargv=['python3','-c','print(123); exit(7)']\nexpect_prefix='123'",
        ),
        (
            "check",
            "[[checks]]\nargv=['not-installed-snapshot-test']\nexpect_prefix='hello'",
        ),
    ] {
        fails(root, &prepare(root, recipe), stage);
    }
}

#[test]
fn setup_timeout_interrupts_the_step_before_it_can_finish() {
    let fresh = checkout();
    let root = fresh.path();
    let argv = prepare(
        root,
        r#"
[[setup]]
argv = ["python3", "-c", "import time; open('started','w').close(); time.sleep(2); open('late','w').close()"]
timeout_seconds = 1
"#,
    );
    fails(root, &argv, "setup");
    assert!(root.join("started").exists());
    assert!(!root.join("late").exists());
}

#[test]
fn task_signal_matches_a_direct_invocation() {
    use std::os::unix::process::ExitStatusExt;
    let local = checkout();
    let task = ["sh", "-c", "kill -PIPE $$; exit 0"];
    let direct = run(local.path(), &["sh".into()], &task[1..]);
    assert_eq!(direct.status.signal(), Some(libc::SIGPIPE));
    let wrapped = run(local.path(), &prepare(local.path(), ""), &task);
    assert_eq!(wrapped.status.signal(), direct.status.signal());
}

#[test]
fn setup_leaves_no_background_writer() {
    let dir = checkout();
    let argv = prepare(
        dir.path(),
        r#"
[[setup]]
argv = ["sh","-c","(sleep 0.3 && echo late > late-marker) & exit 0"]
timeout_seconds = 3
"#,
    );
    let status = run(dir.path(), &argv, &["sleep", "0.5"]);
    assert_eq!(status.status.code(), Some(0));
    assert!(!dir.path().join("late-marker").exists());
}

#[test]
fn cancellation_stops_active_setup_and_check_groups() {
    use std::time::{Duration, Instant};
    for (stage, options) in [
        ("setup", "timeout_seconds = 3"),
        ("checks", "expect_prefix = 'ok'"),
    ] {
        let dir = checkout();
        let root = dir.path();
        let argv = prepare(
            root,
            &format!(
                r#"
[[{stage}]]
argv = ["sh","-c","(sleep 0.4 && echo late > late-marker) & touch ready; wait; echo ok"]
{options}
"#
            ),
        );
        let mut child = Command::new(&argv[0])
            .current_dir(root)
            .args(&argv[1..])
            .args(["touch", "ran"])
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !root.join("ready").exists() {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(10));
        }
        let sent = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        assert_eq!(child.wait().unwrap().code(), Some(143));
        std::thread::sleep(Duration::from_millis(500));
        assert!(!root.join("ran").exists());
        assert!(!root.join("late-marker").exists());
    }
}

#[test]
fn container_runner_with_fake_docker() {
    let dir = checkout();
    let path = dir.path().join("recipe.toml");
    fs::write(
        &path,
        format!(
            "version=1\nruntime='container'\nplatform='linux/amd64'\nimage='example/tool@sha256:{}'",
            "1".repeat(64)
        ),
    )
    .unwrap();
    let recipe = recipe::resolve(&path).unwrap();
    let bytes = serde_json::to_vec(&recipe).unwrap();
    let argv = bootstrap(&recipe, &Digest::of(&bytes)).unwrap().argv;
    assert_eq!(&argv[..3], ["python3", "-I", "-c"]);
    let result = Command::new("python3")
        .args(["-I", "tests/parity/test_container.py", "--bootstrap"])
        .args(&argv[3..])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");

    // Bypass TOML resolution to exercise revalidation of a stored revision.
    let mut stored: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for image in [
        "example/tool:latest",
        "--privileged",
        "example/tool@sha256:abc",
    ] {
        stored["image"] = image.into();
        let invalid: Resolved = serde_json::from_value(stored.clone()).unwrap();
        let digest = Digest::of(&serde_json::to_vec(&invalid).unwrap());
        assert!(matches!(
            bootstrap(&invalid, &digest),
            Err(Error::InvalidRecipePin)
        ));
    }
}

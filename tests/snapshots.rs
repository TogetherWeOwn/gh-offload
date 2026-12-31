use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use sha2::{Digest, Sha256};

const REPO_A: &str = "Examples/RepoA";
const REPO_B: &str = "examples/repob";
const SOURCE: &str = "0123456789abcdef0123456789abcdef01234567";
const ROOT: &str = "version = 1\nruntime = 'native'\nplatform = 'linux/amd64'\n";
const INVALID_TOKEN: &str = "synthetic credential that must never appear";

struct User {
    home: tempfile::TempDir,
}

impl User {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_gh-offload"));
        command
            .env_clear()
            .env("HOME", self.home.path())
            .env("GH_OFFLOAD_DATA_DIR", self.home.path())
            .env("GH_OFFLOAD_GITHUB_TOKEN", INVALID_TOKEN)
            .current_dir(self.home.path())
            .stdin(Stdio::null())
            .args(args);
        command
    }

    fn invoke(&self, args: &[&str], code: i32) -> Value {
        record(self.command(args).arg("--json").output().unwrap(), code)
    }

    fn save(&self, name: &str, path: &Path, repo: Option<&str>, code: i32) -> Value {
        let mut args = vec!["snapshot", "create", name, "--from", path.to_str().unwrap()];
        if let Some(repo) = repo {
            args.extend(["--repo", repo]);
        }
        self.invoke(&args, code)
    }

    fn write(&self, path: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.home.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn preview(&self, selector: &str, repo: &str, code: i32) -> Value {
        let args = [
            "run",
            "--dry-run",
            "--snapshot",
            selector,
            "--repo",
            repo,
            "--sha",
            SOURCE,
            "--jsonl",
            "--",
            "synthetic-executable",
            "synthetic-argument",
        ];
        let output = self
            .command(&args)
            .env("XDG_DATA_HOME", self.home.path().join("unselected"))
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&output.stdout).contains("synthetic-executable"));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("synthetic-argument"));
        let value = record(output, code);
        assert_eq!(value["sequence"], 1);
        assert_eq!(value["event"], "result");
        value
    }
}

fn record(output: Output, code: i32) -> Value {
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(code), "{stdout}");
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    assert!(!stdout.contains(INVALID_TOKEN));
    assert_eq!(stdout.lines().count(), 1);
    let value: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["exit_code"], Value::Null);
    assert_eq!(value["remote"], Value::Null);
    value
}

fn digest(bytes: impl AsRef<[u8]>) -> String {
    let hex: String = Sha256::digest(bytes.as_ref())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{hex}")
}

fn include(path: &str, digest: &str) -> String {
    format!("\n[[components]]\npath = '{path}'\ndigest = '{digest}'\n")
}

fn tool(version: &str) -> String {
    format!("\n[[tools]]\nname = 'cargo'\nversion = '{version}'\n")
}

#[test]
fn scoped_aliases_and_previews_retain_exact_revisions() {
    let user = User::new();
    let empty = user.invoke(&["snapshot", "list"], 0);
    assert_eq!(empty["backend"], "local");
    assert_eq!(empty["phase"], "snapshot");
    assert_eq!(empty["snapshot"]["entries"], serde_json::json!([]));
    assert!(!user.home.path().join("snapshots-v1").exists());

    let shared = user.write("shared.toml", format!("{ROOT}{}", tool("1.90.0")));
    let shared = user.save("build", &shared, None, 0)["snapshot_digest"].clone();
    let a = user.write("a.toml", format!("{ROOT}{}", tool("1.91.0")));
    let a = user.save("build", &a, Some(REPO_A), 0)["snapshot_digest"].clone();
    let b = user.write("b.toml", format!("{ROOT}{}", tool("1.92.0")));
    let b = user.save("build", &b, Some(REPO_B), 0)["snapshot_digest"].clone();
    assert_ne!(a, b);
    assert_ne!(a, shared);

    let preview = user.preview("build", "examples/repoa", 0);
    assert_eq!(preview["source"]["repo"], "examples/repoa");
    assert_eq!(preview["source"]["sha"], SOURCE);
    assert_eq!(preview["source"]["lookup"]["reason"], "offline");
    assert_eq!(preview["authentication"]["state"], "not_checked");
    assert_eq!(preview["plan"]["job_permissions"], Value::Null);
    assert_eq!(
        preview["snapshot"]["selection"]["scope"]["repo"],
        "examples/repoa"
    );
    assert_eq!(preview["snapshot_digest"], a);
    assert_eq!(user.preview("build", REPO_B, 0)["snapshot_digest"], b);

    let show = user.invoke(&["snapshot", "show", "build", "--repo", REPO_A], 0);
    assert_eq!(show["snapshot_digest"], a);
    assert_eq!(show["snapshot"]["recipe"]["tools"][0]["version"], "1.91.0");
    let list = user.invoke(&["snapshot", "list", "--repo", REPO_B], 0);
    assert_eq!(list["snapshot"]["entries"].as_array().unwrap().len(), 1);
    assert_eq!(list["snapshot"]["entries"][0]["digest"], b);
    let list = user.invoke(&["snapshot", "list"], 0);
    assert_eq!(list["snapshot"]["entries"][0]["digest"], shared);

    let updated = user.write("updated.toml", format!("{ROOT}{}", tool("1.93.0")));
    let updated = user.save("build", &updated, Some(REPO_A), 0)["snapshot_digest"].clone();
    assert_eq!(user.preview("build", REPO_A, 0)["snapshot_digest"], updated);
    assert_eq!(
        user.preview(a.as_str().unwrap(), REPO_A, 0)["snapshot_digest"],
        a
    );
    user.invoke(&["snapshot", "remove", "build", "--repo", REPO_A], 0);
    assert_eq!(user.preview("build", REPO_A, 0)["snapshot_digest"], shared);
    user.invoke(&["snapshot", "remove", "build"], 0);
    assert_eq!(
        user.preview("build", REPO_A, 2)["error"]["code"],
        "snapshot_not_found"
    );
    assert_eq!(user.preview("build", REPO_B, 0)["snapshot_digest"], b);
    for retained in [a, updated, shared] {
        assert_eq!(
            user.preview(retained.as_str().unwrap(), REPO_A, 0)["snapshot_digest"],
            retained
        );
        assert_eq!(
            user.invoke(&["snapshot", "show", retained.as_str().unwrap()], 0)["snapshot_digest"],
            retained
        );
    }
}

#[test]
fn preview_proposes_a_runner_only_for_a_matching_snapshot_platform() {
    let user = User::new();
    for platform in [
        "windows/amd64",
        "windows/arm64",
        "macos/amd64",
        "macos/arm64",
        "linux/arm64",
        "linux/amd64",
    ] {
        let path = user.write("job.toml", ROOT.replace("linux/amd64", platform));
        user.save("job", &path, None, 0);
        let preview = user.preview("job", REPO_A, 0);
        let runner = preview["plan"].get("runner").unwrap();
        if platform == "linux/amd64" {
            assert_eq!(runner, "ubuntu-latest");
        } else {
            assert_eq!(runner, &Value::Null, "{platform}");
        }
        assert_eq!(preview["snapshot"]["platform"], platform);
    }
}

#[test]
fn published_examples_resolve_in_two_clean_user_directories() {
    let a = User::new();
    let b = User::new();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/snapshots");
    for (name, expected_tools, expected_services) in [
        ("rust-build", 3, 0),
        ("rust-db", 3, 1),
        ("codex-review", 4, 0),
    ] {
        let path = examples.join(format!("{name}.toml"));
        let args = [
            "snapshot",
            "create",
            name,
            "--from",
            path.to_str().unwrap(),
            "--json",
        ];
        let one = record(
            a.command(&args)
                .env("CARGO_HOME", a.home.path().join("custom-cargo"))
                .env("RUSTUP_TOOLCHAIN", "synthetic-a")
                .output()
                .unwrap(),
            0,
        );
        let two = record(
            b.command(&args)
                .env("CARGO_HOME", b.home.path().join("different-cargo"))
                .env("RUSTUP_TOOLCHAIN", "synthetic-b")
                .output()
                .unwrap(),
            0,
        );
        assert_eq!(one["snapshot_digest"], two["snapshot_digest"]);
        let recipe = &one["snapshot"]["recipe"];
        assert_eq!(recipe["tools"].as_array().unwrap().len(), expected_tools);
        assert_eq!(
            recipe["services"].as_array().unwrap().len(),
            expected_services
        );
        let preview = b.preview(name, REPO_A, 0);
        assert_eq!(preview["snapshot_digest"], one["snapshot_digest"]);
        if name == "codex-review" {
            assert_eq!(preview["snapshot"]["agent"]["status"], "blocked");
            let refusal = b.invoke(
                &[
                    "agent",
                    "--provider",
                    "codex",
                    "--snapshot",
                    name,
                    "--repo",
                    REPO_A,
                ],
                2,
            );
            assert_eq!(refusal["error"]["code"], "unavailable");
        }
    }

    let terminal = b
        .command(&["snapshot", "show", "rust-build"])
        .output()
        .unwrap();
    assert!(terminal.status.success());
    let terminal = String::from_utf8(terminal.stdout).unwrap();
    assert!(terminal.contains("Tool cargo 1.90.0"));
    assert!(terminal.contains("sha256:"));
}

#[test]
fn normalization_tracks_contents_and_ignores_recipe_layout() {
    let user = User::new();
    let component = format!("version = 1{}", tool("1.90.0"));
    user.write("components/rust.toml", component.replace('\n', "\r\n"));
    let input = user.write("inputs/project.lock", "dependency-one");
    let direct = user.write(
        "direct.toml",
        format!(
            "{ROOT}cache_inputs = ['inputs/project.lock']{}",
            tool("1.90.0")
        ),
    );
    let included = user.write("included.toml", format!(
        "platform = 'linux/amd64'\n# formatting and composition do not change the resolved recipe\nruntime = 'native'\nversion = 1\ncache_inputs = ['inputs/project.lock']{}",
        include("components/rust.toml", &digest(&component))
    ));
    let direct_result = user.save("direct", &direct, None, 0);
    let included_result = user.save("included", &included, None, 0);
    assert_eq!(
        direct_result["snapshot_digest"],
        included_result["snapshot_digest"]
    );
    assert_eq!(
        direct_result["snapshot"]["recipe"]["cache_inputs"][0]["digest"],
        digest("dependency-one")
    );
    assert!(!direct_result.to_string().contains("dependency-one"));

    fs::write(&input, "dependency-two").unwrap();
    let changed = user.save("included", &included, None, 0);
    assert_ne!(
        changed["snapshot_digest"],
        included_result["snapshot_digest"]
    );
    assert_eq!(
        changed["snapshot"]["recipe"]["cache_inputs"][0]["digest"],
        digest("dependency-two")
    );
    assert_eq!(
        user.invoke(
            &[
                "snapshot",
                "show",
                included_result["snapshot_digest"].as_str().unwrap()
            ],
            0
        )["snapshot"]["recipe"]["cache_inputs"][0]["digest"],
        digest("dependency-one")
    );
}

#[test]
fn rejects_malformed_unsupported_conflicting_and_unpinned_recipes() {
    let user = User::new();
    let component = format!("version = 1{}", tool("1.90.0"));
    user.write("component.toml", &component);
    let cycle_part = format!("version = 1{}", include("recipe.toml", &digest("stale")));
    user.write("cycle.toml", &cycle_part);
    for (recipe, code) in [
        ("version = 2".to_owned(), "unsupported_recipe_version"),
        ("version = 1\nversion = 1".to_owned(), "invalid_recipe"),
        (
            format!("{ROOT}secrets = ['SYNTHETIC_SECRET']"),
            "invalid_recipe",
        ),
        (
            format!("{ROOT}env = {{ HOME = '$HOME' }}"),
            "invalid_recipe",
        ),
        (format!("{ROOT}agent = 'unlisted'"), "invalid_recipe"),
        (format!("{ROOT}job_permissions = 'write'"), "invalid_recipe"),
        (format!("{ROOT}{}", tool("latest")), "invalid_recipe_pin"),
        (
            format!(
                "{ROOT}{}{}",
                tool("1.91.0"),
                include("component.toml", &digest(&component))
            ),
            "recipe_conflict",
        ),
        (
            format!("{ROOT}{}", include("component.toml", &digest("different"))),
            "component_pin_mismatch",
        ),
        (
            format!("{ROOT}{}", include("cycle.toml", &digest(&cycle_part))),
            "component_cycle",
        ),
        (
            format!("{ROOT}\n[[setup]]\nargv = []\ntimeout_seconds = 10"),
            "invalid_recipe",
        ),
        (
            format!("{ROOT}\n[[setup]]\nargv = ['git', '${{HOME}}']\ntimeout_seconds = 10"),
            "invalid_recipe",
        ),
        (
            format!("{ROOT}\n[[setup]]\nargv = ['git']\ntimeout_seconds = 0"),
            "invalid_recipe",
        ),
        (
            format!("{ROOT}\n[[setup]]\nargv = ['git']\ncwd = '../outside'\ntimeout_seconds = 1"),
            "unsafe_recipe_path",
        ),
        (
            format!(
                "{ROOT}\n[[services]]\nname = 'db'\nimage = 'postgres:18'\nreadiness = {{argv = ['pg_isready'], timeout_seconds = 10}}"
            ),
            "invalid_recipe_pin",
        ),
        (
            format!(
                "{ROOT}\n[[services]]\nname = 'db'\nimage = 'postgres@{}'\nmounts = ['/var/run']\nreadiness = {{argv = ['pg_isready'], timeout_seconds = 10}}",
                digest("image")
            ),
            "invalid_recipe",
        ),
        (
            format!("{ROOT}{}", "#".repeat(1024 * 1024)),
            "recipe_too_large",
        ),
    ] {
        let path = user.write("recipe.toml", recipe);
        let output = user.save("refused", &path, None, 2);
        assert_eq!(output["error"]["code"], code);
        assert!(!output.to_string().contains("SYNTHETIC_SECRET"));
    }
    assert_eq!(
        user.invoke(&["snapshot", "list"], 0)["snapshot"]["entries"],
        serde_json::json!([])
    );
    assert_eq!(
        user.invoke(&["snapshot", "remove", "../escape"], 2)["error"]["code"],
        "invalid_snapshot_name"
    );
    assert_eq!(
        user.invoke(&["snapshot", "show", "sha256:ABC"], 2)["error"]["code"],
        "invalid_snapshot_digest"
    );
}

#[test]
fn rejects_unsafe_and_credential_paths() {
    let user = User::new();
    for path in [
        "../outside",
        "/absolute",
        "C:/file",
        "inputs/../outside",
        "inputs//lock",
        "inputs/./lock",
        "inputs\\lock",
        "NUL.txt",
        ".env.local",
        ".git/config",
        ".ssh/key",
    ] {
        let recipe = user.write("recipe.toml", format!("{ROOT}cache_inputs = ['{path}']"));
        assert_eq!(
            user.save("rejected", &recipe, None, 2)["error"]["code"],
            "unsafe_recipe_path",
            "{path}"
        );
    }
}

#[cfg(unix)]
#[test]
fn rejects_links_and_nonregular_files() {
    use std::ffi::CString;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    let user = User::new();
    let external = User::new();
    let outside = external.write("outside", "synthetic outside input");
    symlink(&outside, user.home.path().join("symlink")).unwrap();
    symlink(
        external.home.path(),
        user.home.path().join("directory-link"),
    )
    .unwrap();
    let original = user.write("original", "synthetic input");
    fs::hard_link(original, user.home.path().join("hard-link")).unwrap();
    let fifo = CString::new(user.home.path().join("pipe").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

    for path in ["symlink", "directory-link/outside", "hard-link", "pipe"] {
        let input = user.write("recipe.toml", format!("{ROOT}files = ['{path}']"));
        assert_eq!(
            user.save("refused", &input, None, 2)["error"]["code"],
            "unsafe_recipe_path"
        );
    }

    let root = external.write("external.toml", ROOT);
    let link = user.home.path().join("symlink.toml");
    symlink(root, &link).unwrap();
    assert_eq!(
        user.save("refused", &link, None, 2)["error"]["code"],
        "unsafe_recipe_path"
    );
}

#[test]
fn creation_inspection_and_preview_do_not_execute_recipe_commands() {
    let user = User::new();
    let args = if cfg!(windows) {
        "'cmd', '/C', 'echo marker > ran-setup'"
    } else {
        "'sh', '-c', 'touch ran-setup'"
    };
    let recipe = user.write("fixture.toml", format!(
        "{ROOT}\n[[checks]]\nargv = [{args}]\nexpect_prefix = 'marker'\n[[setup]]\nargv = [{args}]\ntimeout_seconds = 1"
    ));
    user.save("fixture", &recipe, None, 0);
    user.invoke(&["snapshot", "show", "fixture"], 0);
    user.invoke(&["snapshot", "list"], 0);
    user.preview("fixture", REPO_A, 0);
    assert!(!user.home.path().join("ran-setup").exists());
    let denied = user.invoke(
        &[
            "run",
            "--snapshot",
            "fixture",
            "--repo",
            REPO_A,
            "--sha",
            SOURCE,
        ],
        2,
    );
    assert_eq!(denied["error"]["code"], "unavailable");
}

#[test]
fn open_snapshot_reader_keeps_the_old_revision_during_an_update() {
    let user = User::new();
    let initial = user.write("initial.toml", ROOT);
    let updated = user.write("updated.toml", format!("{ROOT}{}", tool("1.92.0")));
    let old = user.save("stable", &initial, None, 0)["snapshot_digest"].clone();
    let alias = user
        .home
        .path()
        .join("snapshots-v1/shared/alias-stable.ref");
    let reader = fs::File::open(alias).unwrap();

    let new = user.save("stable", &updated, None, 0)["snapshot_digest"].clone();
    assert_ne!(old, new);
    assert_eq!(std::io::read_to_string(reader).unwrap(), old);
    assert_eq!(user.preview("stable", REPO_A, 0)["snapshot_digest"], new);
    assert_eq!(
        user.preview(old.as_str().unwrap(), REPO_A, 0)["snapshot_digest"],
        old
    );
}

#[test]
fn simultaneous_alias_updates_publish_complete_revisions() {
    let user = User::new();
    let initial = user.write("initial.toml", ROOT);
    let initial = user.save("stable", &initial, None, 0)["snapshot_digest"].clone();
    let invalid = user.write("invalid.toml", "version = 1\nsecrets = []");
    user.save("stable", &invalid, None, 2);
    assert_eq!(
        user.preview("stable", REPO_A, 0)["snapshot_digest"],
        initial
    );

    let one = user.write("one.toml", format!("{ROOT}{}", tool("1.91.0")));
    let two = user.write("two.toml", format!("{ROOT}{}", tool("1.92.0")));
    let launch = |path: &Path| {
        user.command(&[
            "snapshot",
            "create",
            "stable",
            "--from",
            path.to_str().unwrap(),
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
    };
    let a = launch(&one);
    let b = launch(&two);
    let observed = user.preview("stable", REPO_A, 0)["snapshot_digest"].clone();
    let a = record(a.wait_with_output().unwrap(), 0)["snapshot_digest"].clone();
    let b = record(b.wait_with_output().unwrap(), 0)["snapshot_digest"].clone();
    assert_ne!(a, b);
    assert!([&initial, &a, &b].contains(&&observed));
    let selected = user.preview("stable", REPO_A, 0)["snapshot_digest"].clone();
    assert!(selected == a || selected == b);
    for revision in [initial, a, b] {
        assert_eq!(
            user.preview(revision.as_str().unwrap(), REPO_A, 0)["snapshot_digest"],
            revision
        );
    }
}

#[cfg(unix)]
#[test]
fn private_store_refuses_public_permissions_and_corrupt_revisions() {
    use std::os::unix::fs::PermissionsExt;

    let user = User::new();
    let recipe = user.write("fixture.toml", ROOT);
    let saved = user.save("fixture", &recipe, None, 0);
    let root = user.home.path().join("snapshots-v1");
    let revision = root.join("revisions").join(
        saved["snapshot_digest"]
            .as_str()
            .unwrap()
            .strip_prefix("sha256:")
            .unwrap(),
    );
    for path in [
        &root,
        &root.join("revisions"),
        &root.join("shared"),
        &root.join("shared/alias-fixture.ref"),
        &revision,
    ] {
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
    }
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        user.invoke(&["snapshot", "show", "fixture"], 4)["error"]["code"],
        "snapshot_store_unavailable"
    );
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(revision, "{}").unwrap();
    assert_eq!(
        user.preview("fixture", REPO_A, 4)["error"]["code"],
        "snapshot_store_corrupt"
    );
}

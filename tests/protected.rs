#![cfg(any(target_os = "linux", target_os = "macos"))]

use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Stdio};

fn invoke(root: &Path, args: &[&str], body: &Value, exit: i32) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gh-offload"))
        .env_clear()
        .env("GH_OFFLOAD_STORAGE_URL", "https://storage.invalid")
        .env("GH_OFFLOAD_DATA_DIR", root.join("state"))
        .current_dir(root)
        .arg("private")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(body.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(exit));
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    for marker in ["private-marker", "input.bin", "result.txt", "AAEC"] {
        assert!(!text.contains(marker));
    }
    assert_eq!(text.lines().count(), 1);
    serde_json::from_str(&text).unwrap()
}

#[test]
fn preview_reads_the_selected_bytes_and_never_uses_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let input = root.join("input.bin");
    std::fs::write(&input, [0, 1, 2]).unwrap();
    let body = json!({
        "version":1,"repo":"Example/Private","sha":"a".repeat(40),
        "argv":["printf","%s","private-marker"],"timeout_seconds":10,
        "files":["input.bin"],"outputs":["result.txt"]
    });
    let preview = invoke(root, &["preview", "--jsonl"], &body, 0);
    assert_eq!(preview["event"], "result");
    assert_eq!(preview["outcome"], "previewed");
    assert_eq!(preview["plan"]["files"], 1);
    assert_eq!(preview["plan"]["outputs"], 1);
    assert!(!root.join("state").exists());
    let token = preview["plan"]["approval"].as_str().unwrap();
    std::fs::write(&input, [0, 1, 3]).unwrap();
    let denied = invoke(root, &["submit", "--approve", token], &body, 2);
    assert_eq!(denied["error"]["code"], "approval_mismatch");
    assert!(!root.join("state").exists());
    std::fs::remove_file(&input).unwrap();
    std::fs::write(root.join("other"), b"private-marker").unwrap();
    symlink("other", input).unwrap();
    let denied = invoke(root, &["preview"], &body, 2);
    assert_eq!(denied["error"]["code"], "invalid_local_input");
}

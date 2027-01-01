use std::process::Command;

#[test]
fn public_process_emits_only_known_statuses_and_preserves_task_failure() {
    for (scenario, stdout, exit) in [
        ("saved", "task_failed\nrecovered\n", 17),
        ("interrupted", "task_failed\nrecovery_gap\n", 17),
        ("offline", "task_failed\nrecovery_unavailable\n", 17),
        ("offline-retry", "task_failed\nrecovery_gap\n", 17),
        ("corrupt", "task_failed\nrecovery_gap\n", 17),
        ("missing", "task_failed\nrecovery_gap\n", 17),
        ("gap", "task_failed\nrecovery_gap\n", 17),
        ("SYNTHETIC_PRIVATE_INVALID_INPUT", "probe_failed\n", 1),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_recovery-probe"))
            .arg(scenario)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(exit), "{scenario}");
        assert_eq!(output.stdout, stdout.as_bytes(), "{scenario}");
        assert!(output.stderr.is_empty(), "{scenario}");
    }
}

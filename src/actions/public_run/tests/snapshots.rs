use std::fs;

use super::*;

const NATIVE: &str = "version = 1\nruntime = 'native'\nplatform = 'linux/amd64'\n";

fn container() -> String {
    format!(
        "{}image = 'example/tool@sha256:{}'\n",
        NATIVE.replace("native", "container"),
        "1".repeat(64)
    )
}

fn fixture(dir: &Path) -> Endpoint {
    Endpoint {
        address: "127.0.0.1:0".parse().unwrap(),
        journal: dir.join("journal-v1"),
        setup_home: dir.to_owned(),
        token: None,
    }
}

fn save(endpoint: &Endpoint, recipe: &str) -> String {
    let path = endpoint.setup_home.join("recipe.toml");
    fs::write(&path, recipe).unwrap();
    let (code, result) = run_cli(
        endpoint,
        [
            "snapshot",
            "create",
            "build",
            "--repo",
            REPO,
            "--from",
            path.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(code, 0, "{result}");
    result["snapshot_digest"].as_str().unwrap().into()
}

fn request(selector: &str, digest: &str) -> Vec<String> {
    args(
        SHA,
        &[
            "--offline",
            "--snapshot",
            selector,
            "--approve-snapshot",
            digest,
            "--public-output=report.txt",
        ],
    )
}

#[test]
fn live_snapshots_require_exact_publication_approval_and_a_supported_recipe() {
    let tmp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let endpoint = fixture(tmp.path());
    let digest = save(&endpoint, NATIVE);
    let (_, offline) = run_cli(&endpoint, request("build", &digest));
    assert_eq!(offline["error"]["reason"], "offline");
    assert_eq!(offline["snapshot_digest"], digest);
    let refused = |argv, expected: &str| {
        let (code, result) = run_cli(&endpoint, argv);
        assert_eq!(code, 2, "{result}");
        assert_eq!(result["error"]["code"], expected, "{result}");
    };
    for selector in ["build", &digest] {
        refused(
            args(SHA, &["--offline", "--snapshot", selector]),
            "snapshot_approval_required",
        );
    }
    refused(
        args(SHA, &["--offline", "--approve-snapshot", &digest]),
        "invalid_option",
    );
    refused(
        args(
            SHA,
            &["--offline", "--snapshot", "build", "--approve", &digest],
        ),
        "invalid_option",
    );
    refused(
        args(
            SHA,
            &[
                "--offline",
                "--snapshot",
                "build",
                "--approve-snapshot",
                &digest,
                "--approve-snapshot",
                &digest,
            ],
        ),
        "duplicate_option",
    );
    refused(request("build", "sha256:bad"), "invalid_snapshot_digest");
    refused(request("missing", &digest), "snapshot_not_found");
    refused(
        request("build", &format!("sha256:{}", "0".repeat(64))),
        "snapshot_approval_required",
    );
    let container = container();
    let pinned = save(&endpoint, &container);
    let (_, offline) = run_cli(&endpoint, request("build", &pinned));
    assert_eq!(offline["error"]["reason"], "offline");
    assert_eq!(offline["snapshot_digest"], pinned);
    refused(request("build", &digest), "snapshot_approval_required");
    let service = format!(
        "[[services]]\nname='db'\nimage='example/db@sha256:{}'\nreadiness={{argv=['true'],timeout_seconds=5}}",
        "1".repeat(64)
    );
    for recipe in [
        NATIVE.replace("linux/amd64", "linux/arm64"),
        NATIVE.replace("linux/amd64", "macos/amd64"),
        format!("{NATIVE}agent = 'codex'"),
        format!("{NATIVE}{service}"),
        container.replace("linux/amd64", "linux/arm64"),
        format!("{container}agent = 'codex'"),
        format!("{container}{service}"),
    ] {
        let revision = save(&endpoint, &recipe);
        refused(request("build", &revision), "unsupported_live_snapshot");
    }
    let huge = save(
        &endpoint,
        &format!(
            "{NATIVE}[[setup]]\nargv=['echo','{}']\ntimeout_seconds=1",
            "x".repeat(4096)
        ),
    );
    refused(request("build", &huge), "invalid_public_command");
    let mut oversized = request(&pinned, &pinned);
    oversized.push("x".repeat(2048));
    refused(oversized, "invalid_public_command");
    for extra in [
        vec!["x".repeat(4097)],
        vec!["x".repeat(3000); 2],
        vec!["".into(); 57],
    ] {
        let mut argv = request(&digest, &digest);
        argv.extend(extra);
        refused(argv, "invalid_public_command");
    }
    let mut invalid = request(&digest, &digest);
    let program = invalid.iter_mut().find(|arg| *arg == COMMAND).unwrap();
    *program = "-c".into();
    refused(invalid, "invalid_public_command");
    assert!(!endpoint.journal.exists());
}

#[test]
fn snapshot_wire_and_saved_claim_bind_only_the_approved_revision() {
    check_snapshot_wire(NATIVE, 4);
    check_snapshot_wire(&container(), 5);
}

fn check_snapshot_wire(header: &str, digest_index: usize) {
    let tmp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let endpoint = fixture(tmp.path());
    fs::write(tmp.path().join("input.txt"), "file body marker").unwrap();
    let digest = save(
        &endpoint,
        &format!(
            "{header}files=['input.txt']\n[[setup]]\nargv=['echo','setup marker']\ntimeout_seconds=2"
        ),
    );
    let mut command = Command::new(
        Repository::parse(REPO).unwrap(),
        CommitSha::parse(SHA).unwrap(),
        Argv::new(vec![COMMAND.into(), ARGUMENT.into(), "".into()]).unwrap(),
        Some(PublicOutputs::new(vec!["report.txt".into()]).unwrap()),
        false,
    )
    .unwrap_or_else(|_| panic!("valid command"));
    endpoint
        .scope(|| {
            command.apply_snapshot(
                snapshot::Selector::parse("build").unwrap(),
                snapshot::Digest::parse(&digest).unwrap(),
            )
        })
        .unwrap_or_else(|_| panic!("valid recipe"));
    let replacement = save(&endpoint, NATIVE);
    let target = Target {
        project: Project {
            metadata: crate::github::RepositoryMetadata {
                id: GitHubId::new(11).unwrap(),
                name: REPO.into(),
                visibility: Visibility::Public,
                default_branch: "main".into(),
                fork: false,
                archived: false,
            },
            push: Some(true),
        },
        actor: GitHubId::new(22).unwrap(),
        workflow: NonZeroU64::new(33).unwrap(),
        head: CommitSha::parse(SHA).unwrap(),
    };
    let policy = WorkflowPolicy::new(
        REPO,
        target.project.metadata.id.nonzero(),
        target.actor.nonzero(),
        "main",
        None,
    )
    .unwrap();
    assert_eq!(command.container, digest_index == 5);
    let installed = policy.render();
    let older = installed
        .replace(
            "Allow five seconds for Docker removal plus launcher overhead.",
            "Let a snapshot bootstrap stop its active setup or check group.",
        )
        .replace("child.wait(timeout=6)", "child.wait(timeout=2)");
    assert!(policy.matches_installed(installed.as_bytes(), true, command.container));
    assert_eq!(
        policy.matches_installed(older.as_bytes(), true, command.container),
        !command.container
    );
    assert!(!policy.matches_installed(format!("{older}# drift\n").as_bytes(), true, false));
    let id = ID.parse().unwrap();
    let (claim, wire) = prepare_claim(id, &command, &target, &policy, None)
        .unwrap_or_else(|_| panic!("snapshot must fit the workflow"));
    assert!(!wire.inputs.request.contains("file body marker"));
    let body: Value = serde_json::from_str(&wire.inputs.request).unwrap();
    let argv: Vec<String> = serde_json::from_value(body["argv"].clone()).unwrap();
    assert_eq!(&argv[..3], ["python3", "-I", "-c"]);
    assert!(
        argv[3..digest_index]
            .iter()
            .all(|arg| !arg.contains("setup marker"))
    );
    assert_eq!(argv[digest_index], digest);
    assert!(argv[digest_index + 1].contains("setup marker"));
    assert_eq!(&argv[digest_index + 2..], [COMMAND, ARGUMENT, ""]);
    assert_eq!(body["public_outputs"], json!(["report.txt"]));
    let journal = open_journal(&endpoint.journal).unwrap();
    assert!(claim.claim(&journal, id).unwrap().is_none());
    let Reply::Http(status, _, body) = ack(421) else {
        unreachable!()
    };
    claim
        .acknowledge(&journal, Some(Response { status, body }))
        .unwrap();
    let (_, stale) = run_cli(&endpoint, request("build", &digest));
    assert_eq!(stale["error"]["code"], "snapshot_approval_required");
    let mut changed_output = request(&digest, &digest);
    changed_output.retain(|arg| !arg.starts_with("--public-output"));
    for conflict in [
        request("build", &replacement),
        changed_output,
        args(SHA, &["--offline"]),
    ] {
        let (_, record) = run_cli(&endpoint, conflict);
        assert_eq!(record["error"]["code"], "submission_conflict");
        assert_eq!(record["snapshot_digest"], digest);
    }
    let saved = fs::read_to_string(endpoint.journal.join(format!("{ID}.claim"))).unwrap();
    for argv in [
        request(&digest, &digest),
        ["status", ID, "--offline", "--json"]
            .map(str::to_owned)
            .to_vec(),
    ] {
        let result = run_cli(&endpoint, argv);
        assert_eq!(result.1["snapshot_digest"], digest);
        for marker in [
            "file body marker",
            "input.txt",
            "setup marker",
            "report.txt",
            COMMAND,
            ARGUMENT,
        ] {
            assert!(!result.1.to_string().contains(marker));
            assert!(!saved.contains(marker));
        }
        assert_bound(result, "421");
    }
}

# Disposable public checks in a container

Use an existing version 1 snapshot with `runtime = "container"`, `platform = "linux/amd64"` and an image pinned by SHA-256. Services and agents are unsupported. The Unix client needs the same reviewed public workflow, actor approval and source commit as a [native public check](snapshots.md#reuse-a-snapshot-on-a-public-runner). Only the runner needs Docker.

## Review and select a revision

Use the reviewed public workflow with a six-second cancellation grace period. It gives the launcher time to finish a Docker removal that takes up to five seconds. The previous two-second workflow still accepts ordinary checks and native snapshots. Review the [current template](../templates/actions/gh-offload.yml) with the repository's existing policy before upgrading.

Replace the repository, alias and full commit SHA with your own values. Both commands below work offline and leave the image and setup untouched.

```sh
gh-offload snapshot show build --repo OWNER/PROJECT --json
gh-offload run --dry-run --offline --repo OWNER/PROJECT --sha FULL_SHA \
  --snapshot build -- python3 -m unittest
```

Review the resolved recipe, including inherited steps, and the code at the selected commit. Check the **image digest** in `image`. It must have the form `registry.example/project/tool@sha256:` followed by 64 lowercase hexadecimal digits. Use a trusted, publicly pullable image that provides `python3` on its default path, supports isolated mode (`-I`) and works with an arbitrary numeric user and group. The launcher replaces the image entrypoint. Setup cannot install Python for the bootstrap.

**Everything submitted must be public.** The request includes the image reference, resolved recipe, input paths, sizes and hashes, and command arguments. Logs and selected outputs are public. Keep credentials out of the image, checkout and commands.

After approval, substitute the complete **snapshot digest** from `snapshot show` for `sha256:DIGEST` below. This approves the entire recipe, including the image pin. A changed alias requires fresh review. To use the retained revision directly, pass the reviewed snapshot digest to both options.

```sh
gh-offload run --public --disposable --detach --repo OWNER/PROJECT --sha FULL_SHA \
  --snapshot build --approve-snapshot sha256:DIGEST -- python3 -m unittest
```

## Execution and limits

- The runner verifies the approved recipe before invoking Docker. Docker may pull the pinned image if missing. Missing Docker, an unavailable image, incompatible platform or missing Python fails the check. There is no host fallback.
- The only host mount is the fresh checkout, writable at `/work`, without nested mounts. Docker must support `bind-recursive=disabled`. The process uses the runner's UID and GID, `HOME=/tmp` and `CI=true`. The Docker client uses a temporary home and configuration. The container receives no runner credentials or Docker socket. Image environment defaults and ordinary Docker networking still apply. Use trusted code.
- Inside one container the existing bootstrap verifies every `files` and `cache_inputs` entry before setup, runs ordered steps with their declared directories and timeouts, checks tools and probes, then launches the literal task arguments in `/work`. Files persist across steps. Shell exports do not. Cache inputs only verify bytes. Write selected public outputs under `/work` for workflow collection.
- The receipt covers the whole invocation. Docker returns the command exit code on a normal launch. Setup or Docker failures can also produce nonzero exits. Signals may appear as numeric exits. Check logs before concluding that the task ran.
- Docker removes the container on exit. On failure or cancellation the runner also attempts forced removal by the ID Docker recorded for this run. Cleanup is best effort if the runner is killed, cancellation precedes ID creation or the daemon stops responding. Pulled image layers can remain until runner disposal.
- The 15-minute job limit includes image retrieval and setup. The launcher and bootstrap use seven of 64 arguments. Each argument, including recipe JSON, must fit in 4,096 UTF-8 bytes. The entire encoded request must fit in 8,192 bytes including both scripts, metadata, arguments and output paths. Keep recipes small.

The offline parity suite uses a fake Docker executable. It checks the launch arguments and runs the inner bootstrap locally. It cannot verify real image compatibility, mount isolation or daemon cleanup.

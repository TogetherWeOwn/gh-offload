# Test a private command

Use this experimental path only for synthetic trials in a trusted, private GitHub.com repository. The CLI runs on Linux and macOS. The runner uses Linux. Live disclosure, billing, and recovery trials are pending.

The command and its dependencies share the job's trust boundary. Run trusted software only. GitHub sees the opaque request ID, workflow, actor, repository, commit, and run metadata. The launcher sends the task streams and selected results to the owner's Worker. Anyone who controls the Worker or its owner token can read them.

## Prepare a fixture

1. Confirm authorization for the deployment, storage, and runner charges. Check the [storage setup and retention rules](../services/storage/README.md).
2. In a private, non-fork fixture, install [the reviewed workflow](../templates/protected.yml) at `.github/workflows/gh-offload-private.yml`. Copy [the launcher](../services/launcher/launch.py) to `services/launcher/launch.py`. Use the exact bytes shipped with your CLI. Review these changes before merging.
3. Restrict changes to the default branch and the workflow configuration. Allow only the fixture's numeric repository ID and exact workflow ref in the Worker. Keep the default OIDC audience. Set the repository variable `GH_OFFLOAD_STORAGE_URL` to the approved HTTPS origin. Disable debug logging.
4. On the submitting machine, set `GH_OFFLOAD_STORAGE_URL` to that same origin. Use an approved credential manager to supply `GH_OFFLOAD_STORAGE_TOKEN` and `GH_OFFLOAD_GITHUB_TOKEN` for online operations. Keep the storage owner token off GitHub. Use a user identity with push rights, permission to read repository contents and Actions settings, and permission to dispatch the workflow.
5. Keep the local data directory private. Preserve the journal on the submitting machine.

## Review and submit

Save this example as `task.json` in a private directory. Replace the repository name and SHA with the exact repository name and current default branch commit. Use 40 lowercase hexadecimal digits.

```json
{
  "version": 1,
  "repo": "OWNER/REPOSITORY",
  "sha": "0123456789abcdef0123456789abcdef01234567",
  "argv": ["python3", "-c", "from pathlib import Path; Path('report.txt').write_text('fixture'); print('done')"],
  "files": [],
  "outputs": ["report.txt"],
  "timeout_seconds": 60
}
```

Use literal arguments and a timeout of 1 to 900 seconds. Select up to eight ordinary input files and eight output files with relative paths. Run the CLI from the directory that holds the inputs. Each selected file replaces or adds that path in the disposable checkout. The launcher does not copy your whole working directory. Keep the encoded task, including base64 file data, within 1 MiB. Keep the patch and output files together within 64 MiB.

```sh
gh-offload private preview < task.json
```

Preview reads the selected files locally. It checks neither permissions nor cost. Review the manifest, the file contents, and the destination. The `plan.approval` value binds those bytes to one request. Only after approval, replace `APPROVAL` with that value.

```sh
gh-offload private submit --approve APPROVAL < task.json
```

Save the `req_…` ID printed before the first remote write. The client verifies the repository, default commit, and installed files. It stores the request privately and sends GitHub only the Worker's opaque ID as a workflow input. The owner client binds the acknowledged run ID and attempt 1. The Worker checks job identity before releasing any input.

## Reconnect and verify

Substitute the original local ID for `REQUEST_ID`. These commands return JSON. Keep results and event pages in a private destination.

```sh
gh-offload private status REQUEST_ID
gh-offload private events REQUEST_ID --after 0
gh-offload private recover REQUEST_ID --output saved-result
```

- A storage state of `bound` means the request is linked to a run. It may still be waiting for a runner. With GitHub Actions read access, `private status` also checks the exact attempt while storage reports `bound` or `running`. If GitHub has finished, it checks storage again for a late result. Without GitHub access, follow `next_action` and verify the original attempt.
- `github_billing_blocked` means GitHub reported a billing or spending limit failure before any step started. Check the account's billing settings. Missing check annotations or other causes can produce `private_result_missing`. Both return CLI exit 3 and leave the command exit unknown. Do not retry the job automatically.
- If GitHub acknowledged the run but binding failed, retry `gh-offload private bind REQUEST_ID` promptly. The runner waits up to two minutes for binding. A lost dispatch acknowledgement leaves the input sealed. Never pick a run by title or issue a new submission to retry an uncertain request.
- Continue event pages with `page.next_after`. Report sequence gaps and any `system` event with `output_incomplete`. That event means a writer held the streams open past the shutdown window. An incomplete page can mean the task is still running.
- Recover after completion. The client verifies the receipt against the saved request and output selection. It checks file sizes and hashes before publishing the directory. Repeating recovery verifies existing contents. It refuses to overwrite different files.
- Inspect `receipt.json`, `changes.patch`, and the selected files. The patch contains tracked changes against the original commit. Select new, untracked files explicitly. Inspect the patch before applying it to a clean checkout.
- For `command_exited`, the CLI returns the child's exit code. For a launch failure, timeout, signal, or missing output, check `process` and `outcome`. The CLI exits 3 for incomplete recovery or an unknown result. A workflow conclusion alone cannot prove success.

Recovery needs the local journal and the final upload. An abrupt shutdown can leave no usable receipt. The default access window is 24 hours. Expiration does not delete the underlying objects. Follow the storage cleanup procedure before expiry.

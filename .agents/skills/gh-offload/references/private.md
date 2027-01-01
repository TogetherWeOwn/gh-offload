# Test a private command with synthetic data

Keep ordinary private work local. Use this experimental mode only when the caller authorizes synthetic tests in a configured private fixture. Stop if storage, retention, access, or billing is uncertain. Keep credentials, event pages, and recovery files private.

On Linux or macOS, use `gh-offload private preview < task.json`. Check the repository, exact commit, storage origin, command, file paths and bytes. Follow the [private trial guide](https://github.com/TogetherWeOwn/gh-offload/blob/main/docs/protected.md) for setup and approval.

Keep the local journal and original request ID. Use `gh-offload private status REQUEST_ID` to reconnect. Retry only the binding if GitHub already acknowledged the exact run. A missing acknowledgement leaves the request sealed. Never switch to public dispatch.

A binding alone does not confirm that the runner started. On `github_billing_blocked`, stop and report the billing issue to the owner. On `private_result_missing`, inspect the original attempt and private events. Preserve the request ID and do not resubmit automatically.

Use `gh-offload private recover REQUEST_ID --output DIRECTORY` to verify the receipt. Report any gaps, missing files, or interrupted process. Review the patch in a clean checkout before use.

For interrupted work, try `gh-offload private checkpoint REQUEST_ID --output DIRECTORY` in a fresh private destination. Report the generation, capture time, missing outputs, rejected generations and any `checkpoint_failed` event. A save cannot prove the command finished. Resolve the prior job's state before resuming.

To resume, inspect the saved receipt and patch. Use `restore_from` in a new private task for the same repository and base. Preview again and check the approval covers the intended changes. The runner restores tracked changes only. Pass any required saved outputs explicitly as inputs and review possible overwrites. Never move an oversized patch to public dispatch.

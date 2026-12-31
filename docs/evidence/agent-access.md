# P0 decision on subscription-backed agent jobs

The owner trusts the approved job and its selected code. Run Harness Switch and the unmodified official client on the GitHub machine. Only the official client may make provider requests with its subscription. Keep credentials out of public output and saved work. A shared operating-system account inside the job does not block launch. The [subscription boundary](../design.md#subscription-boundary) also covers billing and recovery.

## What the provider supports

Each [GitHub-hosted job](https://docs.github.com/en/actions/how-tos/manage-runners/github-hosted-runners/use-github-hosted-runners) starts fresh. This assessment covers approved workflows and refs. It excludes forks and unknown refs.

| Client and project | Subscription sign-in | What the preview reports |
| --- | --- | --- |
| Codex, public | [OpenAI's ChatGPT-managed CI procedure](https://learn.chatgpt.com/docs/auth/ci-cd-auth) excludes public and open-source projects. | That procedure is unavailable. The [hosted Harness Switch test](https://github.com/TogetherWeOwn/gh-offload/actions/runs/52908125556/job/163798773239) used scripted replies and no sign-in. |
| Codex, private | The same procedure covers trusted private, non-open-source projects. [Workspace tokens](https://learn.chatgpt.com/docs/enterprise/access-tokens) require an eligible ChatGPT workspace. | Sign-in on a fresh runner remains unverified. |
| Claude Code, public | [Anthropic's GitHub Action](https://code.claude.com/docs/en/github-actions) supports [owner-authorized subscription access for CI](https://code.claude.com/docs/en/authentication#generate-a-long-lived-token). | Verify sign-in, subscription billing and private output, including the action's own diagnostics. |
| Claude Code, private | The same prior owner authorization applies. An expired or revoked authorization requires owner action. | Verify sign-in and subscription billing. |
| Antigravity, public | [Headless mode](https://antigravity.google/docs/cli/headless/) expects prior [Google sign-in](https://antigravity.google/docs/install/?tab=cli). A person must still approve sign-in without a browser on the machine. | Unattended personal subscription sign-in on a fresh public runner remains unverified. |
| Antigravity, private | The same initial sign-in applies. | Unattended personal subscription sign-in on a fresh private runner remains unverified. |

The preview stops before sending a prompt when a required check is missing. Never switch to API billing, another account, another provider or another execution host. Track runner charges separately from model usage.

## Minimum synthetic checks before enabling a mode

- **Eligibility and billing.** Test an eligible subscription, unknown plan, absent or expired authorization, required owner approval, exhausted allowance and unexpected API billing. Verify that a refusal sends no prompt and starts no alternative job.
- **Request origin.** With a synthetic provider, verify that the official client makes the requests. Test that the launcher and reporting tools do not issue provider requests. Keep the provider client unmodified.
- **Public disclosure.** Use synthetic markers for credentials, prompts, tool errors and file changes. Inspect run inputs, names, [logs and artifacts](https://docs.github.com/en/actions/how-tos/monitor-workflows/use-workflow-run-logs), annotations, summaries, child job payloads and checkpoints. Cover success, failure, cancellation and retry. If [private delivery](../design.md#keep-private-data-out-of-public-actions-logs) fails, stop without publishing the details.

Live sign-in, actual subscription billing and private output delivery remain unverified.

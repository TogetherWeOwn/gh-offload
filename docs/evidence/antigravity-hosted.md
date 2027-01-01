# Antigravity CLI on fresh public runners

## Decision

Keep subscription-backed Antigravity dispatch disabled. Google documents
headless execution with existing sign-in state. Each fresh runner starting
without that state requires the personal-plan owner's interactive browser approval.
In `agy login --no-browser`, the owner opens a URL in a browser and returns an
authorization code. Google documents no unattended personal-plan authorization
for fresh runners. [CLI authentication](https://antigravity.google/docs/install/?tab=cli#signing-in-and-checking-status-from-the-shell),
[headless mode](https://antigravity.google/docs/cli/headless/).

Google AI Pro and Ultra include CLI quota. Purchased AI credits can cover
overages when enabled. The Gemini API key option charges Gemini API usage.
The documented Application Default Credentials option is for Google Cloud
enterprise workflows. Neither mechanism uses the personal plan's quota.
Google allows headless use of the unmodified CLI and restricts credential use
outside its runtime and entitlement sharing. [Plans and AI credits](https://antigravity.google/docs/plans/),
[CLI authentication](https://antigravity.google/docs/install/?tab=cli),
[Terms of Service](https://antigravity.google/terms/).

## Evidence

On 2026-12-31, the installed official Linux x86-64 `agy` 1.6.7 and the pinned
Google release produced these results. Each command ran in a separate clean
home with standard input at end of file and the loopback interface down.

| CLI invocation | Exit | Public category |
| --- | --- | --- |
| `agy --version` | 0 | `antigravity_version_ready` |
| `agy login --status` | 1 | `antigravity_signed_out` |
| `agy --input-format stream-json --output-format stream-json` with zero input bytes | 1 | `antigravity_headless_auth_required` |

The status command checks authentication without starting sign-in. The headless
command received zero user messages. The probe passed no credentials, account,
or repository to the CLI. Bubblewrap cleared its environment and mounted system
libraries, fresh temporary directories, and a read-only copy of the binary.
The new network namespace had no usable IP interface. The probe captures both
CLI output streams in memory and emits fixed categories. A synthetic failing
client verified that neither raw stream appeared in the report. An altered
archive failed its digest check before extraction. A stalled client produced
only the fixed timeout category. No model or sign-in traffic was possible.
[CLI command reference](https://antigravity.google/docs/cli/reference/#command-line-subcommands).

## Repeat

Run the probe with Python 3, Bubblewrap, and non-interactive `sudo` on x86-64
Linux. Point it at the installed official 1.6.7 binary.

```sh
python3 experiments/antigravity/prove.py "$HOME/.local/bin/agy"
```

Run `bash experiments/antigravity/run-pinned.sh` to repeat the Package CI step.
It downloads the public Linux x86-64 1.6.7 release. It pins the object generation
and checks the SHA-512 from Google's release manifest before reading the binary
from the archive. The downloaded binary matched the installed binary byte for
byte. If Bubblewrap is missing, the script unpacks Ubuntu's package into a
temporary directory. The step runs on Linux x86-64 for same-repository pull
requests from `agents/antigravity-hosted` to `main`.
[Google's Linux installer](https://antigravity.google/cli/install.sh),
[Google's Linux x86-64 release manifest](https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64.json),
[Cloud Storage object generations](https://cloud.google.com/storage/docs/object-versioning).

The pinned step passed locally. On a pull request targeting `main`, check the
“Check Antigravity from a clean home” step in the Ubuntu Package job. A
skipped step provides no hosted evidence.
Signed-in behavior, credential isolation during real jobs, and private output
delivery require separate evidence.

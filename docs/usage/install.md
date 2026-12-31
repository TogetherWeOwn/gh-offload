# Install gh-offload

Use a [published release](https://github.com/TogetherWeOwn/gh-offload/releases) for a standalone binary or a GitHub CLI extension. If no release is available yet, [build from source](#build-from-source).

## Install on Linux or macOS

You need `curl` and either `sha256sum` or `shasum`. Download the installer and review it before you run it.

```sh
curl -fsSLo install.sh https://raw.githubusercontent.com/TogetherWeOwn/gh-offload/main/scripts/install.sh
cat install.sh
```

The installer finds the latest release, checks the binary against `SHA256SUMS`, and replaces the executable only after verification.

```sh
sh install.sh
export PATH="$HOME/.local/bin:$PATH"
gh-offload --version
```

Add the `export` line to your shell profile to keep the directory on `PATH`. To choose a release and directory, replace the example tag and path with your own.

```sh
GH_OFFLOAD_VERSION=v0.1.0 GH_OFFLOAD_INSTALL_DIR="$HOME/bin" sh install.sh
```

## Download and verify a binary manually

Download `SHA256SUMS` and the file for your machine from the same release. Save both in an empty directory.

| Platform | File |
| --- | --- |
| Linux x86-64 | `gh-offload-linux-amd64` |
| Linux Arm64 | `gh-offload-linux-arm64` |
| macOS Intel | `gh-offload-darwin-amd64` |
| macOS Apple silicon | `gh-offload-darwin-arm64` |
| Windows x86-64 | `gh-offload-windows-amd64.exe` |

On Linux or macOS, set `asset` to the downloaded filename. On macOS, replace `sha256sum -c -` with `shasum -a 256 -c -`. Stop unless the check prints `OK`.

```sh
asset=gh-offload-linux-amd64
grep "  $asset\$" SHA256SUMS | sha256sum -c -
```

On Windows, run `Get-FileHash .\gh-offload-windows-amd64.exe -Algorithm SHA256` in PowerShell. Stop if the hash differs from the Windows entry in `SHA256SUMS`, ignoring letter case.

To verify that the repository's workflow built the binary, use GitHub CLI. Substitute the downloaded filename in this example.

```sh
gh attestation verify gh-offload-linux-amd64 --repo TogetherWeOwn/gh-offload
```

On Linux or macOS, install the verified file.

```sh
mkdir -p "$HOME/.local/bin"
install -m 755 "$asset" "$HOME/.local/bin/gh-offload"
"$HOME/.local/bin/gh-offload" --version
```

On Windows, rename the verified file to `gh-offload.exe`, move it to a directory on `PATH`, and run `gh-offload --version`.

## Install as a GitHub CLI extension

Use [GitHub CLI](https://cli.github.com/) to run commands as `gh offload`.

```sh
gh extension install TogetherWeOwn/gh-offload
gh offload doctor --offline
```

## Build from source

Install [stable Rust](https://rustup.rs/). From the root of a gh-offload checkout, run these commands.

```sh
cargo install --locked --path .
gh-offload --version
```

## Check an existing workflow

Upgrading the CLI leaves repository workflows unchanged. Provide an approved GitHub user token through `GH_OFFLOAD_GITHUB_TOKEN` and run `gh-offload init --repo OWNER/PROJECT --dry-run`.

- If the CLI asks for authentication and exits with code 3, check that the token is available and valid. Add `--json` to see the `authentication_required` reason.
- If the workflow is disabled, the CLI reports that state before comparing its contents.
- If an active workflow differs from the client template, the CLI reports drift without proposing a replacement. Review the [workflow policy](../actions-template.md) and the existing file with a maintainer before dispatching.

Keep the previous binary until you confirm the new one can read existing requests.

## Upgrade or remove

| Installation | Upgrade | Remove |
| --- | --- | --- |
| Installer | Rerun `sh install.sh` with the same install directory and no version override. | Run `rm "$HOME/.local/bin/gh-offload"` or delete the file from your custom directory. |
| Manual | Verify and install the new binary in the same directory. | Delete `gh-offload` or `gh-offload.exe` from that directory. |
| GitHub CLI extension | `gh extension upgrade offload` | `gh extension remove offload` |
| Source | Update the checkout and rerun `cargo install --locked --path .`. | `cargo uninstall gh-offload` |

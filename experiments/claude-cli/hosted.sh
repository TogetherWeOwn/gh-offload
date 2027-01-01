#!/usr/bin/env bash
set -euo pipefail
umask 077

exec 3>&1
exec >/dev/null 2>&1
stage=setup
trap 'printf "claude-cli %s failed\n" "$stage" >&3' ERR

[[ "$GITHUB_HEAD_REF" == agents/claude-cli-proof && "$GITHUB_BASE_REF" == agents/claude-public-job ]]
for path in /etc/claude-code/{managed-settings.json,managed-settings.d,managed-mcp.json}; do
  if [[ -e "$path" || -L "$path" ]]; then
    printf 'claude-cli managed-configuration-present\n' >&3
    exit 1
  fi
done
proof_dir=$(mktemp -d /var/tmp/claude-cli-proof.XXXXXXXX)
trap 'rm -rf -- "$proof_dir"' EXIT

stage=reporter-tests
source_dir=$(dirname -- "${BASH_SOURCE[0]}")
/usr/bin/python3 -I -B "$source_dir/test_proof.py"
printf 'claude-cli reporter-tests passed\n' >&3

stage=claude-release
curl --disable --fail --silent --location --max-time 120 \
  https://downloads.claude.ai/claude-code-releases/2.1.352/linux-x64/claude \
  --output "$proof_dir/claude"
# SHA-256 from the Anthropic-signed 2.1.352 manifest.
printf '%s  %s\n' 8bc94a846d365351c589c3e249b3c15de0f4fa7b17e32b903ad137d9cfdfa2fa "$proof_dir/claude" |
  sha256sum --check
chmod 0700 "$proof_dir/claude"
printf 'claude-cli claude-release verified\n' >&3

stage=harness-switch-build
switch_src="$proof_dir/harness-switch-src"
switch_ref=0a5b054d2b08e1d37143c77e6e6ecffd80d573ea
git init --quiet --template= "$switch_src"
git -C "$switch_src" fetch --quiet --depth 1 https://github.com/TogetherWeOwn/harness-switch.git "$switch_ref"
[[ "$(git -C "$switch_src" rev-parse FETCH_HEAD)" == "$switch_ref" ]]
git -C "$switch_src" checkout --quiet --detach "$switch_ref"
rustup toolchain install 1.98.1 --profile minimal
(
  cd "$switch_src"
  CARGO_BUILD_JOBS=3 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
    cargo +1.98.1 build --locked --bin harness-switch
)
install -m 0700 "$switch_src/target/debug/harness-switch" "$proof_dir/harness-switch"
printf 'claude-cli harness-switch-build passed\n' >&3

stage=sandbox-dependencies
if ! command -v bwrap || ! command -v socat; then
  sudo -n apt-get update
  sudo -n apt-get install -y --no-install-recommends bubblewrap socat
fi
printf 'claude-cli sandbox-dependencies ready\n' >&3

stage=offline-probe
cp -- "$source_dir/proof.py" "$proof_dir"
sudo -n unshare --net --mount --pid --fork --mount-proc --propagation private -- /bin/bash -euc '
  cd /
  for directory in "$1" "$2" "$3" /run; do
    mount -t tmpfs -o ro,mode=0555 tmpfs "$directory"
  done
  exec setpriv --reuid "$4" --regid "$5" --clear-groups --no-new-privs -- \
    env -i PATH=/usr/bin:/bin /usr/bin/python3 -I -B "$6/proof.py" "$6"
' -- "$GITHUB_WORKSPACE" "$RUNNER_TEMP" "$HOME" "$(id -u)" "$(id -g)" "$proof_dir" >&3

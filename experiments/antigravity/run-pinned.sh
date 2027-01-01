#!/usr/bin/env bash
set -euo pipefail

exec 3>&1
exec >/dev/null 2>&1

proof_dir=
setup_finished=false
cleanup() {
  if [[ -n "$proof_dir" ]]; then
    rm -rf -- "$proof_dir"
  fi
  if [[ "$setup_finished" == false ]]; then
    printf '%s\n' antigravity_setup_failed >&3
  fi
}
trap cleanup EXIT

proof_dir=$(mktemp -d /tmp/agy-pinned.XXXXXXXX)
archive="$proof_dir/agy.tar.gz"
release='https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.7-6098544143237120/linux-x64/cli_linux_x64.tar.gz?generation=1798679528544891'
sha512=2de21550d8eebf98b21e7c5bbb430dadece3dc66a1ae021cab3feeab2fe42b76fc5729f446f4d7158f645225034b78465dcbdbcda4b7cab20500744de58fba6b

curl --disable --proto '=https' --proto-redir '=https' --fail --silent --location \
  --max-time 120 --output "$archive" "$release"
printf '%s  %s\n' "$sha512" "$archive" | sha512sum --check --status
tar --extract --gzip --to-stdout --file "$archive" -- antigravity >"$proof_dir/agy"

bwrap=/usr/bin/bwrap
if [[ ! -x "$bwrap" ]]; then
  (
    cd "$proof_dir"
    apt-get download bubblewrap
    dpkg-deb --extract ./bubblewrap_*.deb ./sandbox
  )
  bwrap="$proof_dir/sandbox/usr/bin/bwrap"
fi

setup_finished=true
python3 "$(dirname -- "$0")/prove.py" "$proof_dir/agy" >&3 3>&-

#!/bin/sh
set -eu

asset=${1:?Pass the release binary for this host}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
export GH_OFFLOAD_INSTALL_DIR="$tmp/test bin" FIXTURE="$tmp"
unset GH_OFFLOAD_VERSION
cp "$asset" "$tmp/$asset"
(
	cd "$tmp"
	if command -v sha256sum >/dev/null 2>&1; then
		sha256sum "$asset"
	else
		shasum -a 256 "$asset"
	fi
) > "$tmp/SHA256SUMS"

cat > "$tmp/curl" <<'STUB'
#!/bin/sh
set -eu
[ "$4" = "-o" ]
case "$6" in
	https://api.github.com/repos/TogetherWeOwn/gh-offload/releases/latest)
		printf '{"tag_name":"v0.1.0"}\n' > "$5" ;;
	https://github.com/TogetherWeOwn/gh-offload/releases/download/v0.1.0/*)
		cp "$FIXTURE/${6##*/}" "$5"
		if [ "${INTERRUPT:-}" = yes ]; then exit 18; fi ;;
	*) exit 22 ;;
esac
STUB
chmod +x "$tmp/curl"
export PATH="$tmp:$PATH"
installed="$GH_OFFLOAD_INSTALL_DIR/gh-offload"
sh scripts/install.sh
cmp "$asset" "$installed"
"$installed" --version
"$installed" doctor --offline
printf 'previous binary' > "$installed"
GH_OFFLOAD_VERSION=0.1.0 sh scripts/install.sh
cmp "$asset" "$installed"

expect_failure() {
	if sh scripts/install.sh; then
		echo "Unexpected successful installation" >&2
		exit 1
	fi
	cmp "$asset" "$installed"
	[ -z "$(find "$GH_OFFLOAD_INSTALL_DIR" -name '.gh-offload.*' -print)" ]
}

INTERRUPT=yes expect_failure
GH_OFFLOAD_VERSION=../bad expect_failure
printf 'truncated' > "$tmp/$asset"
expect_failure
cp "$asset" "$tmp/$asset"
cp "$tmp/SHA256SUMS" "$tmp/copy"
cat "$tmp/copy" >> "$tmp/SHA256SUMS"
expect_failure
: > "$tmp/SHA256SUMS"
expect_failure

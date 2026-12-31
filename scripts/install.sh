#!/bin/sh
set -eu

die() {
	printf 'gh-offload: %s\n' "$1" >&2
	exit 1
}

download() {
	curl -qfsSL --proto '=https' -o "$2" "$1" || die "Failed to download $1"
}

os=$(uname -s)
case "$os" in
	Linux) os=linux ;;
	Darwin) os=darwin ;;
	*) die "Unsupported operating system: $os" ;;
esac
arch=$(uname -m)
case "$arch" in
	x86_64 | amd64) arch=amd64 ;;
	aarch64 | arm64) arch=arm64 ;;
	*) die "Unsupported architecture: $arch" ;;
esac
asset=gh-offload-$os-$arch

install_dir=${GH_OFFLOAD_INSTALL_DIR:-$HOME/.local/bin}
case "$install_dir" in
	-*) install_dir=./$install_dir ;;
esac
[ ! -d "$install_dir/gh-offload" ] || die "$install_dir/gh-offload is a directory"
mkdir -p "$install_dir"
tmp=$(mktemp -d "$install_dir/.gh-offload.XXXXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

repo=TogetherWeOwn/gh-offload
version=${GH_OFFLOAD_VERSION:-latest}
if [ "$version" = latest ]; then
	download "https://api.github.com/repos/$repo/releases/latest" "$tmp/release.json"
	version=$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$tmp/release.json")
	[ -n "$version" ] || die "Could not read the latest release tag from GitHub"
fi
case "$version" in
	*[!A-Za-z0-9._+-]*) die "Invalid release version: $version" ;;
	v?*) ;;
	[0-9]*) version=v$version ;;
	*) die "Invalid release version: $version" ;;
esac

url=https://github.com/$repo/releases/download/$version
download "$url/$asset" "$tmp/gh-offload"
download "$url/SHA256SUMS" "$tmp/SHA256SUMS"

expected=$(awk -v asset="$asset" '
	$2 == asset || $2 == "*" asset {
		count++
		if (NF == 2) hash = $1
	}
	END {
		if (count != 1 || length(hash) != 64 || hash ~ /[^0-9a-fA-F]/) exit 1
		print tolower(hash)
	}
' "$tmp/SHA256SUMS") || die "Expected one valid checksum for $asset in SHA256SUMS"

if command -v sha256sum >/dev/null 2>&1; then
	actual=$(sha256sum < "$tmp/gh-offload")
elif command -v shasum >/dev/null 2>&1; then
	actual=$(shasum -a 256 < "$tmp/gh-offload")
else
	die "Install sha256sum or shasum to verify the download"
fi
[ "${actual%% *}" = "$expected" ] || die "SHA-256 checksum mismatch for $asset"

chmod 755 "$tmp/gh-offload"
mv -f "$tmp/gh-offload" "$install_dir/"
printf 'Installed gh-offload %s to %s/gh-offload\n' "$version" "$install_dir"

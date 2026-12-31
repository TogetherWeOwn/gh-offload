#!/usr/bin/env bash
# Copy a Codex ChatGPT sign-in from this server to the codex-live GitHub
# environment without printing it.
#
# Usage: scripts/codex-auth-to-github.sh <harness-switch account | path to auth.json>
#
# The refresh token stays on this server. Codex rotates refresh tokens, so a
# GitHub machine that refreshed would sign this server out. The machine gets
# the access token only, and a run fails cleanly once that token expires.
# Run this script again to upload a fresher token.
set -euo pipefail

repo=${GH_OFFLOAD_REPO:-TogetherWeOwn/gh-offload}
environment=${GH_OFFLOAD_ENVIRONMENT:-codex-live}

if [[ $EUID -eq 0 ]]; then
  echo "run this without sudo, as the user who owns the sign-in and the gh login" >&2
  exit 2
fi
if [[ $# -ne 1 ]]; then
  echo "usage: $0 <harness-switch account | path to auth.json>" >&2
  exit 2
fi
source_file=$1
if [[ ! -f $source_file ]]; then
  source_file="$HOME/.local/share/harness-switch/accounts/codex/$1/auth.json"
fi
if [[ ! -r $source_file ]]; then
  echo "cannot read $source_file" >&2
  exit 1
fi

encoded=$(python3 -I - "$source_file" <<'PY'
import base64, json, sys, time

with open(sys.argv[1], encoding="utf-8") as f:
    auth = json.load(f)
tokens = auth.get("tokens") or {}
access = tokens.get("access_token")
if not access:
    sys.exit("that file has no ChatGPT access token")
payload = access.split(".")[1]
payload += "=" * (-len(payload) % 4)
expires = json.loads(base64.urlsafe_b64decode(payload)).get("exp", 0)
left = expires - time.time()
if left < 3600:
    sys.exit(f"the access token expires in {max(int(left // 60), 0)} minutes; "
             "pick another account or retry after Codex refreshes it here")
tokens["refresh_token"] = ""
print(f"access token valid for {left / 3600:.1f} hours; refresh token kept here",
      file=sys.stderr)
sys.stdout.write(base64.b64encode(json.dumps(auth).encode()).decode())
PY
)

printf '%s' "$encoded" |
  gh secret set CODEX_AUTH_B64 --repo "$repo" --env "$environment"
unset encoded
echo "Uploaded CODEX_AUTH_B64 to the $environment environment of $repo." >&2

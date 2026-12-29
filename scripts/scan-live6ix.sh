#!/bin/bash
# Secrets-and-hosts scan (issue #23): fails when a tracked file holds something of live6ix's that
# must never leave its private repo. Run from anywhere, it scans the checkout it sits in: bash scripts/scan-live6ix.sh
# Prints every hit as file:line: what, and "scan: clean (N files)" when there is none.
# This file holds the patterns themselves, so it is the one tracked file left out.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit 1
self=scripts/scan-live6ix.sh
mapfile -t files < <(git ls-files | grep -vxF "$self")
hits=0

# grep -P over every tracked text file; $1 says what a hit is.
check() {
  local what=$1 pattern=$2 out
  out=$(printf '%s\0' "${files[@]}" | xargs -0 grep -nIP -- "$pattern" 2>/dev/null | cut -c1-200)
  [ -z "$out" ] && return
  while IFS= read -r line; do echo "$line: $what"; done <<<"$out"
  hits=$((hits + $(wc -l <<<"$out")))
}

# live6ix's VPS and its hosting provider, by host name and ssh alias (not the public donation links,
# nor this repo's owner on GitHub, spelled exactly as there, and its Pages host).
check "live6ix host" '(?i)(?<!buymeacoffee\.com/)(?<!ko-fi\.com/)(?!(?-i:Rafaelh9siX)(?![\w.-]))(?!rafaelh9six\.github\.io/)rafaelh9six|hstgr|hostinger|\bsrv1\b'
# Paths of live6ix's VPS (units, Caddy, the media server's certificate and key, the download folder).
check "live6ix VPS path" '/(opt|etc|var/lib)/live-[a-z]+\b|/srv/www/live\b|/etc/caddy\b|/etc/virustotal\b|/root/(rollback|upload)-macos\b'
# Paths that point to Rafael's machines (the tests' fake users are ana and Ana).
check "personal path" '(?i)(\bUsers|/home)(\\\\|\\|/)+(rafa|r(\\\\|\\|/|~|$))'
# Any certificate or key in PEM: live6ix's pinned certificate, the update signing key, any other.
check "PEM certificate or key" '-----BEGIN [A-Z0-9 ]*(CERTIFICATE|PRIVATE KEY|PUBLIC KEY)-----'
# Invites: Discord's, and live6ix's (26 characters of base32 with at least one digit), unless it
# starts like the tests' fake ids (abcdefghij).
check "invite" '(?i)discord(app)?\.(gg|com/invite)/|\b(?!abcdefgh)(?=[a-z2-7]*[2-7])(?=[a-z2-7]*[a-z])[a-z2-7]{26}\b'
# Tokens of the services live6ix used, and the common key formats.
check "token" '\bgh[pousr]_[A-Za-z0-9]{36}\b|\bgithub_pat_[A-Za-z0-9_]{20,}|\b[MN][A-Za-z0-9_-]{23,25}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,}|discord(app)?\.com/api/webhooks/|\bxox[abprs]-[A-Za-z0-9-]{10,}|\bAKIA[0-9A-Z]{16}\b|\bsk-(ant-)?[A-Za-z0-9_-]{20,}|(?i)authorization:\s*bot\s+[A-Za-z0-9]'
# Discord ids: a quoted snowflake, unless it is one of the tests' fakes: a run of consecutive digits
# or one digit repeated.
while IFS= read -r line; do
  id=$(grep -oP '["'"'"']\K[0-9]{17,20}(?=["'"'"'])' <<<"${line#*:*:}" | head -1)
  run="12345678901234567890123456789"
  if [ -n "$id" ] && [[ "$run" != *"$id"* ]] && [ -n "${id//${id:0:1}/}" ]; then echo "$line: Discord id"; hits=$((hits + 1)); fi
done < <(printf '%s\0' "${files[@]}" | xargs -0 grep -nIP '["'"'"'][0-9]{17,20}["'"'"']' 2>/dev/null | cut -c1-200)
# live6ix's update public key and its pinned certificate's SHA-256 fingerprint, as 64 hex digits.
# Only their own SHA-256 is kept here, so this file doesn't carry them.
known="e4ec1e0addb31fb772b23538372800933c38fd6035f2e47c7ff7fe8a999f2893 63b297ab7cdbbe7cd073bdcc7b107de844887839a2b0b245d0b5a5572a0384b9"
while IFS= read -r hex; do
  sum=$(printf %s "${hex,,}" | sha256sum | cut -d' ' -f1)
  if [[ " $known " == *" $sum "* ]]; then
    printf '%s\0' "${files[@]}" | xargs -0 grep -nIi -- "$hex" | cut -d: -f1,2 | sed 's/$/: live6ix key or certificate fingerprint/'
    hits=$((hits + 1))
  fi
done < <(printf '%s\0' "${files[@]}" | xargs -0 cat 2>/dev/null | tr -d ':' | grep -aoiE '\b[0-9a-f]{64}\b' | sort -u)

if [ "$hits" -gt 0 ]; then
  echo "scan: $hits hit(s)"
  exit 1
fi
echo "scan: clean (${#files[@]} files)"

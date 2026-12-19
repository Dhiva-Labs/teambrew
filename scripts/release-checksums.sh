#!/usr/bin/env bash
# Checksums and signatures for a release (plan, 9.7): every binary, package
# and image comes with a checksum file, signed with the offline release key.
#
#   scripts/release-checksums.sh <folder>                    # SHA256SUMS only (CI)
#   scripts/release-checksums.sh <folder> --key <key.pem> --version 1.2.3 \
#       [--notes-url <https url>] [--security] [--published-at <time>]
#
# The time (default: now) is signed with the rest: an install refuses a
# file signed before the newest one it has already seen.
#
# Writes into <folder>:
#   SHA256SUMS              sha256sum of every other file in the folder
#   SHA256SUMS.sig          (with --key) Ed25519 signature of SHA256SUMS, 64 raw bytes
#   crewline-release.json   (with --key) the update check's signed file
#
# CI runs it without --key: the release key never leaves the owner's
# offline machine. The owner downloads the draft release's files, runs this
# with --key there, and uploads the two signed files (docs/RELEASING.md).
#
# Anyone can check a download with the published public key:
#   sha256sum -c --ignore-missing SHA256SUMS
#   openssl pkeyutl -verify -pubin -inkey crewline-release.pub.pem -rawin \
#       -in SHA256SUMS -sigfile SHA256SUMS.sig
set -euo pipefail

usage() { sed -n '2,20p' "$0" >&2; exit 2; }
dir=${1:-}; [ -n "$dir" ] && [ -d "$dir" ] || usage
shift
key='' version='' notes='' security=false published=''
while [ $# -gt 0 ]; do
  case "$1" in
    --key) key=${2:?}; shift 2 ;;
    --version) version=${2:?}; shift 2 ;;
    --notes-url) notes=${2:?}; shift 2 ;;
    --security) security=true; shift ;;
    --published-at) published=${2:?}; shift 2 ;;
    *) usage ;;
  esac
done

if [ -n "$key" ]; then
  [ -r "$key" ] || { echo "release-checksums: cannot read $key" >&2; exit 1; }
  key=$(cd "$(dirname "$key")" && pwd)/$(basename "$key")
fi
# Signed files must parse exactly as written, so the inputs are checked
# before anything is written.
if [ -n "$key" ]; then
  [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] \
    || { echo "release-checksums: --version must look like 1.2.3 or 1.2.3-rc.1" >&2; exit 1; }
  notes=${notes:-https://github.com/Dhiva-Labs/crewline/releases/tag/v$version}
  # The app shows links only under this project's GitHub releases, as plain
  # path segments (update.rs, notes_url_ok): no query, no escapes, no . or ..
  if ! [[ $notes =~ ^https://github\.com/Dhiva-Labs/crewline/releases(/[A-Za-z0-9._+-]+)*$ ]] \
    || [[ "$notes/" == */./* || "$notes/" == */../* ]]; then
    echo "release-checksums: --notes-url must be under https://github.com/Dhiva-Labs/crewline/releases/" >&2
    exit 1
  fi
  # The app orders release files by this time, so it must parse (RFC 3339).
  published=${published:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}
  [[ $published =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?(Z|[+-][0-9]{2}:[0-9]{2})$ ]] \
    || { echo "release-checksums: --published-at must be an RFC 3339 time like 2027-03-01T10:00:00Z" >&2; exit 1; }
fi

cd "$dir"
# Every regular file except what this script writes, in a fixed order.
files=$(find . -maxdepth 1 -type f ! -name 'SHA256SUMS*' ! -name 'crewline-release.json' ! -name '.*' \
  -printf '%f\n' | LC_ALL=C sort)
[ -n "$files" ] || { echo "release-checksums: no files in $dir" >&2; exit 1; }
printf '%s\n' "$files" | xargs -d '\n' sha256sum -- > SHA256SUMS.tmp
mv SHA256SUMS.tmp SHA256SUMS
echo "Wrote SHA256SUMS ($(wc -l < SHA256SUMS) files)"

[ -n "$key" ] || exit 0

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
openssl pkey -in "$key" -pubout -out "$work/pub.pem"

hex() { od -An -v -tx1 "$1" | tr -d ' \n'; }

# 1. SHA256SUMS.sig: the raw signature of the file, for openssl to check.
openssl pkeyutl -sign -rawin -inkey "$key" -in SHA256SUMS -out SHA256SUMS.sig
openssl pkeyutl -verify -pubin -inkey "$work/pub.pem" -rawin -in SHA256SUMS -sigfile SHA256SUMS.sig >/dev/null

# 2. crewline-release.json: the payload's bytes, signed after a fixed
#    context line, so this signature can't pass for one on SHA256SUMS.
payload="{\"kind\":\"crewline-release\",\"version\":\"$version\",\"published_at\":\"$published\",\"notes_url\":\"$notes\",\"security\":$security}"
{ printf 'crewline release metadata v1\n'; printf '%s' "$payload"; } > "$work/tosign"
openssl pkeyutl -sign -rawin -inkey "$key" -in "$work/tosign" -out "$work/sig"
openssl pkeyutl -verify -pubin -inkey "$work/pub.pem" -rawin -in "$work/tosign" -sigfile "$work/sig" >/dev/null
sig=$(hex "$work/sig")
[ ${#sig} -eq 128 ] || { echo "release-checksums: unexpected signature length" >&2; exit 1; }
printf '{"payload":"%s","signature":"%s"}\n' "${payload//\"/\\\"}" "$sig" > crewline-release.json
echo "Wrote SHA256SUMS.sig and crewline-release.json for Crewline $version (public key $(hex <(openssl pkey -in "$key" -pubout -outform DER) | tail -c 64))"

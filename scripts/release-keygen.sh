#!/usr/bin/env bash
# Makes Crewline's release signing key (plan, 9.7): an Ed25519 key kept
# offline, separate from the Android and Store keys. Run it once, on an
# offline machine, and keep the private key there and on an offline backup.
#
#   scripts/release-keygen.sh <folder>
#
# Writes <folder>/crewline-release.key (private, PEM, mode 600) and
# <folder>/crewline-release.pub.pem, and prints the public key as 64 hex
# characters: paste them into crates/core/src/features/release_ops/release_key.rs
# as RELEASE_PUBLIC_KEY_HEX = Some("..."), and publish the .pub.pem with the
# docs so people can check SHA256SUMS.sig themselves. docs/RELEASING.md has
# the whole routine. Needs OpenSSL 1.1.1 or newer.
set -euo pipefail

out=${1:?usage: release-keygen.sh <folder>}
key="$out/crewline-release.key"
pub="$out/crewline-release.pub.pem"
if [ -e "$key" ]; then
  echo "release-keygen: $key exists; refusing to overwrite a release key" >&2
  exit 1
fi
mkdir -p "$out"
chmod 700 "$out"
umask 077
openssl genpkey -algorithm ed25519 -out "$key"
chmod 600 "$key"
openssl pkey -in "$key" -pubout -out "$pub"
# The raw public key is the last 32 bytes of its DER form.
hex=$(openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n')
[ ${#hex} -eq 64 ] || { echo "release-keygen: could not read the public key" >&2; exit 1; }
echo "$hex" > "$out/crewline-release.pub.hex"
echo "Private key: $key (keep it offline; back it up offline)"
echo "Public key:  $pub"
echo "Public key, hex, for release_key.rs:"
echo "$hex"

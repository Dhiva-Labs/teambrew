#!/usr/bin/env bash
# Builds the UI and the static teambrew binary for this machine's
# architecture (musl, bundled SQLite), then copies it where the desktop
# package expects it. Spike 3: docs/spikes/3-static-sqlite.md.
set -euo pipefail
cd "$(dirname "$0")/.."

arch=$(uname -m)            # x86_64 | aarch64
target="${arch}-unknown-linux-musl"
var=${target//-/_}

if command -v musl-gcc >/dev/null 2>&1 || command -v "${arch}-linux-musl-gcc" >/dev/null 2>&1; then
  echo "Using the musl C compiler for SQLite."
else
  # No musl toolchain here: compile SQLite with the system gcc, avoiding the
  # glibc-only symbols (fortify wrappers, C23 strtol, the *64 file calls).
  # CI installs musl-tools instead.
  echo "No musl-gcc: compiling SQLite with gcc and musl-safe flags."
  export "CC_${var}=gcc"
  export "CFLAGS_${var}=-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=0 -std=gnu17 -fno-stack-protector -DSQLITE_DISABLE_LFS"
fi

if [ "${SKIP_UI:-0}" != 1 ]; then
  npm --prefix ui ci --no-audit --no-fund
  npm --prefix ui run build
fi
# The old CREWLINE_ names of these variables still work.
for v in GOOGLE_CLIENT_ID GOOGLE_CLIENT_SECRET GOOGLE_CLIENT_JSON; do
  old="CREWLINE_$v" new="TEAMBREW_$v"
  if [ -z "${!new:-}" ] && [ -n "${!old:-}" ]; then export "$new=${!old}"; fi
done
# A bundled Google client (docs/GOOGLE.md): TEAMBREW_GOOGLE_CLIENT_ID and
# TEAMBREW_GOOGLE_CLIENT_SECRET in the environment are compiled in, and
# TEAMBREW_GOOGLE_CLIENT_JSON (the path of Google's downloaded client file)
# is copied beside the binary for the desktop package. Neither is printed.
if [ -n "${TEAMBREW_GOOGLE_CLIENT_ID:-}" ]; then
  echo "Embedding the Google client from the environment."
fi
cargo build --release --locked --target "$target" -p teambrew
bin="target/${target}/release/teambrew"
file "$bin" | grep -q "static" || { echo "not a static binary: $(file "$bin")"; exit 1; }
mkdir -p desktop/resources
cp "$bin" desktop/resources/teambrew
if [ -n "${TEAMBREW_GOOGLE_CLIENT_JSON:-}" ]; then
  grep -q '"installed"' "$TEAMBREW_GOOGLE_CLIENT_JSON" || { echo "TEAMBREW_GOOGLE_CLIENT_JSON is not a Desktop app client file"; exit 1; }
  install -m 0644 "$TEAMBREW_GOOGLE_CLIENT_JSON" desktop/resources/google-client.json
  echo "Copied the Google client file to desktop/resources/google-client.json"
else
  rm -f desktop/resources/google-client.json
fi
echo "Built $bin ($(du -h "$bin" | cut -f1)), copied to desktop/resources/teambrew"
"$bin" --version

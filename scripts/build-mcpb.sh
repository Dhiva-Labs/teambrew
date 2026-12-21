#!/usr/bin/env bash
# Builds the Claude Desktop extension (.mcpb) binary bundle around the static
# teambrew binary (desktop/resources/teambrew, built by scripts/build-static.sh).
# The manifest is the binary's own (`teambrew mcpb-manifest`), checked with
# `npx -y @anthropic-ai/mcpb validate` and packed with `mcpb pack`; the build
# fails if that can't run, so an unvalidated bundle is never written.
#
# Supported platform: Linux x86_64 now. macOS and Windows builds are not built
# yet; when those binaries exist, pack each with its matching platform entry.
#
# Usage:
#   ./scripts/build-mcpb.sh [--binary PATH] [--out PATH]
set -euo pipefail
cd "$(dirname "$0")/.."

BINARY="desktop/resources/teambrew"
OUT=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --binary) BINARY="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    -h|--help)
      echo "Usage: $0 [--binary PATH] [--out PATH]"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

if [ ! -f "$BINARY" ]; then
  if [ "$BINARY" = "desktop/resources/teambrew" ]; then
    echo "No $BINARY yet: building the static binary first." >&2
    CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" ./scripts/build-static.sh
  fi
  if [ ! -f "$BINARY" ]; then
    echo "Missing binary: $BINARY (pass --binary PATH)." >&2
    exit 1
  fi
fi

ICON="packaging/icons/128x128.png"
if [ ! -f "$ICON" ]; then
  echo "Missing icon: $ICON" >&2
  exit 1
fi

VERSION=$(python3 -c '
import re
text = open("Cargo.toml", encoding="utf-8").read()
m = re.search(r"(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*\"([^\"]+)\"", text)
assert m, "version not found in Cargo.toml"
print(m.group(1))
')

ARCH=$(uname -m)
if [ -z "$OUT" ]; then
  mkdir -p dist
  OUT="dist/teambrew-${VERSION}-linux-${ARCH}.mcpb"
else
  mkdir -p "$(dirname "$OUT")"
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/server"
cp "$BINARY" "$WORK/server/teambrew"
chmod 0755 "$WORK/server/teambrew"
cp "$ICON" "$WORK/icon.png"

# The manifest comes from the binary itself (features/ai/mcpb.rs), the same
# one the app's download builds, so there is one copy to keep right.
"$BINARY" mcpb-manifest > "$WORK/manifest.json"
GOT=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$WORK/manifest.json")
if [ "$GOT" != "$VERSION" ]; then
  echo "The binary is version $GOT but Cargo.toml says $VERSION; rebuild it first." >&2
  exit 1
fi

# The manifest must pass the official MCPB validator; no validator, no bundle.
if ! command -v npx >/dev/null 2>&1; then
  echo "npx is required to validate the manifest (npx -y @anthropic-ai/mcpb validate)." >&2
  exit 1
fi
npx -y @anthropic-ai/mcpb validate "$WORK/manifest.json"

npx -y @anthropic-ai/mcpb pack "$WORK" "$OUT"

# Verify archive integrity, required manifest fields, permissions, and no embedded token.
python3 - "$OUT" <<'PY'
import json
import sys
import zipfile

out = sys.argv[1]
with zipfile.ZipFile(out, "r") as zf:
    bad = zf.testzip()
    assert bad is None, f"corrupt zip entry: {bad}"
    names = set(zf.namelist())
    assert {"manifest.json", "icon.png", "server/teambrew"}.issubset(names), names
    raw_manifest = zf.read("manifest.json").decode("utf-8")
    assert "crw_" not in raw_manifest, "bundle manifest must never embed a token"
    m = json.loads(raw_manifest)
    assert m["manifest_version"] == "0.3"
    assert m["server"]["type"] == "binary"
    assert m["server"]["entry_point"] == "server/teambrew"
    assert m["server"]["mcp_config"]["env"]["TEAMBREW_TOKEN"] == "${user_config.teambrew_token}"
    assert m["user_config"]["teambrew_token"]["sensitive"] is True
    assert m["user_config"]["data_dir"]["type"] == "directory"
    assert len(m["tools"]) >= 15
    for t in m["tools"]:
        assert set(t) == {"name", "description"}, f"tool entries hold only name and description: {t}"
    info = zf.getinfo("server/teambrew")
    mode = (info.external_attr >> 16) & 0o777
    assert mode & 0o111, f"server/teambrew is not executable: {oct(mode)}"
print(f"Verified {out} ({len(m['tools'])} tools, manifest_version {m['manifest_version']})")
PY

npx -y @anthropic-ai/mcpb info "$OUT"
echo "Built $OUT ($(du -h "$OUT" | cut -f1))"

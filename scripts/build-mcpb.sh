#!/usr/bin/env bash
# Builds the Claude Desktop extension (.mcpb) binary bundle around the static
# crewline binary (desktop/resources/crewline, built by scripts/build-static.sh).
#
# Supported platform: Linux x86_64 now. macOS and Windows builds are not built
# yet; when those binaries exist, pack each with its matching platform entry.
#
# Usage:
#   ./scripts/build-mcpb.sh [--binary PATH] [--out PATH]
set -euo pipefail
cd "$(dirname "$0")/.."

BINARY="desktop/resources/crewline"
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
  echo "Missing binary: $BINARY" >&2
  echo "Run ./scripts/build-static.sh first, or pass --binary PATH." >&2
  exit 1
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
  OUT="dist/crewline-${VERSION}-linux-${ARCH}.mcpb"
else
  mkdir -p "$(dirname "$OUT")"
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/server"
cp "$BINARY" "$WORK/server/crewline"
chmod 0755 "$WORK/server/crewline"
cp "$ICON" "$WORK/icon.png"

python3 - "$VERSION" "$WORK/manifest.json" <<'PY'
import json
import re
import sys

version = sys.argv[1]
out_path = sys.argv[2]

src = open("crates/core/src/features/ai/tools.rs", encoding="utf-8").read()
# Extract every ToolDef literal from definitions() so the bundle stays in sync
# with features/ai/tools.rs.
pattern = re.compile(
    r'ToolDef\s*\{\s*'
    r'name:\s*"([^"]+)",\s*'
    r'title:\s*"([^"]+)",\s*'
    r'description:\s*"((?:[^"\\]|\\.)*)",\s*'
    r'read_only:\s*(true|false),\s*'
    r'destructive:\s*(true|false),\s*'
    r'idempotent:\s*(true|false),',
    re.S,
)
tools = []
for m in pattern.finditer(src):
    name, title, desc, ro, dest, idem = m.groups()
    desc = json.loads(f'"{desc}"')
    tools.append({
        "name": name,
        "description": desc,
        "annotations": {
            "title": title,
            "readOnlyHint": ro == "true",
            "destructiveHint": dest == "true",
            "idempotentHint": idem == "true",
            "openWorldHint": False,
        },
    })

assert len(tools) >= 15, f"expected Crewline MCP tools from tools.rs, found {len(tools)}"

manifest = {
    "manifest_version": "0.3",
    "name": "crewline",
    "display_name": "Crewline",
    "version": version,
    "description": "Connect Claude Desktop to your local Crewline project plan over stdio.",
    "long_description": (
        "Read and update projects, tasks, timelines, workload, comments, and history "
        "in your local Crewline workspace. Every change is logged with an AI badge "
        "and can be undone from History."
    ),
    "author": {
        "name": "Dhiva Labs",
        "url": "https://github.com/Dhiva-Labs/crewline",
    },
    "repository": {
        "type": "git",
        "url": "https://github.com/Dhiva-Labs/crewline",
    },
    "icon": "icon.png",
    "server": {
        "type": "binary",
        "entry_point": "server/crewline",
        "mcp_config": {
            "command": "${__dirname}/server/crewline",
            "args": ["mcp", "--data-dir", "${user_config.data_dir}"],
            "env": {
                "CREWLINE_TOKEN": "${user_config.crewline_token}",
            },
        },
    },
    "tools": tools,
    "tools_generated": False,
    "user_config": {
        "crewline_token": {
            "type": "string",
            "title": "Crewline API token",
            "description": (
                "A stdio token from Crewline (Settings -> Connect Claude). "
                "Stored in your OS keychain and passed to crewline mcp as CREWLINE_TOKEN."
            ),
            "sensitive": True,
            "required": True,
        },
        "data_dir": {
            "type": "directory",
            "title": "Crewline data folder",
            "description": "Folder where Crewline stores your local workspace.",
            "default": "${HOME}/.local/share/crewline",
            "required": True,
        },
    },
    "compatibility": {
        "platforms": ["linux"],
    },
    "keywords": ["project-management", "tasks", "planning", "timeline", "crewline"],
}

with open(out_path, "w", encoding="utf-8") as f:
    json.dump(manifest, f, indent=2)
    f.write("\n")
PY

if command -v mcpb >/dev/null 2>&1; then
  mcpb validate "$WORK/manifest.json"
  mcpb pack "$WORK" "$OUT"
else
  # Pack as a standard ZIP preserving executable mode on server/crewline.
  python3 - "$WORK" "$OUT" <<'PY'
import os
import sys
import zipfile

work, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(out, "w", compression=zipfile.ZIP_DEFLATED) as zf:
    for rel, mode in [
        ("manifest.json", 0o100644),
        ("icon.png", 0o100644),
        ("server/crewline", 0o100755),
    ]:
        full = os.path.join(work, rel)
        zi = zipfile.ZipInfo(rel)
        zi.create_system = 3  # Unix
        zi.external_attr = mode << 16
        with open(full, "rb") as f:
            zf.writestr(zi, f.read())
PY
fi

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
    assert {"manifest.json", "icon.png", "server/crewline"}.issubset(names), names
    raw_manifest = zf.read("manifest.json").decode("utf-8")
    assert "crw_" not in raw_manifest, "bundle manifest must never embed a token"
    m = json.loads(raw_manifest)
    assert m["manifest_version"] == "0.3"
    assert m["server"]["type"] == "binary"
    assert m["server"]["entry_point"] == "server/crewline"
    assert m["server"]["mcp_config"]["env"]["CREWLINE_TOKEN"] == "${user_config.crewline_token}"
    assert m["user_config"]["crewline_token"]["sensitive"] is True
    assert m["user_config"]["data_dir"]["type"] == "directory"
    assert len(m["tools"]) >= 15
    info = zf.getinfo("server/crewline")
    mode = (info.external_attr >> 16) & 0o777
    assert mode & 0o111, f"server/crewline is not executable: {oct(mode)}"
print(f"Verified {out} ({len(m['tools'])} tools, manifest_version {m['manifest_version']})")
PY

echo "Built $OUT ($(du -h "$OUT" | cut -f1))"

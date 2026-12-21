#!/usr/bin/env bash
# Prepares the Claude Code plugin and its marketplace for publishing:
# stamps the workspace version from Cargo.toml into plugin.json, copies the
# plugin into packaging/claude/marketplace/plugins/teambrew (that folder is
# what the public marketplace repo holds), then checks both with
# scripts/check-claude-plugin.py and, when the claude CLI is on PATH,
# `claude plugin validate --strict` (read-only; nothing is installed).
#
# Usage:
#   ./scripts/build-claude-plugin.sh
set -euo pipefail
cd "$(dirname "$0")/.."

PLUGIN="packaging/claude/plugin"
MARKET="packaging/claude/marketplace"

VERSION=$(python3 -c '
import re
text = open("Cargo.toml", encoding="utf-8").read()
m = re.search(r"(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*\"([^\"]+)\"", text)
assert m, "version not found in Cargo.toml"
print(m.group(1))
')

python3 - "$PLUGIN/.claude-plugin/plugin.json" "$VERSION" <<'PY'
import json, sys
path, version = sys.argv[1], sys.argv[2]
with open(path, encoding="utf-8") as f:
    d = json.load(f)
if d.get("version") != version:
    d["version"] = version
    with open(path, "w", encoding="utf-8") as f:
        json.dump(d, f, indent=2)
        f.write("\n")
    print(f"plugin.json version set to {version}")
PY

rm -rf "$MARKET/plugins"
mkdir -p "$MARKET/plugins"
cp -R "$PLUGIN" "$MARKET/plugins/teambrew"

python3 scripts/check-claude-plugin.py

if command -v claude >/dev/null 2>&1; then
  claude plugin validate --strict "$PLUGIN"
  claude plugin validate --strict "$MARKET"
else
  echo "claude is not on PATH: skipped claude plugin validate (the offline check passed)."
fi
echo "Plugin $VERSION ready in $MARKET"

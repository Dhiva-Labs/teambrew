#!/usr/bin/env python3
"""Offline check of the Claude Code plugin and marketplace in packaging/claude.

Checks what the documented schema asks for, for CI and for machines without
the claude CLI (which runs `claude plugin validate` on top of this):
- every JSON file parses;
- plugin.json has a kebab-case name, a version that matches Cargo.toml and
  author.name; each userConfig option has only the allowed keys;
- every ${user_config.X} reference is declared;
- every SKILL.md has front matter with name (its folder's) and a description,
  together with when_to_use at most 1,536 characters, and names only tools
  that exist in crates/core/src/features/ai/tools.rs;
- the marketplace's relative sources exist and contain no "..";
- no file holds a token (crw_) or an AI co-author line.
"""

import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
PLUGIN = ROOT / "packaging/claude/plugin"
MARKET = ROOT / "packaging/claude/marketplace"
TOOLS_RS = ROOT / "crates/core/src/features/ai/tools.rs"

USER_CONFIG_KEYS = {"type", "title", "description", "required", "default", "options", "multiple", "sensitive", "min", "max"}
USER_CONFIG_TYPES = {"string", "number", "boolean", "directory", "file"}
KEBAB = re.compile(r"^[a-z0-9]+(-[a-z0-9]+)*$")

problems = []


def fail(msg):
    problems.append(msg)


def load(path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        fail(f"{path.relative_to(ROOT)}: {e}")
        return None


def cargo_version():
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    m = re.search(r'(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"', text)
    return m.group(1) if m else None


def tool_names():
    text = TOOLS_RS.read_text(encoding="utf-8")
    body = text.split("pub fn definitions()", 1)[1].split("pub fn list_json", 1)[0]
    return set(re.findall(r'name: "([a-z_]+)"', body))


def front_matter(text):
    if not text.startswith("---\n"):
        return None
    end = text.find("\n---\n", 4)
    if end < 0:
        return None
    fields = {}
    for line in text[4:end].splitlines():
        if ":" in line and not line.startswith(" "):
            k, v = line.split(":", 1)
            fields[k.strip()] = v.strip()
    return fields, text[end + 5:]


def check_plugin(plugin, label):
    manifest = load(plugin / ".claude-plugin/plugin.json")
    if manifest is None:
        return
    name = manifest.get("name", "")
    if not KEBAB.match(name) or re.match(r"^(claude|anthropic)", name):
        fail(f"{label}: plugin name {name!r} is not an allowed kebab-case name")
    if manifest.get("version") != cargo_version():
        fail(f"{label}: plugin.json version {manifest.get('version')!r} is not Cargo.toml's {cargo_version()!r} (run scripts/build-claude-plugin.sh)")
    if not (manifest.get("author") or {}).get("name"):
        fail(f"{label}: plugin.json needs author.name")
    declared = manifest.get("userConfig") or {}
    for key, opt in declared.items():
        if not re.match(r"^[A-Za-z_][A-Za-z0-9_]*$", key):
            fail(f"{label}: userConfig key {key!r} is not an identifier")
        extra = set(opt) - USER_CONFIG_KEYS
        if extra:
            fail(f"{label}: userConfig.{key} has unknown keys {sorted(extra)}")
        for need in ("type", "title", "description"):
            if need not in opt:
                fail(f"{label}: userConfig.{key} needs {need}")
        if opt.get("type") not in USER_CONFIG_TYPES:
            fail(f"{label}: userConfig.{key} has type {opt.get('type')!r}")
    mcp = load(plugin / ".mcp.json")
    if mcp is not None:
        servers = mcp.get("mcpServers")
        if not isinstance(servers, dict) or not servers:
            fail(f"{label}: .mcp.json needs an mcpServers map")
    for path in plugin.rglob("*"):
        if path.is_file() and path.suffix in {".json", ".md"}:
            text = path.read_text(encoding="utf-8")
            if path.suffix == ".json":
                load(path)
            for ref in re.findall(r"\$\{user_config\.([A-Za-z0-9_]+)\}", text):
                if ref not in declared:
                    fail(f"{path.relative_to(ROOT)}: ${{user_config.{ref}}} is not declared in userConfig")
    tools = tool_names()
    skills = sorted((plugin / "skills").glob("*/SKILL.md"))
    if len(skills) != 5:
        fail(f"{label}: expected 5 skills, found {len(skills)}")
    for skill in skills:
        rel = skill.relative_to(ROOT)
        parsed = front_matter(skill.read_text(encoding="utf-8"))
        if parsed is None:
            fail(f"{rel}: needs front matter between --- lines")
            continue
        fields, body = parsed
        if fields.get("name") != skill.parent.name:
            fail(f"{rel}: name must be {skill.parent.name!r}")
        desc = fields.get("description", "")
        if not desc:
            fail(f"{rel}: needs a description")
        if len(desc) + len(fields.get("when_to_use", "")) > 1536:
            fail(f"{rel}: description and when_to_use are over 1,536 characters")
        for used in set(re.findall(r"`([a-z]+(?:_[a-z]+)+)`", body)):
            if used not in tools and used not in {"confirm_id", "next_cursor", "needs_confirmation", "planned_start", "planned_end", "estimate_hours", "shift_days", "shift_deadlines", "shift_deadline", "starts_after", "due_before", "waits_on"}:
                fail(f"{rel}: names `{used}`, which is not a Teambrew tool")


def check_market():
    m = load(MARKET / ".claude-plugin/marketplace.json")
    if m is None:
        return
    if not KEBAB.match(m.get("name", "")):
        fail("marketplace.json: name must be kebab-case")
    if not (m.get("owner") or {}).get("name"):
        fail("marketplace.json: needs owner.name")
    for p in m.get("plugins", []):
        src = p.get("source")
        if isinstance(src, str):
            if ".." in src or not src.startswith("./"):
                fail(f"marketplace.json: source {src!r} must be ./ inside the marketplace")
            target = MARKET / src
            if target.exists():
                check_plugin(target, f"marketplace {p.get('name')}")
            elif src != "./plugins/teambrew":
                fail(f"marketplace.json: source {src!r} does not exist")


def check_secrets():
    co = "Co-" + "Authored-By"
    for base in (PLUGIN, MARKET):
        for path in base.rglob("*"):
            if path.is_file() and path.suffix != ".png":
                text = path.read_text(encoding="utf-8", errors="replace")
                if re.search(r"crw_[0-9a-f]{8}", text):
                    fail(f"{path.relative_to(ROOT)}: holds what looks like a Teambrew token")
                if co in text:
                    fail(f"{path.relative_to(ROOT)}: holds a co-author line")


check_plugin(PLUGIN, "plugin")
check_market()
check_secrets()
if problems:
    for p in problems:
        print(f"check-claude-plugin: {p}", file=sys.stderr)
    sys.exit(1)
print("check-claude-plugin: plugin and marketplace look right")

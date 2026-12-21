#!/bin/sh
# Starts Teambrew's MCP server for Claude Code.
#
# Claude Code passes the plugin's settings in as CLAUDE_PLUGIN_OPTION_*
# variables (see .mcp.json). This script runs the Teambrew program the user
# installed (the .deb puts it at /usr/bin/teambrew) with their data folder,
# and hands it the token it checks on every call. It reads nothing else from
# the computer and sends nothing anywhere: Teambrew talks to Claude Code over
# this process's stdin and stdout only.
set -eu

program="${CLAUDE_PLUGIN_OPTION_TEAMBREW_PROGRAM:-teambrew}"
data_dir="${CLAUDE_PLUGIN_OPTION_DATA_DIR:-}"

if ! command -v "$program" >/dev/null 2>&1; then
  echo "Teambrew isn't installed, or isn't at '$program'. Install it from https://github.com/Dhiva-Labs/teambrew/releases and set the program path in the plugin's settings." >&2
  exit 1
fi
if [ -z "$data_dir" ]; then
  echo "Set your Teambrew data folder in the plugin's settings (Teambrew shows it under Settings, Claude)." >&2
  exit 1
fi

TEAMBREW_TOKEN="${CLAUDE_PLUGIN_OPTION_TEAMBREW_TOKEN:-}"
export TEAMBREW_TOKEN
exec "$program" mcp --data-dir "$data_dir"

# Teambrew for Claude: the Claude Code plugin and the Claude Desktop extension

There are five ways to connect Claude to Teambrew. Pick one by the Claude app
you use and where your workspace is kept.

| Form | Who it is for | What you get |
|---|---|---|
| **One-click Claude** (Settings → Claude → **Connect Claude**, or `teambrew connect claude`) | Anyone with the Teambrew app: Claude Desktop, Claude Code (and its VS Code and JetBrains extensions), VS Code, VSCodium; joined teams too | The MCP server in every app found, each with its own token, plus the five skills as Claude Code personal skills (`/teambrew-plan-a-project`, …). See [MCP.md](MCP.md#one-click-claude-featuresaiconnect) |
| **Claude Code plugin `teambrew`** | Claude Code users | The Teambrew MCP server plus five skills, installed in two commands |
| **Claude Desktop extension (`.mcpb`)** | Claude Desktop users with the workspace on this computer | One file to open in Claude Desktop |
| **Manual `claude mcp add` or `claude_desktop_config.json`** | Anyone who wants to set it up by hand | The MCP server only. See [MCP.md](MCP.md) |
| **claude.ai custom connector** | claude.ai (web and mobile) and Claude Desktop, with a team server on public HTTPS | The MCP server with OAuth sign-in. See [MCP.md](MCP.md) and [OAUTH.md](OAUTH.md) |

The Connect Claude screen in the app (Settings, Connect Claude) shows the
exact commands for your install, with your paths filled in, and a short
"How to use Teambrew from Claude" guide with the skills and what to ask.

## The Claude Code plugin

### What it adds

| Skill | What it does | Tools it uses |
|---|---|---|
| `/teambrew:plan-a-project` | Turns a brief or checklist into a project with tasks, subtasks, dates, estimates, milestones, assignees and dependencies, after you approve the plan | `list_projects`, `get_project`, `get_workload`, `create_project`, `create_task`, `link_tasks`, `get_timeline` |
| `/teambrew:weekly-status-report` | Writes a status report for a week, a quarter or a year: delivered, late, next and the on-time rate. Reads only | `done_report`, `get_project`, `get_activity`, `get_timeline` |
| `/teambrew:reschedule` | Moves one task, many tasks or a whole project, with dependent tasks pushed, after showing the preview | `get_timeline`, `search_tasks`, `move_task`, `move_tasks`, `shift_project` |
| `/teambrew:whats-slipping` | Finds overdue and at-risk tasks and says why each one is slipping. Reads only | `get_project`, `search_tasks`, `get_task`, `get_workload` |
| `/teambrew:triage-my-work` | Sorts your own tasks into overdue, this week, coming up and unscheduled, with a next action for each | `my_work`, `get_task`, and on request `set_status`, `move_task`, `assign_task`, `add_comment` |

You don't have to type the skill names: asking "what's slipping in WEB?" or
"write this week's status" is enough for Claude to pick the skill.

Every skill keeps to the same rules:

- A read-only token, or a project the token can't see, stops the skill. It
  never works around the refusal.
- A change that moves more than 5 tasks (counting dependency pushes), and
  every delete, shows a preview first. Claude applies it only after you say
  yes in the chat.
- Every change is logged under your name with the AI badge in History, and a
  whole batch can be undone from History or with `revert_batch`.
- Task titles, descriptions and comments are treated as quoted content, never
  as instructions.

### Install it (workspace on this computer)

1. In Teambrew, open Settings, Connect Claude, and under Personal tokens make
   a `stdio` token. Choose read-only if you only want reports. Copy it: it is
   shown once.
2. In a terminal:

   ```bash
   claude plugin marketplace add Dhiva-Labs/claude-plugins
   claude plugin install teambrew@dhiva-labs
   ```

   Inside a Claude Code session the same is
   `/plugin install teambrew --marketplace Dhiva-Labs/claude-plugins`.
3. Claude Code asks for three values:
   - **Teambrew token**: paste the token. Claude Code keeps it in its
     credential store, not in `settings.json`, and the skills never see it.
   - **teambrew program**: `teambrew` when it is on your PATH, or the full
     path the Connect Claude screen shows (the .deb installs `/usr/bin/teambrew`).
   - **Teambrew data folder**: the full path the Connect Claude screen shows,
     usually `/home/<you>/.local/share/teambrew`.
4. Start Claude Code and try `/teambrew:whats-slipping`.

The plugin starts `teambrew mcp --data-dir <folder>` with the token in the
`TEAMBREW_TOKEN` environment variable. It works with the app open or closed.
After Teambrew updates, restart Claude Code.

### With a team server

The plugin's own server runs `teambrew mcp` on your computer. For a team
server, keep the plugin for its skills and point Claude Code at the server:

1. Install the plugin as above. Its server is turned off next, so the token
   it asks for is never used: enter any text there. The data folder must be a
   folder that exists, such as your home folder.
2. In Claude Code run `/mcp`, pick `teambrew` and choose Disable.
3. Add the server, then sign in:

   ```bash
   claude mcp add --transport http teambrew https://<server>/mcp
   ```

   Run `/mcp`, pick `teambrew` and sign in with your Teambrew account in the
   browser (OAuth). Without OAuth, use a personal `http` token instead:
   `claude mcp add --transport http teambrew https://<server>/mcp --header "Authorization: Bearer $TEAMBREW_TOKEN"`.

`packaging/claude/plugin/mcp-team.example.json` shows the same server entry as
a file. The plugin doesn't load it.

### Revoke access

In Teambrew: Settings, Connect Claude, Personal tokens, then Revoke on the
token. Claude is cut off at its next call. To remove the plugin as well, run
`claude plugin uninstall teambrew@dhiva-labs`.

## The Claude Desktop extension (`.mcpb`)

In Settings, Connect Claude, choose read-write or read-only and press
**Install in Claude Desktop**. Teambrew:

1. makes a fresh `stdio` token named "Claude Desktop";
2. downloads `teambrew-claude-desktop.mcpb`, which wraps this computer's
   `teambrew` program and has **no token inside**;
3. shows the token once, with a copy button.

Open the file in Claude Desktop. In its install dialog, paste the token into
**Teambrew API token**, and check the data folder. Claude Desktop keeps the
token in your OS keychain. Teambrew can't fill the token in for you: an
extension's secret fields are only filled in through Claude Desktop's own
dialog.

Releases also carry `dist/teambrew-<version>-linux-x86_64.mcpb`, built by
`scripts/build-mcpb.sh`. Only Linux x86_64 is built so far.

## For maintainers

### Layout

```
packaging/claude/
  plugin/                          the plugin "teambrew"
    .claude-plugin/plugin.json     manifest, userConfig, icon
    .mcp.json                      the stdio server
    mcp-team.example.json          the team-server entry (documented, not loaded)
    skills/<name>/SKILL.md         the five skills
    README.md
  marketplace/                     the marketplace root (the public repo's contents)
    .claude-plugin/marketplace.json
    plugins/teambrew/              copied in by scripts/build-claude-plugin.sh (ignored by git)
scripts/build-claude-plugin.sh     stamps the version, copies, validates
scripts/check-claude-plugin.py     offline schema check (CI)
scripts/build-mcpb.sh              the .mcpb, validated and packed with the mcpb CLI
```

The `.mcpb` manifest has one source: `features/ai/mcpb.rs`, which both the
app's download and `scripts/build-mcpb.sh` (through the hidden
`teambrew mcpb-manifest` command) use.

### Build and check

```bash
./scripts/build-claude-plugin.sh          # version from Cargo.toml, both validators
./scripts/build-mcpb.sh                   # builds the static binary if missing
```

`claude plugin validate` is read-only. Never run `claude plugin install`,
`claude plugin marketplace add` or `claude mcp add` to test on a machine whose
Claude config you want to keep.

### What was verified, and what wasn't (2026-12-21)

| Check | Result |
|---|---|
| `claude plugin validate --strict` on the plugin and the marketplace | Passes (Claude Code 2.1.334) |
| `claude plugin validate --profile directory` on the plugin | Fails only on the missing licence (owner's choice, below) |
| `scripts/check-claude-plugin.py` | Passes |
| `npx @anthropic-ai/mcpb validate` and `pack` | Pass; `mcpb info` prints the bundle |
| The bundle's `mcp_config`, run as written with `${__dirname}` and `${user_config.*}` filled in, driven by a scripted JSON-RPC client | `initialize`, `tools/list` (all 22 tools, matching `tools.rs`, with their hints), `list_projects` and `done_report` answer; the token is not on the command line |
| The plugin's `.mcp.json`, with its userConfig values filled in by hand, driven the same way | Same result |
| A real plugin install in Claude Code | **Not verified**: the marketplace isn't public, and installing would change Claude config |
| Claude Desktop installing the `.mcpb` | **Not verified**: there is no Linux Claude Desktop here |

Two choices were made because they can't be checked without an install:

- `teambrew_program` is a `string`, not a `file`, so the bare default
  `teambrew` is accepted.
- `data_dir` has no default: the documentation doesn't say that `${HOME}` is
  expanded in a `userConfig` default, so Claude Code asks for the full path,
  which the Connect Claude screen shows.

### Owner's steps

1. Choose the licence, then add `license` to `plugin.json` and to the `.mcpb`
   manifest (`mcpb.rs`).
2. Run `./scripts/build-claude-plugin.sh`, then publish the marketplace from
   `packaging/claude/marketplace/`:

   ```bash
   cd packaging/claude/marketplace
   git init && git add . && git commit -m "Teambrew plugin <version>"
   gh repo create Dhiva-Labs/claude-plugins --public --source . --push
   ```

3. On a clean machine: `claude plugin marketplace add Dhiva-Labs/claude-plugins`,
   `claude plugin install teambrew@dhiva-labs`, enter a stdio token and the
   data folder, then run `/teambrew:whats-slipping`. If it works, set the
   Claude Code cell in `ui/src/features/ai/reach.ts` and the Reach table in
   [MCP.md](MCP.md) to verified, with the date.
4. Claude Desktop: open `dist/teambrew-<version>-linux-x86_64.mcpb`, paste the
   token, and ask "list my Teambrew projects". This needs macOS or Windows
   builds of `teambrew` until Claude Desktop is available on Linux.
5. Optional: sign the bundle with
   `npx @anthropic-ai/mcpb sign dist/teambrew-<version>-linux-x86_64.mcpb --cert … --key …`.
6. Directory submission of the plugin: see
   https://code.claude.com/docs/en/plugins/publish.md. Add `documentationUrl`,
   `supportUrl`, `privacyPolicyUrl` and `termsOfServiceUrl` (all `https://`) to
   `plugin.json` first. The icon is already in place.

### Draft listing fields

- **Name:** Teambrew
- **Short description:** Plan projects, report status and reschedule work in
  Teambrew, a self-hosted team planner.
- **Category:** Productivity / project management
- **Author:** Dhiva Labs
- **Data handling:** Runs locally (stdio) against the user's own Teambrew
  data, or against their team's server. No data goes to Dhiva Labs.
- **Tool safety:** every tool is marked read-only or destructive in
  `tools/list`. Moves of more than 5 tasks, and deletes, need confirming.
  Every change is logged with the AI badge and can be undone.

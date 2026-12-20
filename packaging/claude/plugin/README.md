# Crewline for Claude Code

Install it from the Dhiva Labs marketplace (once that marketplace is public):

```
claude plugin marketplace add Dhiva-Labs/claude-plugins
claude plugin install crewline@dhiva-labs
```

In a session, the same is `/plugin install crewline --marketplace Dhiva-Labs/claude-plugins`.

The `crewline` plugin connects Claude Code to your Crewline workspace through
`crewline mcp` (stdio) and adds five skills:

| Skill | What it does |
|---|---|
| `/crewline:plan-a-project` | Turns a brief or checklist into a project with tasks, dates, assignees and dependencies, after you approve the plan |
| `/crewline:weekly-status-report` | Writes a status report from the Done report: delivered, late, next |
| `/crewline:reschedule` | Moves tasks or a whole project, with dependent tasks pushed, after showing the preview |
| `/crewline:whats-slipping` | Finds overdue and at-risk tasks and says why each one is slipping |
| `/crewline:triage-my-work` | Sorts your own tasks into overdue, this week, coming up and unscheduled |

When you enable the plugin, Claude Code asks for three values:

- **Crewline token**: a `stdio` token from Crewline (Settings, Connect Claude,
  Personal tokens). Claude Code keeps it in its credential store.
- **crewline program**: `crewline` if it is on your PATH, or the full path the
  Connect Claude screen shows (the .deb installs `/usr/bin/crewline`).
- **Crewline data folder**: the full path the Connect Claude screen shows,
  usually `/home/<you>/.local/share/crewline`.

Every change Claude makes is logged under your name with the AI badge in
History, and every batch can be undone. Moves of more than 5 tasks, and every
delete, show a preview and wait for your yes.

For a team server, OAuth sign-in and the full guide, see
[docs/CLAUDE-PLUGIN.md](https://github.com/Dhiva-Labs/crewline/blob/main/docs/CLAUDE-PLUGIN.md).

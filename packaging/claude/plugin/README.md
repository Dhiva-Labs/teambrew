# Teambrew for Claude Code

Install it from the Dhiva Labs marketplace (once that marketplace is public):

```
claude plugin marketplace add Dhiva-Labs/claude-plugins
claude plugin install teambrew@dhiva-labs
```

In a session, the same is `/plugin install teambrew --marketplace Dhiva-Labs/claude-plugins`.

The `teambrew` plugin connects Claude Code to your Teambrew workspace through
`teambrew mcp` (stdio) and adds five skills:

| Skill | What it does |
|---|---|
| `/teambrew:plan-a-project` | Turns a brief or checklist into a project with tasks, dates, assignees and dependencies, after you approve the plan |
| `/teambrew:weekly-status-report` | Writes a status report from the Done report: delivered, late, next |
| `/teambrew:reschedule` | Moves tasks or a whole project, with dependent tasks pushed, after showing the preview |
| `/teambrew:whats-slipping` | Finds overdue and at-risk tasks and says why each one is slipping |
| `/teambrew:triage-my-work` | Sorts your own tasks into overdue, this week, coming up and unscheduled |

When you enable the plugin, Claude Code asks for three values:

- **Teambrew token**: a `stdio` token from Teambrew (Settings, Connect Claude,
  Personal tokens). Claude Code keeps it in its credential store.
- **teambrew program**: `teambrew` if it is on your PATH, or the full path the
  Connect Claude screen shows (the .deb installs `/usr/bin/teambrew`).
- **Teambrew data folder**: the full path the Connect Claude screen shows,
  usually `/home/<you>/.local/share/teambrew`.

Every change Claude makes is logged under your name with the AI badge in
History, and every batch can be undone. Moves of more than 5 tasks, and every
delete, show a preview and wait for your yes.

For a team server, OAuth sign-in and the full guide, see
[docs/CLAUDE-PLUGIN.md](https://github.com/Dhiva-Labs/crewline/blob/main/docs/CLAUDE-PLUGIN.md).

---
title: Dependencies and auto-schedule
summary: Make one task wait for another, and let Crewline push the later tasks when plans slip.
group: Planning
keywords: dependency, depends, waits for, blocks, lag, push, auto-schedule, working days, holidays, weekend, red flag, schedule
---
## Make a task wait for another

Open the task and find **Dependencies**:

- **Waits for** lists the tasks that must finish before this one starts. **Blocks** lists the tasks waiting for this one.
- To add one, choose a task in **Make it wait for**. Add a **Lag (working days)** if there must be a gap between them, for example two days for a review.
- **Remove** takes a link away. Tasks in other projects can be linked too.

A link means "this starts after that one ends" (finish to start). The Timeline draws it as an arrow.

## Auto-schedule

Each project has an **Auto-schedule** switch on its Timeline.

- **On:** when a task's planned dates move later, the tasks after it move along their links, keeping their lag. All of them move as one change, so one undo puts everything back.
- **Off:** nothing moves by itself. A task that would start before the task it waits for gets a red flag (**Starts before the task it waits for**) so you can fix it by hand.

Before a big push, Crewline shows you which tasks will move. A push can reach other projects only where those projects have auto-schedule on.

## Working days and holidays

Lags, shifts and pushes count **working days**. Set them in [Settings → Holidays](/settings/holidays): which days of the week are worked, and the holidays to skip. Weekends and holidays are shaded on the Timeline.

> **Tip:** Keep auto-schedule off while you're sketching a plan, and turn it on once the links are right. Then a slip in one task updates everything after it.

> **Note:** Claude's changes follow the same rules: a change that would push more than five tasks asks for confirmation first. See [Connecting Claude](help:connecting-claude).

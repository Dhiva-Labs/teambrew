//! The scheduling rules as pure functions (plan, section 7): working days and
//! holidays, finish-to-start dependencies with lag, pushes that never pull a
//! task earlier, shifts by working days, conflicts and cycles.
//!
//! Dates are calendar dates (`NaiveDate`). Nothing here reads a clock or the
//! timezone, so the rules give the same answer under any `TZ`.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use chrono::{Datelike, Duration, NaiveDate};

/// The most days any search walks before giving up, so no input can hang.
const MAX_WALK: i64 = 40_000;
/// The most successor checks one push makes.
const MAX_PUSH_STEPS: usize = 200_000;
/// Lag limits, in working days (a negative lag starts before the finish).
pub const MIN_LAG: i64 = -60;
pub const MAX_LAG: i64 = 365;
/// The most working days a shift may move tasks.
pub const MAX_SHIFT: i64 = 730;

pub fn parse(s: &str) -> Option<NaiveDate> {
    if s.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

pub fn fmt(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// Checks a working-week choice: ISO weekdays 1 (Monday) to 7 (Sunday), at
/// least one. Returns them sorted, without repeats.
pub fn check_working_days(days: &[i64]) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::new();
    for d in days {
        if !(1..=7).contains(d) {
            return Err("Working days are 1 (Monday) to 7 (Sunday)".into());
        }
        let d = *d as u8;
        if !out.contains(&d) {
            out.push(d);
        }
    }
    if out.is_empty() {
        return Err("Choose at least one working day".into());
    }
    out.sort_unstable();
    Ok(out)
}

/// A workspace's working week and holidays.
#[derive(Clone, Debug)]
pub struct WorkCal {
    /// Index 0 is Monday.
    week: [bool; 7],
    holidays: BTreeSet<NaiveDate>,
}

impl Default for WorkCal {
    fn default() -> Self {
        WorkCal::new("1,2,3,4,5", [])
    }
}

impl WorkCal {
    /// `working_days` as stored on the workspace ("1,2,3,4,5"). A week with
    /// no working day falls back to Monday to Friday.
    pub fn new(working_days: &str, holidays: impl IntoIterator<Item = NaiveDate>) -> WorkCal {
        let mut week = [false; 7];
        for part in working_days.split(',') {
            if let Ok(n) = part.trim().parse::<usize>()
                && (1..=7).contains(&n)
            {
                week[n - 1] = true;
            }
        }
        if !week.iter().any(|w| *w) {
            week = [true, true, true, true, true, false, false];
        }
        WorkCal { week, holidays: holidays.into_iter().collect() }
    }

    pub fn is_holiday(&self, d: NaiveDate) -> bool {
        self.holidays.contains(&d)
    }

    pub fn is_working(&self, d: NaiveDate) -> bool {
        self.week[d.weekday().num_days_from_monday() as usize] && !self.holidays.contains(&d)
    }

    /// The first working day on or after `d` (or `d` if none is found).
    pub fn on_or_after(&self, d: NaiveDate) -> NaiveDate {
        let mut x = d;
        for _ in 0..MAX_WALK {
            if self.is_working(x) {
                return x;
            }
            x += Duration::days(1);
        }
        d
    }

    /// `n` working days after `d` (before, for a negative `n`); `d` itself
    /// for 0. Adding 1 to a Friday gives the next Monday.
    pub fn add(&self, d: NaiveDate, n: i64) -> NaiveDate {
        let step = if n >= 0 { 1 } else { -1 };
        let mut left = n.abs();
        let mut x = d;
        let mut walked = 0;
        while left > 0 && walked < MAX_WALK {
            x += Duration::days(step);
            walked += 1;
            if self.is_working(x) {
                left -= 1;
            }
        }
        x
    }

    /// Working days in `[a, b]`, both included; 0 when `b` is before `a`.
    pub fn count(&self, a: NaiveDate, b: NaiveDate) -> i64 {
        if b < a {
            return 0;
        }
        let span = (b - a).num_days().min(MAX_WALK);
        (0..=span).filter(|i| self.is_working(a + Duration::days(*i))).count() as i64
    }

    /// Working days from `a` to `b`, signed: positive when `b` is later.
    /// Moving a working day by the result with [`WorkCal::add`] lands on `b`
    /// when `b` is a working day.
    pub fn diff(&self, a: NaiveDate, b: NaiveDate) -> i64 {
        if b > a {
            self.count(a + Duration::days(1), b)
        } else if b < a {
            -self.count(b + Duration::days(1), a)
        } else {
            0
        }
    }

    /// Where a task keeping its length in working days ends, when it starts
    /// on `new_start` instead of `start`. A task with no working day in it
    /// keeps its length in calendar days.
    pub fn keep_length(&self, start: NaiveDate, end: NaiveDate, new_start: NaiveDate) -> NaiveDate {
        let wd = self.count(start, end);
        if wd >= 1 && self.is_working(new_start) { self.add(new_start, wd - 1) } else { new_start + (end - start) }
    }

    /// The earliest start a successor may have: the working day after the
    /// predecessor's end, plus `lag` working days.
    pub fn earliest_start(&self, pred_end: NaiveDate, lag: i64) -> NaiveDate {
        self.add(pred_end, 1 + lag)
    }

    /// Does a successor starting on `start` start too early for a
    /// predecessor ending on `pred_end`, with `lag`? A start on a weekend or
    /// holiday counts from the next working day, so a task set for the
    /// Saturday after its predecessor's Friday finish is on time. With no
    /// negative lag, starting on or before the predecessor's end never is.
    pub fn starts_too_early(&self, start: NaiveDate, pred_end: NaiveDate, lag: i64) -> bool {
        let earliest = self.earliest_start(pred_end, lag);
        if start >= earliest {
            return false;
        }
        (lag >= 0 && start <= pred_end) || self.on_or_after(start) < earliest
    }
}

/// One task as the planner sees it.
#[derive(Clone, Debug)]
pub struct PTask {
    pub id: String,
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    /// Finished tasks keep their dates: they are never pushed.
    pub done: bool,
    /// Its project's auto-schedule setting.
    pub auto: bool,
}

impl PTask {
    /// Start and end, either standing in for a missing other.
    pub fn span(&self) -> Option<(NaiveDate, NaiveDate)> {
        match (self.start, self.end) {
            (Some(s), Some(e)) => Some((s, e.max(s))),
            (Some(s), None) => Some((s, s)),
            (None, Some(e)) => Some((e, e)),
            (None, None) => None,
        }
    }
}

/// A finish-to-start dependency.
#[derive(Clone, Debug)]
pub struct PDep {
    pub id: String,
    pub pred: String,
    pub succ: String,
    pub lag: i64,
}

/// A task whose dates a plan changed.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Move {
    pub id: String,
    pub old_start: Option<String>,
    pub old_end: Option<String>,
    pub new_start: Option<String>,
    pub new_end: Option<String>,
    /// True when a dependency moved it, false when it was moved directly.
    pub pushed: bool,
}

/// Tasks and dependencies, changed in memory. Each changed task is reported
/// once, with its first and last dates, so a command writes it once.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    tasks: HashMap<String, PTask>,
    orig: HashMap<String, (Option<NaiveDate>, Option<NaiveDate>)>,
    deps: Vec<PDep>,
    seeded: HashSet<String>,
    /// Order in which tasks first changed, for a stable report.
    changed: Vec<String>,
}

impl Plan {
    pub fn new(tasks: impl IntoIterator<Item = PTask>, deps: impl IntoIterator<Item = PDep>) -> Plan {
        let tasks: HashMap<String, PTask> = tasks.into_iter().map(|t| (t.id.clone(), t)).collect();
        let orig = tasks.iter().map(|(k, t)| (k.clone(), (t.start, t.end))).collect();
        // Only dependencies between known tasks count.
        let deps = deps.into_iter().filter(|d| tasks.contains_key(&d.pred) && tasks.contains_key(&d.succ)).collect();
        Plan { tasks, orig, deps, seeded: HashSet::new(), changed: Vec::new() }
    }

    pub fn task(&self, id: &str) -> Option<&PTask> {
        self.tasks.get(id)
    }

    pub fn deps(&self) -> &[PDep] {
        &self.deps
    }

    fn touch(&mut self, id: &str) {
        if !self.changed.iter().any(|c| c == id) {
            self.changed.push(id.to_string());
        }
    }

    /// Sets a task's dates directly (a drag, a shift).
    pub fn set(&mut self, id: &str, start: Option<NaiveDate>, end: Option<NaiveDate>) {
        if let Some(t) = self.tasks.get_mut(id) {
            t.start = start;
            t.end = end;
            self.seeded.insert(id.to_string());
            self.touch(id);
        }
    }

    /// Moves every task in `ids` by `n` working days, start and end alike.
    pub fn shift(&mut self, cal: &WorkCal, ids: &[String], n: i64) {
        for id in ids {
            let Some(t) = self.tasks.get(id) else { continue };
            let start = t.start.map(|d| cal.add(d, n));
            let end = t.end.map(|d| cal.add(d, n));
            self.set(id, start, end);
        }
    }

    /// The earliest start `d`'s successor may have now, if both have dates.
    pub fn earliest(&self, cal: &WorkCal, d: &PDep) -> Option<NaiveDate> {
        let (_, pred_end) = self.tasks.get(&d.pred)?.span()?;
        Some(cal.earliest_start(pred_end, d.lag))
    }

    /// Pushes the successors of `from`, and theirs in turn, wherever one
    /// would now start too early. A successor moves only when its project
    /// has auto-schedule on (or `force`), it has dates and it is not
    /// finished. Nothing is pulled earlier.
    pub fn push(&mut self, cal: &WorkCal, from: &[String], force: bool) {
        let mut queue: VecDeque<String> = from.iter().cloned().collect();
        let mut steps = 0;
        while let Some(id) = queue.pop_front() {
            let outgoing: Vec<PDep> = self.deps.iter().filter(|d| d.pred == id).cloned().collect();
            for d in outgoing {
                steps += 1;
                if steps > MAX_PUSH_STEPS {
                    return;
                }
                let Some((_, pred_end)) = self.tasks.get(&d.pred).and_then(PTask::span) else { continue };
                let earliest = cal.earliest_start(pred_end, d.lag);
                let Some(succ) = self.tasks.get(&d.succ) else { continue };
                if succ.done || !(succ.auto || force) {
                    continue;
                }
                let Some((s, e)) = succ.span() else { continue };
                if !cal.starts_too_early(s, pred_end, d.lag) {
                    continue;
                }
                let new_end = cal.keep_length(s, e, earliest);
                let had_start = succ.start.is_some();
                let had_end = succ.end.is_some();
                let t = self.tasks.get_mut(&d.succ).expect("known task");
                // Keep a one-date task one-date.
                t.start = if had_start { Some(earliest) } else { None };
                t.end = if had_end { Some(new_end) } else { None };
                if !had_start && had_end {
                    t.end = Some(earliest);
                }
                let sid = d.succ.clone();
                self.touch(&sid);
                queue.push_back(sid);
            }
        }
    }

    /// Every task whose dates differ from where the plan started.
    pub fn moves(&self) -> Vec<Move> {
        self.changed
            .iter()
            .filter_map(|id| {
                let t = self.tasks.get(id)?;
                let (os, oe) = *self.orig.get(id)?;
                if os == t.start && oe == t.end {
                    return None;
                }
                Some(Move {
                    id: id.clone(),
                    old_start: os.map(fmt),
                    old_end: oe.map(fmt),
                    new_start: t.start.map(fmt),
                    new_end: t.end.map(fmt),
                    pushed: !self.seeded.contains(id),
                })
            })
            .collect()
    }

    /// Dependencies whose successor starts too early and is not finished:
    /// the red flags.
    pub fn conflicts(&self, cal: &WorkCal) -> Vec<String> {
        self.deps
            .iter()
            .filter(|d| {
                let Some((_, pred_end)) = self.tasks.get(&d.pred).and_then(PTask::span) else { return false };
                let Some(succ) = self.tasks.get(&d.succ) else { return false };
                !succ.done && succ.span().is_some_and(|(s, _)| cal.starts_too_early(s, pred_end, d.lag))
            })
            .map(|d| d.id.clone())
            .collect()
    }

    /// Would `pred -> succ` close a loop? True when `pred` can already be
    /// reached from `succ`, or they are the same task.
    pub fn would_cycle(&self, pred: &str, succ: &str) -> bool {
        would_cycle(&self.deps, pred, succ)
    }
}

/// Would `pred -> succ` close a loop among `deps`?
pub fn would_cycle(deps: &[PDep], pred: &str, succ: &str) -> bool {
    if pred == succ {
        return true;
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut stack = vec![succ];
    while let Some(x) = stack.pop() {
        if x == pred {
            return true;
        }
        if !seen.insert(x) {
            continue;
        }
        for d in deps.iter().filter(|d| d.succ != d.pred && d.pred == x) {
            stack.push(d.succ.as_str());
        }
    }
    false
}

/// Mondays from the week holding `from`, `weeks` of them.
pub fn week_starts(from: NaiveDate, weeks: i64) -> Vec<NaiveDate> {
    let monday = from - Duration::days(from.weekday().num_days_from_monday() as i64);
    (0..weeks).map(|i| monday + Duration::weeks(i)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        parse(s).unwrap()
    }

    fn task(id: &str, s: &str, e: &str) -> PTask {
        PTask { id: id.into(), start: Some(d(s)), end: Some(d(e)), done: false, auto: true }
    }

    fn dep(p: &str, s: &str, lag: i64) -> PDep {
        PDep { id: format!("{p}>{s}"), pred: p.into(), succ: s.into(), lag }
    }

    #[test]
    fn working_days_skip_weekends_and_holidays() {
        // 2027-01-01 is a Friday and a holiday.
        let cal = WorkCal::new("1,2,3,4,5", [d("2027-01-01")]);
        assert!(!cal.is_working(d("2027-01-01")));
        assert!(!cal.is_working(d("2027-01-02")));
        assert_eq!(cal.add(d("2026-12-31"), 1), d("2027-01-04"));
        assert_eq!(cal.add(d("2027-01-04"), -1), d("2026-12-31"));
        assert_eq!(cal.add(d("2027-01-04"), 0), d("2027-01-04"));
        assert_eq!(cal.count(d("2026-12-28"), d("2027-01-08")), 9);
        assert_eq!(cal.diff(d("2026-12-31"), d("2027-01-05")), 2);
        assert_eq!(cal.diff(d("2027-01-05"), d("2026-12-31")), -2);
        assert_eq!(cal.on_or_after(d("2027-01-01")), d("2027-01-04"));
    }

    #[test]
    fn an_empty_week_falls_back_and_never_hangs() {
        let cal = WorkCal::new("", []);
        assert!(cal.is_working(d("2026-12-14")));
        assert!(check_working_days(&[]).is_err());
        assert!(check_working_days(&[0]).is_err());
        assert_eq!(check_working_days(&[5, 1, 1, 2]).unwrap(), vec![1, 2, 5]);
        // A six-day week.
        let six = WorkCal::new("1,2,3,4,5,6", []);
        assert_eq!(six.add(d("2026-12-18"), 1), d("2026-12-19"));
    }

    #[test]
    fn finish_to_start_with_lag() {
        let cal = WorkCal::default();
        // Ends Friday 18 Dec: the successor may start Monday 21, or Wednesday 23 with a lag of 2.
        assert_eq!(cal.earliest_start(d("2026-12-18"), 0), d("2026-12-21"));
        assert_eq!(cal.earliest_start(d("2026-12-18"), 2), d("2026-12-23"));
        assert_eq!(cal.earliest_start(d("2026-12-18"), -1), d("2026-12-18"));
    }

    #[test]
    fn a_push_moves_the_chain_once_and_keeps_lengths() {
        let cal = WorkCal::default();
        let mut p = Plan::new(
            [
                task("a", "2026-12-07", "2026-12-09"),
                task("b", "2026-12-10", "2026-12-11"),
                task("c", "2026-12-14", "2026-12-16"),
                task("d", "2026-12-17", "2026-12-17"),
            ],
            [dep("a", "b", 0), dep("b", "c", 0), dep("c", "d", 0)],
        );
        // A ends two days later.
        p.set("a", Some(d("2026-12-07")), Some(d("2026-12-11")));
        p.push(&cal, &["a".into()], false);
        let m = p.moves();
        assert_eq!(m.len(), 4);
        assert!(!m[0].pushed && m[1..].iter().all(|x| x.pushed));
        let b = &m[1];
        assert_eq!(b.new_start.as_deref(), Some("2026-12-14"));
        assert_eq!(b.new_end.as_deref(), Some("2026-12-15"));
        assert_eq!(m[2].new_start.as_deref(), Some("2026-12-16"));
        assert_eq!(m[2].new_end.as_deref(), Some("2026-12-18"));
        assert_eq!(m[3].new_start.as_deref(), Some("2026-12-21"));
    }

    #[test]
    fn a_diamond_reports_each_task_once() {
        let cal = WorkCal::default();
        let mut p = Plan::new(
            [
                task("a", "2026-12-07", "2026-12-07"),
                task("b", "2026-12-08", "2026-12-08"),
                task("c", "2026-12-08", "2026-12-09"),
                task("d", "2026-12-10", "2026-12-10"),
            ],
            [dep("a", "b", 0), dep("a", "c", 0), dep("b", "d", 0), dep("c", "d", 0)],
        );
        p.set("a", Some(d("2026-12-09")), Some(d("2026-12-09")));
        p.push(&cal, &["a".into()], false);
        let m = p.moves();
        assert_eq!(m.iter().filter(|x| x.id == "d").count(), 1);
        let dm = m.iter().find(|x| x.id == "d").unwrap();
        // c now ends Friday 11 Dec, so d starts Monday 14.
        assert_eq!(dm.new_start.as_deref(), Some("2026-12-14"));
    }

    #[test]
    fn nothing_is_pulled_earlier_and_off_means_a_flag() {
        let cal = WorkCal::default();
        let mut tasks = vec![task("a", "2026-12-07", "2026-12-08"), task("b", "2026-12-14", "2026-12-15")];
        tasks[1].auto = false;
        let mut p = Plan::new(tasks.clone(), [dep("a", "b", 0)]);
        // Earlier: nothing follows.
        p.set("a", Some(d("2026-12-01")), Some(d("2026-12-02")));
        p.push(&cal, &["a".into()], false);
        assert_eq!(p.moves().len(), 1);
        // Later, auto-schedule off: b stays and is flagged.
        p.set("a", Some(d("2026-12-14")), Some(d("2026-12-16")));
        p.push(&cal, &["a".into()], false);
        assert_eq!(p.moves().len(), 1);
        assert_eq!(p.conflicts(&cal), vec!["a>b".to_string()]);
        // Forced (the "Push the tasks after it" button), it moves.
        p.push(&cal, &["a".into()], true);
        assert_eq!(p.moves().len(), 2);
        assert!(p.conflicts(&cal).is_empty());
    }

    #[test]
    fn a_start_on_a_day_off_after_the_finish_is_on_time() {
        // A runs Mon 4 to Fri 8 Jan 2027; B is set for Sat 9 to Sun 10.
        let cal = WorkCal::new("1,2,3,4,5", [d("2027-01-11")]);
        let tasks = [task("a", "2027-01-04", "2027-01-08"), task("b", "2027-01-09", "2027-01-10")];
        let mut p = Plan::new(tasks.clone(), [dep("a", "b", 0)]);
        assert!(p.conflicts(&cal).is_empty(), "B starts on the first working day after A");
        // A's start moves but its end stays Friday: B stays where it is.
        p.set("a", Some(d("2027-01-05")), Some(d("2027-01-08")));
        p.push(&cal, &["a".into()], true);
        assert_eq!(p.moves().len(), 1);
        // A holiday right after the finish counts the same as a weekend.
        let mut h = Plan::new(
            [task("a", "2027-01-04", "2027-01-08"), task("b", "2027-01-11", "2027-01-12")],
            [dep("a", "b", 0)],
        );
        assert!(h.conflicts(&cal).is_empty());
        h.push(&cal, &["a".into()], true);
        assert!(h.moves().is_empty());
        // Starting on A's last day is still too early, and pushes to the next working day.
        let mut q = Plan::new(
            [task("a", "2027-01-04", "2027-01-08"), task("b", "2027-01-08", "2027-01-08")],
            [dep("a", "b", 0)],
        );
        assert_eq!(q.conflicts(&cal), vec!["a>b".to_string()]);
        q.push(&cal, &["a".into()], true);
        assert_eq!(q.moves()[0].new_start.as_deref(), Some("2027-01-12"));
        // A start on a day off before A finishes is still too early.
        let early = Plan::new(
            [task("a", "2027-01-04", "2027-01-08"), task("b", "2027-01-02", "2027-01-03")],
            [dep("a", "b", 0)],
        );
        assert_eq!(early.conflicts(&cal), vec!["a>b".to_string()]);
        // So is a start inside the same days off when A ends on the Sunday:
        // B starts Saturday, before A ends.
        let cal = WorkCal::default();
        let mut sun = Plan::new(
            [task("a", "2027-01-04", "2027-01-10"), task("b", "2027-01-09", "2027-01-09")],
            [dep("a", "b", 0)],
        );
        assert_eq!(sun.conflicts(&cal), vec!["a>b".to_string()]);
        sun.push(&cal, &["a".into()], true);
        assert_eq!(sun.moves()[0].new_start.as_deref(), Some("2027-01-11"));
        // A negative lag lets B start before A ends.
        let lead = Plan::new(
            [task("a", "2027-01-04", "2027-01-08"), task("b", "2027-01-08", "2027-01-08")],
            [dep("a", "b", -1)],
        );
        assert!(lead.conflicts(&cal).is_empty());
    }

    #[test]
    fn finished_and_undated_tasks_stay() {
        let cal = WorkCal::default();
        let mut done = task("b", "2026-12-08", "2026-12-08");
        done.done = true;
        let undated = PTask { id: "c".into(), start: None, end: None, done: false, auto: true };
        let mut p =
            Plan::new([task("a", "2026-12-07", "2026-12-07"), done, undated], [dep("a", "b", 0), dep("a", "c", 0)]);
        p.set("a", Some(d("2026-12-10")), Some(d("2026-12-10")));
        p.push(&cal, &["a".into()], false);
        assert_eq!(p.moves().len(), 1);
        assert!(p.conflicts(&cal).is_empty(), "a finished task is never a conflict");
    }

    #[test]
    fn cycles_are_found() {
        let deps = vec![dep("a", "b", 0), dep("b", "c", 0)];
        assert!(would_cycle(&deps, "c", "a"));
        assert!(would_cycle(&deps, "b", "a"));
        assert!(would_cycle(&deps, "a", "a"));
        assert!(!would_cycle(&deps, "a", "c"));
    }

    #[test]
    fn a_shift_counts_working_days() {
        let cal = WorkCal::new("1,2,3,4,5", [d("2026-12-25")]);
        let mut p = Plan::new([task("a", "2026-12-21", "2026-12-23")], []);
        p.shift(&cal, &["a".into()], 3);
        let m = p.moves();
        // Mon 21 + 3 working days, skipping Christmas: Thu 24, (Fri 25 off), Mon 28.
        assert_eq!(m[0].new_start.as_deref(), Some("2026-12-24"));
        assert_eq!(m[0].new_end.as_deref(), Some("2026-12-29"));
    }

    #[test]
    fn week_starts_are_mondays() {
        let w = week_starts(d("2026-12-17"), 2);
        assert_eq!(w, vec![d("2026-12-14"), d("2026-12-21")]);
    }
}

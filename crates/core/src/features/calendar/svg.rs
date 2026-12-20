//! The report's charts as plain SVG for the HTML page saved to Google
//! Drive and printed: fixed light colours (the page has no theme), each
//! chart with a title and a text description, every string escaped. The
//! page also carries the same numbers as tables.

use std::fmt::Write;

use chrono::NaiveDate;

use super::delivered::{Bucket, Burn, SlipBar};
use super::report::{Group, Totals, html_escape as e};
use super::util;

const ON_TIME: &str = "#257de0";
const LATE: &str = "#f47230";
const NO_DATE: &str = "#b8b2a6";
const ACTUAL: &str = "#6a4ce2";
const INK: &str = "#1c1b19";
const INK_2: &str = "#4a463f";
const INK_3: &str = "#5e5a52";
const GRID: &str = "#ece8e0";
const FONT: &str = "font-family=\"system-ui,-apple-system,'Segoe UI',sans-serif\"";

/// A round "nice" top for an axis that has to hold `max`.
pub fn nice_max(max: f64) -> f64 {
    if max <= 0.0 {
        return 1.0;
    }
    let mag = 10f64.powf(max.log10().floor());
    for m in [1.0, 2.0, 2.5, 5.0, 10.0] {
        if m * mag >= max {
            return m * mag;
        }
    }
    10.0 * mag
}

/// An axis top for counts: whole numbers at each of the four gridlines.
pub fn count_max(max: f64) -> f64 {
    ((nice_max(max) / 4.0).ceil() * 4.0).max(4.0)
}

fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 { format!("{}", v.round() as i64) } else { format!("{v:.1}") }
}

fn open(w: u32, h: u32, title: &str, desc: &str) -> String {
    format!(
        "<figure><svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w} {h}\" width=\"{w}\" height=\"{h}\" role=\"img\" {FONT} font-size=\"11\"><title>{}</title><desc>{}</desc>\n",
        e(title),
        e(desc)
    )
}

fn close(caption: &str) -> String {
    format!("</svg><figcaption>{}</figcaption></figure>\n", e(caption))
}

fn legend(items: &[(&str, &str)], x: f64, y: f64) -> String {
    let mut s = String::new();
    let mut at = x;
    for (colour, label) in items {
        let _ = write!(
            s,
            "<rect x=\"{at}\" y=\"{}\" width=\"10\" height=\"10\" rx=\"2\" fill=\"{colour}\"/><text x=\"{}\" y=\"{}\" fill=\"{INK_2}\">{}</text>",
            y - 9.0,
            at + 14.0,
            y,
            e(label)
        );
        at += 22.0 + label.len() as f64 * 6.2;
    }
    s
}

/// Y gridlines with labels, from 0 to `top`, in a plot from `y0` (top) to
/// `y1` (bottom).
fn y_axis(top: f64, x0: f64, x1: f64, y0: f64, y1: f64) -> String {
    let mut s = String::new();
    for i in 0..=4 {
        let v = top * i as f64 / 4.0;
        let y = y1 - (y1 - y0) * i as f64 / 4.0;
        let _ = write!(
            s,
            "<line x1=\"{x0}\" x2=\"{x1}\" y1=\"{y:.1}\" y2=\"{y:.1}\" stroke=\"{GRID}\"/><text x=\"{}\" y=\"{:.1}\" text-anchor=\"end\" fill=\"{INK_3}\">{}</text>",
            x0 - 6.0,
            y + 4.0,
            fmt_num(v)
        );
    }
    s
}

/// Throughput: on time, late and undated, stacked per bucket.
pub fn throughput(b: &[Bucket]) -> String {
    let (w, h) = (900u32, 260u32);
    let (x0, x1, y0, y1) = (40.0, w as f64 - 10.0, 28.0, h as f64 - 34.0);
    let total: usize = b.iter().map(|x| x.done).sum();
    let peak = b.iter().map(|x| x.done).max().unwrap_or(0);
    let mut s = open(
        w,
        h,
        "Tasks finished per period",
        &format!("{total} tasks finished across {} periods; the most in one was {peak}.", b.len()),
    );
    s.push_str(&legend(&[(ON_TIME, "On time"), (LATE, "Late"), (NO_DATE, "No planned date")], x0, 14.0));
    let top = count_max(peak as f64);
    s.push_str(&y_axis(top, x0, x1, y0, y1));
    let n = b.len().max(1) as f64;
    let step = (x1 - x0) / n;
    let bw = (step * 0.7).min(36.0);
    let every = ((n / 12.0).ceil() as usize).max(1);
    for (i, k) in b.iter().enumerate() {
        let cx = x0 + step * (i as f64 + 0.5);
        let mut y = y1;
        for (v, colour) in [(k.on_time, ON_TIME), (k.late, LATE), (k.no_date, NO_DATE)] {
            if v == 0 {
                continue;
            }
            let hgt = (y1 - y0) * v as f64 / top;
            let _ = write!(
                s,
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{bw:.1}\" height=\"{:.1}\" fill=\"{colour}\" stroke=\"#fff\" stroke-width=\"1\"><title>{}: {v}</title></rect>",
                cx - bw / 2.0,
                y - hgt,
                hgt,
                e(&k.label)
            );
            y -= hgt;
        }
        if i % every == 0 {
            let _ = write!(
                s,
                "<text x=\"{cx:.1}\" y=\"{}\" text-anchor=\"middle\" fill=\"{INK_3}\">{}</text>",
                y1 + 16.0,
                e(&k.label)
            );
        }
    }
    let _ = write!(s, "<line x1=\"{x0}\" x2=\"{x1}\" y1=\"{y1}\" y2=\"{y1}\" stroke=\"{INK_3}\"/>");
    s.push_str(&close("Finished tasks per period, split by whether they finished by their planned end."));
    s
}

/// On time against late, as a donut with the rate in the middle.
pub fn donut(t: &Totals) -> String {
    let (w, h) = (300u32, 220u32);
    let rate = t.on_time_rate.map(|x| format!("{:.0}%", x * 100.0)).unwrap_or_else(|| "n/a".into());
    let mut s = open(
        w,
        h,
        "On time against late",
        &format!("{} on time, {} late, {} with no planned date; on-time rate {rate}.", t.on_time, t.late, t.no_date),
    );
    let (cx, cy, r, sw) = (90.0, 110.0, 70.0, 22.0);
    let parts = [(t.on_time, ON_TIME), (t.late, LATE), (t.no_date, NO_DATE)];
    let sum: usize = parts.iter().map(|p| p.0).sum();
    let circ = 2.0 * std::f64::consts::PI * r;
    if sum == 0 {
        let _ = write!(
            s,
            "<circle cx=\"{cx}\" cy=\"{cy}\" r=\"{r}\" fill=\"none\" stroke=\"{GRID}\" stroke-width=\"{sw}\"/>"
        );
    }
    let mut at = 0.0;
    for (v, colour) in parts {
        if v == 0 {
            continue;
        }
        let len = circ * v as f64 / sum as f64;
        let _ = write!(
            s,
            "<circle cx=\"{cx}\" cy=\"{cy}\" r=\"{r}\" fill=\"none\" stroke=\"{colour}\" stroke-width=\"{sw}\" stroke-dasharray=\"{:.2} {:.2}\" stroke-dashoffset=\"{:.2}\" transform=\"rotate(-90 {cx} {cy})\"/>",
            (len - 2.0).max(0.5),
            circ,
            -at
        );
        at += len;
    }
    let _ = write!(
        s,
        "<text x=\"{cx}\" y=\"{}\" text-anchor=\"middle\" font-size=\"22\" font-weight=\"600\" fill=\"{INK}\">{}</text><text x=\"{cx}\" y=\"{}\" text-anchor=\"middle\" fill=\"{INK_3}\">on time</text>",
        cy + 4.0,
        e(&rate),
        cy + 20.0
    );
    for (i, (label, v, colour)) in
        [("On time", t.on_time, ON_TIME), ("Late", t.late, LATE), ("No date", t.no_date, NO_DATE)].iter().enumerate()
    {
        let y = 80.0 + i as f64 * 24.0;
        let _ = write!(
            s,
            "<rect x=\"180\" y=\"{}\" width=\"10\" height=\"10\" rx=\"2\" fill=\"{colour}\"/><text x=\"196\" y=\"{y}\" fill=\"{INK_2}\">{} {v}</text>",
            y - 9.0,
            e(label)
        );
    }
    s.push_str(&close(&format!(
        "Average days late: {}.",
        t.avg_days_late.map(|x| format!("{x:.1}")).unwrap_or_else(|| "none late".into())
    )));
    s
}

/// Finished per person, as horizontal stacked bars.
pub fn contributions(groups: &[Group]) -> String {
    let rows: Vec<&Group> = groups.iter().take(10).collect();
    let (w, h) = (420u32, 40 + rows.len().max(1) as u32 * 24);
    let mut s = open(
        w,
        h,
        "Finished per person",
        &rows.iter().map(|g| format!("{}: {}", g.name, g.totals.done)).collect::<Vec<_>>().join("; "),
    );
    let top = count_max(rows.iter().map(|g| g.totals.done).max().unwrap_or(0) as f64);
    let (x0, x1) = (130.0, w as f64 - 40.0);
    if rows.is_empty() {
        let _ = write!(s, "<text x=\"10\" y=\"30\" fill=\"{INK_3}\">Nothing was finished.</text>");
    }
    for (i, g) in rows.iter().enumerate() {
        let y = 16.0 + i as f64 * 24.0;
        let name: String = g.name.chars().take(20).collect();
        let _ = write!(
            s,
            "<text x=\"{}\" y=\"{}\" text-anchor=\"end\" fill=\"{INK_2}\">{}</text>",
            x0 - 8.0,
            y + 12.0,
            e(&name)
        );
        let mut x = x0;
        for (v, colour) in [(g.totals.on_time, ON_TIME), (g.totals.late, LATE), (g.totals.no_date, NO_DATE)] {
            if v == 0 {
                continue;
            }
            let wd = (x1 - x0) * v as f64 / top;
            let _ = write!(
                s,
                "<rect x=\"{x:.1}\" y=\"{y}\" width=\"{wd:.1}\" height=\"16\" fill=\"{colour}\" stroke=\"#fff\"/>"
            );
            x += wd;
        }
        let _ = write!(s, "<text x=\"{:.1}\" y=\"{}\" fill=\"{INK}\">{}</text>", x + 6.0, y + 12.0, g.totals.done);
    }
    s.push_str(&close("Tasks finished by each person: on time, late, and with no planned date."));
    s
}

/// A project's burn-up: scope and done over time, with the baseline dashed.
pub fn burn(b: &Burn) -> String {
    let (w, h) = (420u32, 220u32);
    let (x0, x1, y0, y1) = (40.0, w as f64 - 12.0, 28.0, h as f64 - 30.0);
    let last = b.points.iter().rev().find(|p| p.done.is_some());
    let desc = match last {
        Some(p) => format!("{} of {} tasks done by {}.", p.done.unwrap_or(0), p.scope.unwrap_or(0), p.label),
        None => "No data yet in this period.".to_string(),
    };
    let mut s = open(w, h, &format!("Burn-up: {} {}", b.key, b.name), &desc);
    s.push_str(&legend(&[(INK_3, "Scope"), (ON_TIME, "Done"), ("#8a857b", "Baseline")], x0, 14.0));
    let peak = b.points.iter().flat_map(|p| [p.scope, p.done, p.baseline]).flatten().max().unwrap_or(0);
    let top = count_max(peak as f64);
    s.push_str(&y_axis(top, x0, x1, y0, y1));
    let n = b.points.len();
    let x = |i: usize| if n <= 1 { (x0 + x1) / 2.0 } else { x0 + (x1 - x0) * i as f64 / (n - 1) as f64 };
    let y = |v: i64| y1 - (y1 - y0) * v as f64 / top;
    let line = |pick: &dyn Fn(usize) -> Option<i64>, colour: &str, dash: bool| {
        let pts: Vec<String> = (0..n).filter_map(|i| pick(i).map(|v| format!("{:.1},{:.1}", x(i), y(v)))).collect();
        if pts.is_empty() {
            return String::new();
        }
        format!(
            "<polyline points=\"{}\" fill=\"none\" stroke=\"{colour}\" stroke-width=\"2\"{}/>",
            pts.join(" "),
            if dash { " stroke-dasharray=\"5 4\"" } else { "" }
        )
    };
    s.push_str(&line(&|i| b.points[i].baseline, "#8a857b", true));
    s.push_str(&line(&|i| b.points[i].scope, INK_3, false));
    s.push_str(&line(&|i| b.points[i].done, ON_TIME, false));
    if let (Some(f), Some(l)) = (b.points.first(), b.points.last()) {
        let _ = write!(
            s,
            "<text x=\"{x0}\" y=\"{}\" fill=\"{INK_3}\">{}</text><text x=\"{x1}\" y=\"{}\" text-anchor=\"end\" fill=\"{INK_3}\">{}</text>",
            y1 + 16.0,
            e(&f.label),
            y1 + 16.0,
            e(&l.label)
        );
    }
    s.push_str(&close(&match &b.baseline_name {
        Some(n) => format!("Baseline: {n}."),
        None => "No baseline taken for this project.".to_string(),
    }));
    s
}

/// Per project: baseline end, planned end and actual finish on one date
/// axis (a dumbbell from baseline to plan, the finish as its own dot).
pub fn slippage(rows: &[SlipBar]) -> String {
    let dates: Vec<NaiveDate> = rows
        .iter()
        .flat_map(|r| [&r.baseline_end, &r.planned_end, &r.actual_end])
        .flatten()
        .filter_map(|d| util::date(d))
        .collect();
    let (Some(min), Some(max)) = (dates.iter().min().copied(), dates.iter().max().copied()) else {
        return String::new();
    };
    let span = (max - min).num_days().max(1) as f64;
    let (w, h) = (900u32, 50 + rows.len() as u32 * 26);
    let (x0, x1) = (170.0, w as f64 - 20.0);
    let mut s = open(
        w,
        h,
        "Slippage by project",
        &rows
            .iter()
            .map(|r| {
                format!(
                    "{} {}: baseline {}, planned {}, finished {}",
                    r.key,
                    r.name,
                    r.baseline_end.as_deref().unwrap_or("none"),
                    r.planned_end.as_deref().unwrap_or("none"),
                    r.actual_end.as_deref().unwrap_or("not yet")
                )
            })
            .collect::<Vec<_>>()
            .join("; "),
    );
    s.push_str(&legend(&[("#8a857b", "Baseline end"), (ON_TIME, "Planned end"), (ACTUAL, "Finished")], x0, 14.0));
    let x = |d: &str| util::date(d).map(|d| x0 + (x1 - x0) * (d - min).num_days() as f64 / span);
    for (i, r) in rows.iter().enumerate() {
        let y = 36.0 + i as f64 * 26.0;
        let label: String = format!("{} {}", r.key, r.name).chars().take(26).collect();
        let _ = write!(
            s,
            "<text x=\"{}\" y=\"{}\" text-anchor=\"end\" fill=\"{INK_2}\">{}</text>",
            x0 - 10.0,
            y + 4.0,
            e(&label)
        );
        let _ = write!(s, "<line x1=\"{x0}\" x2=\"{x1}\" y1=\"{y}\" y2=\"{y}\" stroke=\"{GRID}\"/>");
        let bx = r.baseline_end.as_deref().and_then(x);
        let px = r.planned_end.as_deref().and_then(x);
        if let (Some(a), Some(b)) = (bx, px) {
            let colour = if b > a { LATE } else { ON_TIME };
            let _ = write!(
                s,
                "<line x1=\"{a:.1}\" x2=\"{b:.1}\" y1=\"{y}\" y2=\"{y}\" stroke=\"{colour}\" stroke-width=\"3\"/>"
            );
        }
        if let Some(a) = bx {
            let _ = write!(
                s,
                "<circle cx=\"{a:.1}\" cy=\"{y}\" r=\"5\" fill=\"#fff\" stroke=\"#8a857b\" stroke-width=\"2\"/>"
            );
        }
        if let Some(b) = px {
            let _ = write!(
                s,
                "<circle cx=\"{b:.1}\" cy=\"{y}\" r=\"5\" fill=\"{ON_TIME}\" stroke=\"#fff\" stroke-width=\"2\"/>"
            );
        }
        if let Some(f) = r.actual_end.as_deref().and_then(x) {
            let _ = write!(
                s,
                "<rect x=\"{:.1}\" y=\"{}\" width=\"9\" height=\"9\" fill=\"{ACTUAL}\" stroke=\"#fff\" stroke-width=\"1.5\" transform=\"rotate(45 {f:.1} {y})\"/>",
                f - 4.5,
                y - 4.5
            );
        }
    }
    let _ = write!(
        s,
        "<text x=\"{x0}\" y=\"{}\" fill=\"{INK_3}\">{}</text><text x=\"{x1}\" y=\"{}\" text-anchor=\"end\" fill=\"{INK_3}\">{}</text>",
        h as f64 - 6.0,
        min.format("%b %-d, %Y"),
        h as f64 - 6.0,
        max.format("%b %-d, %Y")
    );
    s.push_str(&close("Each project's finish: as its latest baseline had it, as planned now, and when it finished."));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_tops() {
        assert_eq!(nice_max(0.0), 1.0);
        assert_eq!(nice_max(7.0), 10.0);
        assert_eq!(nice_max(12.0), 20.0);
        assert_eq!(nice_max(23.0), 25.0);
        assert_eq!(nice_max(240.0), 250.0);
        assert_eq!(count_max(0.0), 4.0);
        assert_eq!(count_max(23.0), 28.0);
        assert_eq!(count_max(7.0), 12.0);
    }
}

//! Rate limits for `/mcp` and token use over HTTP (plan, section 10):
//! - per token: a bucket of 60 calls, refilled at 2 a second
//! - failed token checks: a global budget, plus a limit per client address
//!   (an IPv6 address counts by its /64, which one client usually holds).
//!   Anthropic's connector addresses count as one group with a larger cap
//!   and are never banned: past the cap their failing calls get 429, but
//!   valid tokens from them keep working (every claude.ai user shares them).
//!   Once the global budget is spent, an address that has not passed a
//!   check in the window is refused before any lookup until the window ends;
//!   addresses that passed one keep working, so a flood of bad tokens cannot
//!   lock out people already using Teambrew.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

pub const TOKEN_BURST: f64 = 60.0;
pub const TOKEN_PER_SEC: f64 = 2.0;
pub const WINDOW: Duration = Duration::from_secs(600);
pub const FAIL_PER_ADDR: u32 = 20;
pub const FAIL_ANTHROPIC: u32 = 300;
pub const FAIL_GLOBAL: u32 = 1000;

/// Anthropic's connector ranges (plan, section 10; 153.61.216.0/21 lies
/// inside 153.61.208.0/20).
const ANTHROPIC_V4: &[([u8; 4], u8)] = &[([160, 79, 104, 0], 21), ([153, 61, 208, 0], 20)];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Addr(IpAddr),
    Anthropic,
    /// No client address known (the listener did not record it).
    Unknown,
}

pub fn group_of(addr: Option<IpAddr>) -> Group {
    let Some(ip) = addr else { return Group::Unknown };
    let v4 = match ip {
        IpAddr::V4(v) => Some(v),
        IpAddr::V6(v) => v.to_ipv4_mapped(),
    };
    if let Some(v) = v4 {
        let n = u32::from(v);
        for (base, bits) in ANTHROPIC_V4 {
            let mask = u32::MAX << (32 - bits);
            if n & mask == u32::from_be_bytes(*base) & mask {
                return Group::Anthropic;
            }
        }
        return Group::Addr(IpAddr::V4(v));
    }
    match ip {
        IpAddr::V6(v) => Group::Addr(IpAddr::V6((u128::from(v) & (u128::MAX << 64)).into())),
        IpAddr::V4(_) => Group::Addr(ip),
    }
}

#[derive(Clone, Copy, Debug)]
struct Window {
    start: Instant,
    count: u32,
}

impl Window {
    fn bump(&mut self, now: Instant) -> u32 {
        if now.duration_since(self.start) >= WINDOW {
            self.start = now;
            self.count = 0;
        }
        self.count += 1;
        self.count
    }
    fn over(&self, now: Instant, cap: u32) -> Option<Duration> {
        let age = now.duration_since(self.start);
        (age < WINDOW && self.count >= cap).then(|| WINDOW - age)
    }
}

#[derive(Clone, Copy, Debug)]
struct Bucket {
    tokens: f64,
    at: Instant,
}

#[derive(Default)]
pub struct Limits {
    buckets: HashMap<String, Bucket>,
    failures: HashMap<Group, Window>,
    global: Option<Window>,
    /// When each group last passed a token check.
    passed: HashMap<Group, Instant>,
}

impl Limits {
    /// Before a token is checked: an address over its failure cap is
    /// refused outright until its window ends, and so is any address that
    /// has not passed a check in the window once the global budget is
    /// spent. Anthropic's group and unknown addresses are never refused here.
    pub fn banned(&self, g: &Group, now: Instant) -> Option<Duration> {
        if !matches!(g, Group::Addr(_)) {
            return None;
        }
        if let Some(r) = self.failures.get(g).and_then(|w| w.over(now, FAIL_PER_ADDR)) {
            return Some(r);
        }
        let global = self.global.as_ref().and_then(|w| w.over(now, FAIL_GLOBAL))?;
        let recent = self.passed.get(g).is_some_and(|t| now.duration_since(*t) < WINDOW);
        (!recent).then_some(global)
    }

    /// After a passed check.
    pub fn passed(&mut self, g: &Group, now: Instant) {
        if !matches!(g, Group::Addr(_)) {
            return;
        }
        self.passed.insert(g.clone(), now);
        if self.passed.len() > 10_000 {
            self.passed.retain(|_, t| now.duration_since(*t) < WINDOW);
        }
    }

    /// After a failed check. Some(retry) means answer 429 instead of 401:
    /// the group or the global budget is spent.
    pub fn failed(&mut self, g: &Group, now: Instant) -> Option<Duration> {
        let w = self.failures.entry(g.clone()).or_insert(Window { start: now, count: 0 });
        let n = w.bump(now);
        let cap = match g {
            Group::Addr(_) => FAIL_PER_ADDR,
            Group::Anthropic | Group::Unknown => FAIL_ANTHROPIC,
        };
        let mine = (n > cap).then(|| WINDOW.saturating_sub(now.duration_since(w.start)));
        let gw = self.global.get_or_insert(Window { start: now, count: 0 });
        let gn = gw.bump(now);
        let global = (gn > FAIL_GLOBAL).then(|| WINDOW.saturating_sub(now.duration_since(gw.start)));
        if self.failures.len() > 10_000 {
            self.failures.retain(|_, w| now.duration_since(w.start) < WINDOW);
        }
        mine.or(global)
    }

    /// One call by a valid token: Err(retry) when its bucket is empty.
    pub fn take(&mut self, token_id: &str, now: Instant) -> Result<(), Duration> {
        let b = self.buckets.entry(token_id.to_string()).or_insert(Bucket { tokens: TOKEN_BURST, at: now });
        let refill = now.duration_since(b.at).as_secs_f64() * TOKEN_PER_SEC;
        b.tokens = (b.tokens + refill).min(TOKEN_BURST);
        b.at = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64(((1.0 - b.tokens) / TOKEN_PER_SEC).max(0.5)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_ranges_are_one_group() {
        assert_eq!(group_of(Some("160.79.104.10".parse().unwrap())), Group::Anthropic);
        assert_eq!(group_of(Some("160.79.111.255".parse().unwrap())), Group::Anthropic);
        assert_eq!(group_of(Some("153.61.216.4".parse().unwrap())), Group::Anthropic);
        assert_eq!(group_of(Some("153.61.223.255".parse().unwrap())), Group::Anthropic);
        assert_eq!(group_of(Some("::ffff:160.79.105.1".parse().unwrap())), Group::Anthropic);
        assert!(matches!(group_of(Some("160.79.112.1".parse().unwrap())), Group::Addr(_)));
        assert!(matches!(group_of(Some("153.61.224.1".parse().unwrap())), Group::Addr(_)));
        assert_eq!(group_of(None), Group::Unknown);
    }

    #[test]
    fn an_address_is_banned_after_its_failures_and_anthropic_never_is() {
        let mut l = Limits::default();
        let now = Instant::now();
        let bad = group_of(Some("203.0.113.9".parse().unwrap()));
        for _ in 0..FAIL_PER_ADDR {
            assert!(l.banned(&bad, now).is_none());
            assert!(l.failed(&bad, now).is_none());
        }
        assert!(l.banned(&bad, now).is_some(), "banned after {FAIL_PER_ADDR} failures");
        assert!(l.banned(&bad, now + WINDOW).is_none(), "the ban ends with the window");

        let a = Group::Anthropic;
        for _ in 0..FAIL_ANTHROPIC {
            assert!(l.failed(&a, now).is_none());
        }
        assert!(l.failed(&a, now).is_some(), "past the cap, failures get 429");
        assert!(l.banned(&a, now).is_none(), "but the group is never banned, so valid tokens still pass");
    }

    #[test]
    fn the_global_budget_caps_failures_from_everywhere() {
        let mut l = Limits::default();
        let now = Instant::now();
        let mut over = 0;
        for i in 0..(FAIL_GLOBAL + 5) {
            let g = group_of(Some(IpAddr::from([10, 0, (i / 250) as u8, (i % 250) as u8])));
            if l.failed(&g, now).is_some() {
                over += 1;
            }
        }
        assert_eq!(over, 5);
    }

    #[test]
    fn ipv6_counts_by_its_64() {
        let a = group_of(Some("2001:db8:1:2:aaaa::1".parse().unwrap()));
        let b = group_of(Some("2001:db8:1:2:ffff:1:2:3".parse().unwrap()));
        let c = group_of(Some("2001:db8:1:3::1".parse().unwrap()));
        assert_eq!(a, b, "one /64 is one client");
        assert_ne!(a, c);
        let mut l = Limits::default();
        let now = Instant::now();
        for i in 0..FAIL_PER_ADDR {
            let g = group_of(Some(format!("2001:db8:1:2::{:x}", i + 1).parse().unwrap()));
            assert!(l.banned(&g, now).is_none());
            l.failed(&g, now);
        }
        assert!(l.banned(&group_of(Some("2001:db8:1:2::ffff".parse().unwrap())), now).is_some());
    }

    #[test]
    fn a_spent_global_budget_refuses_new_addresses_but_not_known_good_ones() {
        let mut l = Limits::default();
        let now = Instant::now();
        let good = group_of(Some("198.51.100.7".parse().unwrap()));
        l.passed(&good, now);
        for i in 0..FAIL_GLOBAL {
            let g = group_of(Some(IpAddr::from([10, 1, (i / 250) as u8, (i % 250) as u8])));
            assert!(l.banned(&g, now).is_none());
            l.failed(&g, now);
        }
        let fresh = group_of(Some("192.0.2.200".parse().unwrap()));
        assert!(l.banned(&fresh, now).is_some(), "a new address is refused before any lookup");
        assert!(l.banned(&good, now).is_none(), "an address that passed a check keeps working");
        assert!(l.banned(&Group::Anthropic, now).is_none());
        assert!(l.banned(&Group::Unknown, now).is_none());
        assert!(l.banned(&fresh, now + WINDOW).is_none(), "the refusal ends with the window");
    }

    #[test]
    fn a_token_has_a_bucket() {
        let mut l = Limits::default();
        let now = Instant::now();
        for _ in 0..TOKEN_BURST as usize {
            assert!(l.take("t", now).is_ok());
        }
        assert!(l.take("t", now).is_err());
        assert!(l.take("other", now).is_ok(), "each token has its own");
        assert!(l.take("t", now + Duration::from_secs(1)).is_ok(), "it refills");
    }
}

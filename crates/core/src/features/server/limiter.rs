//! The built-in sign-in limiter (plan, section 10): failed sign-ins per
//! account and per client address, and failed link checks (setup, invite
//! and reset tokens) per address. Kept in memory; every decision is a pure
//! function of the time passed in, so tests never sleep.
//!
//! An attempt is counted when it starts ([`Limiter::begin`], one step under
//! the caller's lock), not when it is found wrong: requests sent at once
//! can't all pass the check before any is counted. One that was not a wrong
//! guess is taken back with [`Limiter::release`].

use std::collections::{HashMap, VecDeque};

/// The window failures count in, in seconds.
pub const WINDOW: i64 = 15 * 60;
/// Failed sign-ins for one account before it waits.
pub const PER_ACCOUNT: usize = 10;
/// Failed sign-ins from one address before it waits.
pub const PER_ADDRESS: usize = 30;
/// Failed link checks from one address before it waits.
pub const LINKS_PER_ADDRESS: usize = 20;
/// Failed link checks from every address together (plan, section 10: a
/// global budget), so many addresses guessing at once still stop.
pub const LINKS_GLOBAL: usize = 500;
/// The key of the global budget for failed link checks.
pub const LINKS_GLOBAL_KEY: &str = "link:*";

#[derive(Default)]
pub struct Limiter {
    failures: HashMap<String, VecDeque<i64>>,
}

impl Limiter {
    fn trim(q: &mut VecDeque<i64>, now: i64) {
        while q.front().is_some_and(|t| *t <= now - WINDOW) {
            q.pop_front();
        }
    }

    /// Seconds to wait before `key` may try again, or None.
    pub fn wait(&mut self, key: &str, limit: usize, now: i64) -> Option<i64> {
        let q = self.failures.get_mut(key)?;
        Self::trim(q, now);
        if q.len() >= limit { q.front().map(|first| (first + WINDOW - now).max(1)) } else { None }
    }

    pub fn fail(&mut self, key: &str, now: i64) {
        let q = self.failures.entry(key.to_string()).or_default();
        Self::trim(q, now);
        q.push_back(now);
        // Keep memory bounded under a flood of distinct keys.
        if self.failures.len() > 100_000 {
            self.failures.retain(|_, q| q.back().is_some_and(|t| *t > now - WINDOW));
        }
    }

    pub fn clear(&mut self, key: &str) {
        self.failures.remove(key);
    }

    /// Starts an attempt: when no key must wait, counts one against every
    /// key, in the same step as the check. A refusal counts nothing; its
    /// error is the longest wait in seconds.
    pub fn begin(&mut self, keys: &[(&str, usize)], now: i64) -> Result<(), i64> {
        if let Some(w) = keys.iter().filter_map(|(k, limit)| self.wait(k, *limit, now)).max() {
            return Err(w);
        }
        for (k, _) in keys {
            self.fail(k, now);
        }
        Ok(())
    }

    /// Takes back one attempt counted at `at` (it was not a wrong guess).
    pub fn release(&mut self, key: &str, at: i64) {
        if let Some(q) = self.failures.get_mut(key) {
            if let Some(i) = q.iter().rposition(|t| *t == at) {
                q.remove(i);
            }
            if q.is_empty() {
                self.failures.remove(key);
            }
        }
    }
}

pub fn account_key(email: &str) -> String {
    format!("acct:{}", email.trim().to_ascii_lowercase())
}

pub fn address_key(ip: Option<std::net::IpAddr>) -> String {
    format!("ip:{}", ip.map(|i| i.to_string()).unwrap_or_else(|| "unknown".into()))
}

pub fn links_key(ip: Option<std::net::IpAddr>) -> String {
    format!("link:{}", ip.map(|i| i.to_string()).unwrap_or_else(|| "unknown".into()))
}

/// "Too many attempts" in words.
pub fn wait_message(secs: i64) -> String {
    let mins = (secs + 59) / 60;
    format!("Too many attempts. Try again in {mins} minute{}.", if mins == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_after_the_limit_and_forgets_after_the_window() {
        let mut l = Limiter::default();
        let t0 = 1_000_000;
        for i in 0..PER_ACCOUNT {
            assert_eq!(l.wait("a", PER_ACCOUNT, t0 + i as i64), None);
            l.fail("a", t0 + i as i64);
        }
        let w = l.wait("a", PER_ACCOUNT, t0 + 20).unwrap();
        assert!(w > 0 && w <= WINDOW);
        assert_eq!(l.wait("b", PER_ACCOUNT, t0 + 20), None);
        assert_eq!(l.wait("a", PER_ACCOUNT, t0 + WINDOW + 10), None);
        l.clear("a");
        assert_eq!(l.wait("a", PER_ACCOUNT, t0 + 21), None);
        assert_eq!(wait_message(61), "Too many attempts. Try again in 2 minutes.");
    }

    #[test]
    fn attempts_count_when_they_start() {
        let mut l = Limiter::default();
        let t0 = 1_000_000;
        let keys = [("acct", PER_ACCOUNT), ("ip", PER_ADDRESS)];
        // Forty at once, none finished: only the limit's worth start.
        let started = (0..40).filter(|_| l.begin(&keys, t0).is_ok()).count();
        assert_eq!(started, PER_ACCOUNT);
        // A refused attempt counted nothing against the address.
        assert_eq!(l.failures["ip"].len(), PER_ACCOUNT);
        // Those that were not wrong guesses are taken back.
        for _ in 0..3 {
            l.release("acct", t0);
            l.release("ip", t0);
        }
        assert_eq!((0..40).filter(|_| l.begin(&keys, t0 + 1).is_ok()).count(), 3);
        // Releasing what was never counted changes nothing.
        l.release("acct", t0 + 99);
        l.release("nobody", t0);
        assert!(l.begin(&keys, t0 + 2).is_err());
        l.release("other", t0);
        assert!(l.begin(&[("other", 1)], t0).is_ok());
        l.release("other", t0);
        assert!(!l.failures.contains_key("other"));
    }
}

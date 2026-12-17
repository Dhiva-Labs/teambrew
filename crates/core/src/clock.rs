//! Times as the log stores them: ISO 8601 UTC text with milliseconds.

use chrono::{SecondsFormat, Utc};

pub fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A file-name-safe stamp, for snapshots and backups: 20261217T143005Z.
pub fn stamp() -> String {
    Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string().replace('.', "")
}

pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Is `s` a calendar date, YYYY-MM-DD?
pub fn is_date(s: &str) -> bool {
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok() && s.len() == 10
}

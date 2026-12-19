//! Settings → Workspace (its name and timezone) and a person's own timezone
//! (Profile). Each change is one `updated` event with the old and new
//! values; a change to nothing writes nothing.

use serde::Deserialize;
use serde_json::{Map, Value};

use super::{W, fields, require_workspace};
use crate::error::{Error, Result, invalid};

/// An IANA timezone name (Europe/London, America/New_York, UTC), as chrono-tz
/// knows it; answers the canonical spelling.
pub fn clean_timezone(tz: &str) -> Result<String> {
    let t = tz.trim();
    let zone: chrono_tz::Tz = t
        .parse()
        .ok()
        .filter(|_| !t.is_empty() && t.len() <= 64)
        .ok_or_else(|| invalid("The timezone is not an IANA name, like Europe/London."))?;
    Ok(zone.name().to_string())
}

fn clean_workspace_name(s: &str) -> Result<String> {
    let t = s.trim();
    if t.is_empty() || t.chars().count() > 80 || t.chars().any(char::is_control) {
        return Err(invalid("Give the workspace a name of at most 80 characters."));
    }
    Ok(t.to_string())
}

/// What Settings → Workspace may change. A field left out stays.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
}

/// Renames the workspace and/or sets its timezone: one `workspace updated`
/// event. Who may do it (owners and admins) is the caller's check.
pub fn update(w: &mut W<'_>, patch: &WorkspacePatch) -> Result<()> {
    require_workspace(w)?;
    let id = w.workspace_id.clone();
    let old = fields::read(w.tx, "workspace", fields::WORKSPACE, &id)?.ok_or(Error::NotFound("workspace"))?;
    let mut new: Map<String, Value> = old.clone();
    if let Some(n) = &patch.name {
        new.insert("name".into(), Value::String(clean_workspace_name(n)?));
    }
    if let Some(tz) = &patch.timezone {
        new.insert("timezone".into(), Value::String(clean_timezone(tz)?));
    }
    let changes = fields::diff(fields::WORKSPACE, &old, &new);
    if !changes.is_empty() {
        fields::apply(w.tx, "workspace", fields::WORKSPACE, &id, &changes, &w.at)?;
        w.event("workspace", &id, None, "updated", &changes)?;
    }
    Ok(())
}

/// Sets the acting person's own timezone (None or blank: follow the
/// workspace's): one `user updated` event.
pub fn set_my_timezone(w: &mut W<'_>, tz: Option<&str>) -> Result<()> {
    require_workspace(w)?;
    let id = w.actor_id.clone().ok_or_else(|| Error::Forbidden("Sign in first.".into()))?;
    let old = fields::read(w.tx, "user", fields::USER, &id)?.ok_or(Error::NotFound("person"))?;
    let value = match tz.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => Value::String(clean_timezone(t)?),
        None => Value::Null,
    };
    let mut new = old.clone();
    new.insert("timezone".into(), value);
    let changes = fields::diff(fields::USER, &old, &new);
    if !changes.is_empty() {
        fields::apply(w.tx, "user", fields::USER, &id, &changes, &w.at)?;
        w.event("user", &id, None, "updated", &changes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::clean_timezone;

    #[test]
    fn timezones_are_iana_names() {
        assert_eq!(clean_timezone(" Europe/London ").unwrap(), "Europe/London");
        assert_eq!(clean_timezone("UTC").unwrap(), "UTC");
        assert_eq!(clean_timezone("Asia/Kolkata").unwrap(), "Asia/Kolkata");
        for bad in ["", "Mars/Olympus", "Europe/London; DROP", "GMT+5:30", "../etc/passwd"] {
            assert!(clean_timezone(bad).is_err(), "{bad}");
        }
    }
}

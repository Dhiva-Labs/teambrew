//! The slice's one content write: the offline-copies policy (D20), a
//! `workspace` `updated` event like any other workspace edit. Owners and
//! admins set it (the server slice's role check guards the route that calls
//! this; Admin → Workspace renders it).

use serde_json::{Map, Value};

use super::authority::level::POLICIES;
use crate::error::{Error, Result, invalid};
use crate::service::{W, fields, require_workspace};

/// Sets "Offline copies on members' computers" (`not_allowed`, `read_only`
/// or `members_choose`) and the optional courtesy lock after N days without
/// contact (None clears it). Fields left out stay as they are.
pub fn set_policy(w: &mut W<'_>, patch: &Map<String, Value>) -> Result<()> {
    require_workspace(w)?;
    let id = w.workspace_id.clone();
    let old = fields::read(w.tx, "workspace", fields::WORKSPACE, &id)?.ok_or(Error::NotFound("workspace"))?;
    let mut new = old.clone();
    for (k, v) in patch {
        match k.as_str() {
            "offline_copies" => {
                let s = v.as_str().filter(|s| POLICIES.contains(s));
                let s = s.ok_or_else(|| invalid("offline_copies is not_allowed, read_only or members_choose"))?;
                new.insert(k.clone(), Value::String(s.to_string()));
            }
            "offline_max_days" => match v {
                Value::Null => {
                    new.insert(k.clone(), Value::Null);
                }
                Value::Number(n) if n.as_i64().is_some_and(|d| (1..=365).contains(&d)) => {
                    new.insert(k.clone(), v.clone());
                }
                _ => return Err(invalid("offline_max_days is a number of days from 1 to 365, or null")),
            },
            other => return Err(invalid(format!("{other} cannot be changed here"))),
        }
    }
    let changes = fields::diff(fields::WORKSPACE, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "workspace", fields::WORKSPACE, &id, &changes, &w.at)?;
    w.event("workspace", &id, None, "updated", &changes)?;
    Ok(())
}

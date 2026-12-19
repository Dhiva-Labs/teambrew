//! First launch: the workspace and its owner. On a desktop the owner has no
//! sign-in; the launch secret stands for them (plan, section 2.1).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{W, fields};
use crate::clock;
use crate::error::{Error, Result, invalid};

#[derive(Debug, Deserialize)]
pub struct SetupInput {
    pub your_name: String,
    pub workspace_name: String,
    #[serde(default)]
    pub timezone: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SetupResult {
    pub workspace_id: String,
    pub owner_id: String,
}

pub const PERSON_COLOURS: &[&str] = &["#E8D9C4", "#CFE0D8", "#DCD3EC", "#F1D4C2", "#CBDDF0"];

fn clean_name(s: &str, what: &str, max: usize) -> Result<String> {
    let t = s.trim();
    if t.is_empty() {
        return Err(invalid(format!("{what} is required")));
    }
    if t.chars().count() > max {
        return Err(invalid(format!("{what} is longer than {max} characters")));
    }
    if t.chars().any(char::is_control) {
        return Err(invalid(format!("{what} has control characters")));
    }
    Ok(t.to_string())
}

pub fn setup(w: &mut W<'_>, input: &SetupInput) -> Result<SetupResult> {
    if !w.workspace_id.is_empty() {
        return Err(Error::Conflict("this workspace is already set up".into()));
    }
    let name = clean_name(&input.your_name, "Your name", 80)?;
    let ws_name = clean_name(&input.workspace_name, "Workspace name", 80)?;
    let tz = input.timezone.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("UTC");
    if tz.len() > 64 || !tz.chars().all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c)) {
        return Err(invalid("timezone is not an IANA name"));
    }

    let workspace_id = clock::new_id();
    let owner_id = clock::new_id();
    w.workspace_id = workspace_id.clone();
    // The person setting up is the actor of their own creation.
    w.actor_id = Some(owner_id.clone());

    let ws: Map<String, Value> =
        json!({ "name": ws_name, "timezone": tz, "working_days": "1,2,3,4,5", "offline_copies": "members_choose" })
            .as_object()
            .cloned()
            .expect("object");
    fields::insert(
        w.tx,
        "workspace",
        fields::WORKSPACE,
        &ws,
        &[
            ("id", workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("workspace", &workspace_id, None, "created", &fields::created(fields::WORKSPACE, &ws))?;

    let user: Map<String, Value> =
        json!({ "name": name, "colour": PERSON_COLOURS[0], "timezone": tz }).as_object().cloned().expect("object");
    let access: Map<String, Value> =
        json!({ "role": "owner", "can_sign_in": false, "disabled": false }).as_object().cloned().expect("object");
    let mut row = user.clone();
    row.extend(access.clone());
    let all: Vec<_> = fields::logged_columns("user");
    fields::insert(
        w.tx,
        "user",
        &all,
        &row,
        &[
            ("id", owner_id.clone().into()),
            ("workspace_id", workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("user", &owner_id, None, "created", &fields::created(fields::USER, &user))?;
    w.event("user_access", &owner_id, None, "updated", &fields::created(fields::USER_ACCESS, &access))?;

    Ok(SetupResult { workspace_id, owner_id })
}

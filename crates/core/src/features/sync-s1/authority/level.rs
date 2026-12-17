//! Who may keep a copy, and at what level (SYNC.md, 5.1; plan, D20 and
//! section 8). [`copy_level`] is the only place that decides it, and every
//! device call runs it.
//!
//! | The person | Level |
//! |---|---|
//! | guest | none: `guest` |
//! | disabled or deleted, or `can_sign_in = 0` | none: `disabled` or `no_sign_in` |
//! | owner, admin or member, policy `not_allowed` | none: `policy` |
//! | owner, admin or member, policy `read_only` | read-only |
//! | owner, admin or member, policy `members_choose` | read and edit |
//!
//! The policy covers owners and admins as well as members: the plain reading
//! of section 8 of the plan, and the safer default (SYNC.md, 5.1 and 15.1).

use rusqlite::{Connection, OptionalExtension};

use crate::error::Result;
use crate::features::sync_s1::protocol::{Level, NoCopy};

/// The offline-copies policy values (D20). The default is members_choose.
pub const POLICIES: &[&str] = &["not_allowed", "read_only", "members_choose"];

pub fn policy(c: &Connection) -> Result<String> {
    Ok(c
        .query_row("SELECT offline_copies FROM workspace LIMIT 1", [], |r| r.get::<_, String>(0))
        .optional()?
        .unwrap_or_else(|| "members_choose".into()))
}

/// What `user_id` may keep, or why not.
pub fn copy_level(c: &Connection, user_id: &str) -> Result<std::result::Result<Level, NoCopy>> {
    let row: Option<(String, bool, bool, Option<String>)> = c
        .query_row("SELECT role, disabled, can_sign_in, deleted_at FROM user WHERE id = ?1", [user_id], |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get::<_, i64>(2)? != 0, r.get(3)?))
        })
        .optional()?;
    let Some((role, disabled, can_sign_in, deleted_at)) = row else {
        return Ok(Err(NoCopy::Disabled));
    };
    if role == "guest" {
        return Ok(Err(NoCopy::Guest));
    }
    if disabled || deleted_at.is_some() {
        return Ok(Err(NoCopy::Disabled));
    }
    if !can_sign_in {
        return Ok(Err(NoCopy::NoSignIn));
    }
    Ok(match policy(c)?.as_str() {
        "not_allowed" => Err(NoCopy::Policy),
        "read_only" => Ok(Level::ReadOnly),
        _ => Ok(Level::ReadEdit),
    })
}

/// The person's access_version (schema step 11): it goes up on any change
/// of role, membership, guest status, sign-in or disabling.
pub fn access_version(c: &Connection, user_id: &str) -> Result<i64> {
    Ok(c.query_row("SELECT access_version FROM user WHERE id = ?1", [user_id], |r| r.get(0)).optional()?.unwrap_or(0))
}

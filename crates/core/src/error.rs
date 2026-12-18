use std::fmt;

/// Every failure the core reports. The API maps each kind to one status code.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The request is malformed or breaks a rule; the message says which.
    #[error("{0}")]
    Invalid(String),
    #[error("{0} not found")]
    NotFound(&'static str),
    /// It clashes with the current state (a used key, a reused client_op_id).
    #[error("{0}")]
    Conflict(String),
    /// The program will not do this here (wrong mode, newer schema, locked).
    #[error("{0}")]
    Refused(String),
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// Who asks may not do this (a role check on a team server); the
    /// message says why. The API answers 403.
    #[error("{0}")]
    Forbidden(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub fn invalid(msg: impl fmt::Display) -> Error {
    Error::Invalid(msg.to_string())
}

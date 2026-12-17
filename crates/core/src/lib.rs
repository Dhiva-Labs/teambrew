//! Crewline's core: storage, the one write path and its activity log,
//! upgrades, backups, and the HTTP API the desktop window and (from M1)
//! browsers use.

pub mod clock;
pub mod config;
pub mod db;
pub mod error;
pub mod health;
pub mod ops;
pub mod service;
pub mod api;

pub use error::{Error, Result};

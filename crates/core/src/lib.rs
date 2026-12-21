//! Teambrew's core: storage, the one write path and its activity log,
//! upgrades, backups, and the HTTP API the desktop window and (from M1)
//! browsers use.

pub mod api;
pub mod clock;
pub mod config;
pub mod db;
pub mod error;
pub mod features;
pub mod health;
pub mod ops;
pub mod platform;
pub mod service;

pub use error::{Error, Result};

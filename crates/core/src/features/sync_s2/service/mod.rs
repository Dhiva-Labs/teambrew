//! S2's service layer: the only code of this slice that writes content
//! tables (tests/one_write_path.rs).
//!
//! - [`catalogue`]: the named commands, run on an authority or a working copy.
//! - [`fallback`]: stand-ins for the schedule and team writes, until those
//!   slices are merged.

pub mod catalogue;
pub mod fallback;

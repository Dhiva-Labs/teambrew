//! The team slice's part of the one write path (docs/dev/SLICES.md). Content
//! writes go through `W` and `W::event`, like `service/task.rs`; `notify`
//! writes only the slice's own tables, which are not content.

pub mod board;
pub mod comments;
pub mod lead;
pub mod notify;
pub mod people;
pub mod revert;

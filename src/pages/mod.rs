//! What the pages show and where their cursors are — decisions only, with no widget and no window, so
//! each can be tested without one. [`crate::ui`] draws them and [`crate::app`] moves them.

pub mod collections;
pub mod focus;
pub mod grid;
pub mod saves;
pub mod search;
pub mod view_model;

//! One step of the cursor — what a key, a D-pad and a stick all come down to, and what every page's
//! cursor is moved by.
//!
//! On its own rather than with the app's messages, so the cursors and the gamepad reader can speak
//! of a direction without depending on the interface.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

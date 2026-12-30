//! Cursor navigation between playthroughs and their snapshots.

use crate::input::Direction;

/// Which of the page's two lists the cursor is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    /// The game's channels.
    #[default]
    Channels,
    /// One channel's snapshots.
    History,
}

/// The page's cursor: which list it is in, and a row in each — the channel row kept while reading a
/// channel's history, so coming back out lands where it went in.
#[derive(Debug, Clone, Default)]
pub struct SavesFocus {
    pub level: Level,
    channel: usize,
    snapshot: usize,
}

impl SavesFocus {
    /// Open on the channels, at the top.
    pub fn opening() -> Self {
        Self::default()
    }

    /// The row the cursor is on in the list it is in, among `rows` many.
    pub fn row(&self, rows: usize) -> usize {
        let row = match self.level {
            Level::Channels => self.channel,
            Level::History => self.snapshot,
        };
        row.min(rows.saturating_sub(1))
    }

    /// Which channel is open, whatever list the cursor is in.
    pub fn channel(&self, channels: usize) -> usize {
        self.channel.min(channels.saturating_sub(1))
    }

    /// Up and Down walk the list the cursor is in; Left and Right move between the two, since a
    /// channel's history reads as being to the right of it. Answers whether anything moved.
    pub fn step(&mut self, direction: Direction, rows: usize) -> bool {
        let before = (self.level, self.row(rows));
        let now = self.row(rows);
        let row = match self.level {
            Level::Channels => &mut self.channel,
            Level::History => &mut self.snapshot,
        };
        match direction {
            Direction::Up => *row = now.saturating_sub(1),
            Direction::Down => *row = (now + 1).min(rows.saturating_sub(1)),
            Direction::Left => self.level = Level::Channels,
            Direction::Right => self.level = Level::History,
        }
        before != (self.level, self.row(rows))
    }

    /// Go into the open channel's history. The row is not reset here but in [`SavesFocus::show`],
    /// which knows whether the channel changed — so coming back out and in again lands where it
    /// was, and opening another playthrough starts at its newest.
    pub fn enter(&mut self) {
        self.level = Level::History;
    }

    /// Back out to the channels.
    pub fn leave(&mut self) {
        self.level = Level::Channels;
    }

    /// Open a channel — where a click on its row landed.
    pub fn show(&mut self, channel: usize) {
        if self.channel != channel {
            self.snapshot = 0;
        }
        self.channel = channel;
    }

    /// Put the cursor on a row of the list it is in.
    pub fn focus(&mut self, row: usize) {
        match self.level {
            Level::Channels => self.channel = row,
            Level::History => self.snapshot = row,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_keeps_its_channel_row_while_reading_that_channels_history() {
        let mut focus = SavesFocus::opening();
        assert_eq!(focus.level, Level::Channels);
        assert!(focus.step(Direction::Down, 3));
        assert!(focus.step(Direction::Down, 3));
        assert!(!focus.step(Direction::Down, 3), "clamped at the end");
        assert_eq!(focus.channel(3), 2);

        focus.enter();
        assert_eq!((focus.level, focus.row(9)), (Level::History, 0), "a history opens at its newest");
        assert!(focus.step(Direction::Down, 9));
        assert_eq!(focus.row(9), 1);
        assert_eq!(focus.channel(3), 2, "the channel stays open while its history is read");

        focus.leave();
        assert_eq!(focus.row(3), 2, "and the channel row comes back");
        // The snapshot row survives going out and in again: the same channel is still open.
        focus.enter();
        assert_eq!(focus.row(9), 1);
    }

    #[test]
    fn opening_another_channel_starts_its_history_at_the_newest() {
        let mut focus = SavesFocus::opening();
        focus.enter();
        focus.step(Direction::Down, 9);
        assert_eq!(focus.row(9), 1);
        focus.show(2);
        assert_eq!(focus.channel(3), 2);
        assert_eq!(focus.row(9), 0, "another channel's history is not read from the last one's row");
    }

    #[test]
    fn a_row_is_clamped_into_a_shorter_list_without_being_forgotten() {
        let mut focus = SavesFocus::opening();
        focus.enter();
        for _ in 0..5 {
            focus.step(Direction::Down, 9);
        }
        assert_eq!(focus.row(9), 5);
        assert_eq!(focus.row(2), 1, "clamped for a shorter list");
        assert_eq!(focus.row(9), 5, "and not lost by having been");
    }

    #[test]
    fn left_and_right_move_between_the_channels_and_the_history() {
        let mut focus = SavesFocus::opening();
        assert!(focus.step(Direction::Right, 4));
        assert_eq!(focus.level, Level::History);
        assert!(!focus.step(Direction::Right, 4), "already there");
        assert!(focus.step(Direction::Left, 3));
        assert_eq!(focus.level, Level::Channels);
    }
}

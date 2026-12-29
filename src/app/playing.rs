//! Playing a game — see [`crate::launch`].

use super::*;
use crate::ui::picker::Row;

#[derive(Default)]
pub(super) struct Playback {
    /// The game being played, from the press until its save has gone back up. One at a time: two
    /// emulators would fight over the screen and the pad, and two syncs over one save.
    pub(super) rom_id: Option<i64>,
    /// How to ask the game being played to close, while there is one.
    stop: Option<crate::launch::Stop>,
    /// Asked to close while a game ran: the window goes once the game's closing is seen to.
    closing: bool,
    /// The game being handed to its emulator, or back, while its saves move — see [`Handover`].
    pub(super) handover: Option<Handover>,
}

impl Playback {
    fn begin(&mut self, rom_id: i64) -> crate::launch::Stop {
        let stop = crate::launch::Stop::default();
        self.rom_id = Some(rom_id);
        self.stop = Some(stop.clone());
        // Acknowledge the press while the BIOS and saves are being prepared.
        self.handover = Some(Handover::new(rom_id, false));
        stop
    }

    /// The session ended. Return whether the window was asked to close with it.
    fn finish(&mut self) -> bool {
        std::mem::take(self).closing
    }
}

impl App {
    /// The keys and buttons that answer a waiting conflict: Left and Right pick a side, confirm sends
    /// it, back keeps the newer. None for anything else, which goes on as usual.
    pub(super) fn answer_conflict(&mut self, message: &Message) -> Option<Task<Message>> {
        use crate::input::gamepad::Pad;
        use crate::sync::Choice;
        let pending = self.conflict.as_mut()?;
        let pick = |keep: Choice| if keep == Choice::Local { Choice::Remote } else { Choice::Local };
        let send = match message {
            Message::Nav(Direction::Left | Direction::Right) | Message::Pad(Pad::Nav(Direction::Left | Direction::Right)) => {
                pending.keep = pick(pending.keep);
                return Some(Task::none());
            }
            Message::Activate | Message::Pad(Pad::Confirm) => pending.keep,
            Message::Dismiss | Message::Pad(Pad::Back) => pending.conflict.newer,
            Message::ConflictChosen(choice) => *choice,
            _ => return None,
        };
        let pending = self.conflict.take()?;
        pending.reply.send(send);
        let title = self.title_of(pending.rom_id);
        let side = if send == Choice::Local { "this device's" } else { "RomM's" };
        self.say(format!("\"{title}\": keeping {side} {}.", pending.conflict.name));
        Some(Task::none())
    }

    /// Play a game that is on this device — see [`crate::launch::play`].
    pub(super) fn play(&mut self, rom_id: i64) -> Task<Message> {
        if let Some(other) = self.playback.rom_id {
            // A press while a launch is getting ready, or while the app is back up between a game
            // closing and its save going up. Either way the first one is not finished.
            self.say(format!("\"{}\" is still running.", self.title_of(other)));
            return Task::none();
        }
        let title = self.title_of(rom_id);
        let Some(installed) = self.downloads.installed(rom_id).cloned() else {
            self.say(format!("\"{title}\" isn't on this device — download it first."));
            return Task::none();
        };
        let stop = self.playback.begin(rom_id);
        let ctx = self.launch_context();
        let settings = self.settings.clone();
        Task::run(
            iced::stream::channel(2, move |mut output: Sender<crate::launch::Event>| async move {
                let mut stages = output.clone();
                // A save changed on both sides is put to the window, and the sync waits for the
                // answer — the newer side if the window has gone.
                let asks = output.clone();
                let resolver: crate::sync::Resolver = std::sync::Arc::new(move |conflict: crate::sync::Conflict| {
                    let mut asks = asks.clone();
                    Box::pin(async move {
                        let newer = conflict.newer;
                        let (reply, answer) = futures::channel::oneshot::channel();
                        let event = crate::launch::Event::Conflict(rom_id, conflict, crate::launch::Reply::new(reply));
                        if asks.send(event).await.is_err() {
                            return newer;
                        }
                        answer.await.unwrap_or(newer)
                    })
                });
                // The once-a-game question about slots this device has and the channel's bank has
                // not. Nobody there means sharing them, which is what the engine assumes.
                let shares = output.clone();
                let sharer: crate::sync::channels::Sharer = std::sync::Arc::new(move |new: crate::sync::channels::NewSlots| {
                    let mut shares = shares.clone();
                    Box::pin(async move {
                        let (reply, answer) = futures::channel::oneshot::channel();
                        let event = crate::launch::Event::NewSlots(rom_id, new, crate::launch::SharerReply::new(reply));
                        if shares.send(event).await.is_err() {
                            return true;
                        }
                        answer.await.unwrap_or(true)
                    })
                });
                let play = crate::launch::play(ctx, settings, installed, stop, move |stage| {
                    let _ = stages.try_send(match stage {
                        crate::launch::Stage::Running => crate::launch::Event::Running(rom_id),
                        crate::launch::Stage::Saving => crate::launch::Event::Saving(rom_id),
                    });
                });
                // Ended is what gives the pad back and lets another game start, so it is sent even
                // when the launch panics part way — otherwise the app would wait on a game that is
                // not running, ignoring the pad, for the rest of the session.
                let asked = crate::sync::channels::with_sharer(sharer, crate::sync::with_resolver(resolver, play));
                let result = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(asked))
                    .await
                    .unwrap_or_else(|_| Err("Deckhand hit a fault while starting it".into()));
                let _ = output.send(crate::launch::Event::Ended(rom_id, result)).await;
            }),
            Message::LaunchEvent,
        )
    }

    /// Asked to close by a signal. With no game running, the window goes. With one, the game is asked
    /// to close first, the way its own Quit would, and the window goes once its saves have gone up —
    /// or been left in its marker for the next start (see `crate::launch::playing`). Asked again meanwhile,
    /// it goes at once: the marker has it.
    pub(super) fn stop_asked(&mut self) -> Task<Message> {
        match &self.playback.stop {
            Some(stop) if !self.playback.closing => {
                stop.ask();
                self.playback.closing = true;
                Task::none()
            }
            _ => iced::exit(),
        }
    }

    /// Step aside while a game runs, and come back with what happened when it ends.
    pub(super) fn on_launch_event(&mut self, event: crate::launch::Event) -> Task<Message> {
        use crate::launch::Event;
        match event {
            Event::Conflict(rom_id, conflict, reply) => {
                let keep = conflict.newer;
                self.conflict = Some(PendingConflict { rom_id, conflict, reply, keep });
                Task::none()
            }
            Event::NewSlots(rom_id, new, reply) => {
                let slots: Vec<String> = new
                    .slots
                    .iter()
                    .map(|slot| crate::sync::states::slot_named(slot).map_or_else(|| format!("slot {slot}"), crate::sync::states::Slot::in_words))
                    .collect();
                self.pick = Some(PendingPick {
                    picker: crate::ui::picker::Picker {
                        title: "Add this device's save states to the playthrough?".into(),
                        note: format!(
                            "\"{}\" has {} on this device that its playthrough on RomM doesn't: {}. Added, they go up with \
                             the save and your other devices take them too. Left out, they stay here and nowhere else — and \
                             this is asked once a game, not once a sync.",
                            self.title_of(rom_id),
                            if slots.len() == 1 { "a save state" } else { "save states" },
                            slots.join(", "),
                        ),
                        rows: vec![
                            Row::new("Add them", "They become part of the playthrough"),
                            Row::new("Leave them here", "They stay on this device only"),
                        ],
                        cursor: 0,
                    },
                    then: Then::ShareNewSlots { reply },
                });
                Task::none()
            }
            Event::Running(rom_id) => {
                self.playback.handover = None;
                self.say(format!(
                    "Playing \"{}\" — its save goes up to RomM when it closes.",
                    self.title_of(rom_id)
                ));
                // The window is left alone: the emulator opens its own on top. Minimising this one
                // is what the Kotlin app does, but on Wayland a window can minimise itself and never
                // come back, which would strand the app behind the game it launched.
                Task::none()
            }
            Event::Saving(rom_id) => {
                // The window to the front for it: the game's has gone, and quitting this one now
                // would cut its save short.
                self.playback.handover = Some(Handover::new(rom_id, true));
                iced::window::latest().and_then(iced::window::gain_focus)
            }
            Event::Ended(rom_id, result) => {
                self.watch.rebase();
                // Asked to close while the game ran: it has, and what its closing owed is done or left
                // in its marker, so the window goes too.
                if self.playback.finish() {
                    return iced::exit();
                }
                // The sync around the game has moved its saves; the counts and the page follow.
                // They are kept by the game's tile, whichever build of it was played.
                let tile = self.game_of(rom_id).map_or(rom_id, |g| g.rom_id);
                let refresh = match &self.screen {
                    Screen::Browsing(Route::Detail { rom_id: open, .. } | Route::Saves { rom_id: open, .. }) if *open == tile => {
                        self.load_saves(tile)
                    }
                    _ => {
                        self.saves.invalidate(tile);
                        Task::none()
                    }
                };
                let title = self.title_of(rom_id);
                // What the sync after the game did: where the saves icon stands now, unless a sync of
                // every save is under way, whose answer is newer.
                let report = result.as_ref().ok().and_then(|session| session.report.clone()).map(|mut report| {
                    self.name_games(&mut report);
                    report
                });
                let pictureless = report.as_ref().is_some_and(|r| r.pictureless > 0);
                if let Some(report) = report {
                    self.sync.after_play(report);
                }
                let no_emulator = matches!(&result, Err(why) if why == crate::emulators::NO_EMULATOR);
                let no_switch_emulator = matches!(&result, Err(why) if why == crate::emulators::NO_SWITCH_EMULATOR);
                let mut for_you = Task::none();
                let words = match result {
                    Err(why) => format!("\"{title}\" could not be launched: {why}."),
                    Ok(session) => {
                        // *Continue playing* follows last_played, which RomM has just moved; mirrored
                        // here so it says so before the next sync.
                        if let Some(when) = session.played_at {
                            self.downloads.mark_played(rom_id, &when);
                            let rom = self.downloads.rom_of(rom_id);
                            Arc::make_mut(&mut self.library).mark_played(rom, when);
                            self.rebuild_shelves();
                            // And so do RomM's picks.
                            for_you = self.load_for_you(true);
                        }
                        let mut parts = Vec::new();
                        if !session.exit.success {
                            let code = session.exit.code.map_or_else(|| "a signal".to_string(), |c| format!("code {c}"));
                            parts.push(match session.exit.last_line {
                                Some(line) => format!("it exited with {code}: {line}"),
                                None => format!("it exited with {code}"),
                            });
                        }
                        parts.extend(session.notes);
                        if parts.is_empty() {
                            format!("Back from \"{title}\".")
                        } else {
                            format!("Back from \"{title}\" — {}.", parts.join("; "))
                        }
                    }
                };
                self.say(words);
                // Nothing to start it with: RetroDECK is offered, where it can be installed — or Eden, for
                // a Switch game, which RetroDECK cannot play. A state of it went up without a picture:
                // RetroArch's state pictures are.
                let retrodeck = if no_emulator {
                    self.look_for_retrodeck(Offering::NoEmulator)
                } else if no_switch_emulator {
                    self.look_for_eden(Some(rom_id))
                } else {
                    Task::none()
                };
                let pictures = if pictureless { self.offer_state_pictures() } else { Task::none() };
                let old = self.explain_old_records();
                // Back to the front for the result. A compositor may refuse; then it is one click away.
                Task::batch([iced::window::latest().and_then(iced::window::gain_focus), refresh, for_you, retrodeck, pictures, old])
            }
        }
    }
}

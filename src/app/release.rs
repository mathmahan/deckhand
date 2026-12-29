//! Deckhand's own updates — see [`crate::release`].

use super::*;

pub(super) struct Updates {
    /// Where Deckhand's own update stands — see [`crate::release`].
    pub(super) status: crate::release::Status,
    /// The repository Deckhand's own releases are read from: [`crate::release::REPOSITORY`], or a
    /// test's.
    repository: &'static str,
    /// The version the banner last announced, so asking again every six hours does not say it again.
    announced: Option<String>,
    /// The AppImage this runs from, which an update replaces. None for any other build.
    pub(super) appimage: Option<std::path::PathBuf>,
}

impl Updates {
    pub(super) fn new(real: bool) -> Self {
        Self {
            status: crate::release::Status::Unasked,
            repository: crate::release::REPOSITORY,
            announced: None,
            appimage: real.then(crate::release::running_appimage).flatten(),
        }
    }
}

impl App {
    /// Ask the repository for its newest release.
    pub(super) fn check_release(&mut self) -> Task<Message> {
        use crate::release::Status;
        match self.updates.status {
            Status::Checking | Status::Installing(..) | Status::Installed(_) => return Task::none(),
            // Asked again behind what is on show: a newer version stays offered meanwhile.
            Status::Out(_) => {}
            _ => self.updates.status = Status::Checking,
        }
        let api = crate::release::latest_url(self.updates.repository);
        Task::perform(async move { crate::release::check(&api).await }, Message::ReleaseChecked)
    }

    pub(super) fn on_release_checked(&mut self, result: Result<crate::release::Release, String>) -> Task<Message> {
        use crate::release::Status;
        // An answer that was in flight does not undo an install under way, or done.
        if matches!(self.updates.status, Status::Installing(..) | Status::Installed(_)) {
            return Task::none();
        }
        self.updates.status = match (result, std::mem::take(&mut self.updates.status)) {
            (Ok(release), _) if release.is_newer() => {
                // Said once a version, not every six hours.
                if self.updates.announced.as_deref() != Some(release.version.as_str()) {
                    self.updates.announced = Some(release.version.clone());
                    if self.banner.is_none() {
                        self.say(self.release_news(&release));
                    }
                }
                Status::Out(Box::new(release))
            }
            (Ok(_), _) => Status::Current,
            // Asking again and failing changes nothing about what is out.
            (Err(_), Status::Out(release)) => Status::Out(release),
            (Err(why), _) => Status::Failed(why, None),
        };
        Task::none()
    }

    /// What the banner says of a new version: where to get it.
    pub(super) fn release_news(&self, release: &crate::release::Release) -> String {
        if self.updates.appimage.is_some() && release.appimage.is_some() {
            format!("Deckhand {} is out — Settings ▸ About ▸ Updates installs it.", release.version)
        } else {
            format!("Deckhand {} is out — {}", release.version, crate::release::releases_page(self.updates.repository))
        }
    }

    /// Confirm on the Updates row: ask, install or restart, whichever is next.
    pub(super) fn press_updates(&mut self) -> Task<Message> {
        use crate::release::Status;
        match self.updates.status.clone() {
            Status::Unasked | Status::Current | Status::Failed(_, None) => self.check_release(),
            Status::Out(release) | Status::Failed(_, Some(release)) => self.install_release(release),
            Status::Checking | Status::Installing(..) => Task::none(),
            Status::Installed(_) => self.restart(),
        }
    }

    /// Fetch a release's AppImage and put it in place of the one running.
    pub(super) fn install_release(&mut self, release: Box<crate::release::Release>) -> Task<Message> {
        use crate::release::{Event, Status};
        let Some(target) = self.updates.appimage.clone() else {
            self.say(format!(
                "Deckhand {} is out. This copy is not an AppImage, so it is updated by hand: {}",
                release.version,
                crate::release::releases_page(self.updates.repository)
            ));
            return Task::none();
        };
        if release.appimage.is_none() {
            self.say(format!(
                "Deckhand {} has no AppImage for this machine: {}",
                release.version,
                crate::release::releases_page(self.updates.repository)
            ));
            return Task::none();
        }
        self.updates.status = Status::Installing(release.clone(), 0.0);
        Task::run(
            iced::stream::channel(8, move |mut output: Sender<Event>| async move {
                let mut progress = output.clone();
                let result = crate::release::install(&release, &target, |fraction| {
                    // Dropped rather than awaited when the UI is behind: only the latest one matters.
                    let _ = progress.try_send(Event::Progress(fraction));
                })
                .await;
                let _ = output.send(Event::Done(result)).await;
            }),
            Message::ReleaseEvent,
        )
    }

    pub(super) fn on_release_event(&mut self, event: crate::release::Event) -> Task<Message> {
        use crate::release::{Event, Status};
        let Status::Installing(release, _) = &self.updates.status else { return Task::none() };
        let release = release.clone();
        match event {
            Event::Progress(fraction) => self.updates.status = Status::Installing(release, fraction),
            Event::Done(Ok(())) => {
                self.say(format!(
                    "Deckhand {} is in place. Restart it from Settings ▸ About ▸ Updates, or it starts next time.",
                    release.version
                ));
                self.updates.status = Status::Installed(release);
            }
            Event::Done(Err(why)) => {
                self.say(format!("Deckhand {} could not be installed: {why}", release.version));
                self.updates.status = Status::Failed(why, Some(release));
            }
        }
        Task::none()
    }

    /// Start the version just installed and close this one — unless that would cut something short.
    pub(super) fn restart(&mut self) -> Task<Message> {
        let busy = if let Some(rom_id) = self.playback.rom_id {
            Some(format!("\"{}\" is still running — restart once it is done.", self.title_of(rom_id)))
        } else if self.sync.running() {
            Some("A save sync is running — restart once it is done.".to_string())
        } else if self.downloads.working() {
            Some("A download is running — restart once it is done, or it starts over.".to_string())
        } else {
            None
        };
        if let Some(busy) = busy {
            self.say(busy);
            return Task::none();
        }
        let Some(target) = self.updates.appimage.clone() else { return Task::none() };
        match crate::release::relaunch(&target) {
            Ok(()) => iced::exit(),
            Err(e) => {
                self.say(format!("The new version could not be started: {e}"));
                Task::none()
            }
        }
    }
}

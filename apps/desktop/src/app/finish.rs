//! Tells the user which chat finished: a sound and a bell on its row and tab, until they look at
//! it. A chat is a session or a whole multi-session.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use xade_core::{SessionId, SessionStatus};

use super::{App, View};
use crate::sound::FinishSound;
use crate::workspace::WindowKind;

/// How long a chat must stay quiet to count as finished: a queued message or the next member of
/// a team starts within it.
const SETTLE: Duration = Duration::from_secs(1);

/// A chat that had a turn running.
#[derive(Default)]
struct Work {
    /// Since when nothing runs in it.
    quiet_since: Option<Instant>,
    /// The user stopped the last turn, so its end is no news.
    stopped: bool,
}

#[derive(Default)]
pub(crate) struct Finishes {
    working: HashMap<WindowKind, Work>,
    /// Finished while the user was elsewhere.
    unseen: HashSet<WindowKind>,
}

impl Finishes {
    /// A turn runs in `kind`.
    pub fn started(&mut self, kind: WindowKind) {
        self.unseen.remove(&kind);
        self.working.insert(kind, Work::default());
    }

    /// A turn of `kind` ended; the chat may still go on.
    pub fn turn_ended(&mut self, kind: WindowKind, stopped: bool) {
        if let Some(work) = self.working.get_mut(&kind) {
            work.stopped = stopped;
        }
    }

    /// What ran in `kind` ended without finishing (a rewind, a closed chat).
    pub fn forget_work(&mut self, kind: WindowKind) {
        self.working.remove(&kind);
    }

    pub fn is_unseen(&self, kind: WindowKind) -> bool {
        self.unseen.contains(&kind)
    }

    /// The chats that finished by `now`, and how long until another may have.
    fn settle(
        &mut self,
        now: Instant,
        busy: impl Fn(WindowKind) -> bool,
    ) -> (Vec<WindowKind>, Option<Duration>) {
        let (mut finished, mut wait) = (Vec::new(), None::<Duration>);
        self.working.retain(|kind, work| {
            if busy(*kind) {
                work.quiet_since = None;
                return true;
            }
            let quiet = now.saturating_duration_since(*work.quiet_since.get_or_insert(now));
            if quiet >= SETTLE {
                if !work.stopped {
                    finished.push(*kind);
                }
                return false;
            }
            let left = SETTLE - quiet;
            wait = Some(wait.map_or(left, |w| w.min(left)));
            true
        });
        (finished, wait)
    }
}

impl App {
    /// The chat session `id` belongs to.
    pub(super) fn chat_of(&self, id: SessionId) -> WindowKind {
        self.sessions
            .get(&id)
            .and_then(|vm| vm.session.multi_session_id)
            .map_or(WindowKind::Session(id), WindowKind::MultiSession)
    }

    fn chat_exists(&self, kind: WindowKind) -> bool {
        match kind {
            WindowKind::Session(id) => self.sessions.contains_key(&id),
            WindowKind::MultiSession(id) => self.multi_sessions.contains_key(&id),
            _ => false,
        }
    }

    /// Whether a turn of `kind` runs, starts, waits for an answer or is still being compared.
    fn chat_works(&self, kind: WindowKind) -> bool {
        self.is_kind_busy(kind)
            || self.sessions.values().any(|vm| {
                self.chat_of(vm.session.id) == kind
                    && (vm.status == SessionStatus::Starting
                        || vm.rewind.settling
                        || vm.rewind.sending)
            })
    }

    /// Plays the finish sound, once for all that finished together, and marks those chats. The
    /// one the user is in needs neither.
    pub(super) fn poll_finishes(&mut self, ctx: &egui::Context, now: Instant) {
        let watched = ctx
            .input(|i| i.focused)
            .then(|| self.focused())
            .flatten()
            .filter(|_| self.view == View::Workspace);
        let mut finishes = std::mem::take(&mut self.finishes);
        finishes.working.retain(|kind, _| self.chat_exists(*kind));
        finishes
            .unseen
            .retain(|kind| Some(*kind) != watched && self.chat_exists(*kind));
        let (finished, wait) = finishes.settle(now, |kind| self.chat_works(kind));
        let elsewhere = finished.into_iter().filter(|kind| Some(*kind) != watched);
        let before = finishes.unseen.len();
        finishes.unseen.extend(elsewhere);
        if finishes.unseen.len() > before {
            self.play_sound(self.config.finish_sound);
        }
        self.finishes = finishes;
        if let Some(wait) = wait {
            ctx.request_repaint_after(wait);
        }
    }

    /// Plays `sound` where the app has a player (the tests have none).
    pub(crate) fn play_sound(&self, sound: FinishSound) {
        if let Some(play) = self.sound.as_ref().filter(|_| sound != FinishSound::Off) {
            play(sound);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: fn() -> WindowKind = || WindowKind::Session(SessionId::new());

    #[test]
    fn a_chat_finishes_once_after_staying_quiet() {
        let (mut f, chat, start) = (Finishes::default(), CHAT(), Instant::now());
        f.started(chat);
        assert_eq!(f.settle(start, |_| true), (vec![], None));
        assert_eq!(f.settle(start, |_| false), (vec![], Some(SETTLE)));
        assert_eq!(f.settle(start + SETTLE, |_| false), (vec![chat], None));
        assert_eq!(f.settle(start + SETTLE * 2, |_| false), (vec![], None));
    }

    #[test]
    fn work_that_goes_on_starts_the_wait_again() {
        let (mut f, chat, start) = (Finishes::default(), CHAT(), Instant::now());
        f.started(chat);
        f.settle(start, |_| false);
        // The next member of a team, or a queued message.
        f.settle(start + SETTLE / 2, |_| true);
        let (finished, _) = f.settle(start + SETTLE, |_| false);
        assert!(finished.is_empty());
        let (finished, _) = f.settle(start + SETTLE * 2, |_| false);
        assert_eq!(finished, [chat]);
    }

    #[test]
    fn a_stopped_turn_is_no_news_but_the_next_one_is() {
        let (mut f, chat, start) = (Finishes::default(), CHAT(), Instant::now());
        f.started(chat);
        f.turn_ended(chat, true);
        f.settle(start, |_| false);
        assert_eq!(f.settle(start + SETTLE, |_| false), (vec![], None));
        f.started(chat);
        f.turn_ended(chat, false);
        f.settle(start, |_| false);
        assert_eq!(f.settle(start + SETTLE, |_| false), (vec![chat], None));
    }
}

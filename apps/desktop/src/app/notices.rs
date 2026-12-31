//! Tells the user which chat wants them and why: it waits for their answer, or it finished. Each
//! reason has its own sound, and marks the chat's row and tab. A chat is a session or a whole
//! multi-session.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use xade_core::{SessionId, SessionStatus, WorkspaceId};

use super::{App, SessionVm, View};
use crate::settings::theme;
use crate::sound::Sound;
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

/// Why a chat wants the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// It waits for an approval or an answer; until it gets one, seen or not.
    NeedsYou,
    /// It finished while the user was elsewhere; until they look at it.
    Finished,
}

impl Notice {
    /// What the sidebar says.
    pub fn label(self) -> &'static str {
        let t = &crate::i18n::t().windows;
        match self {
            Notice::NeedsYou => t.notice_needs_you,
            Notice::Finished => t.notice_finished,
        }
    }

    pub fn color(self) -> egui::Color32 {
        match self {
            Notice::NeedsYou => theme::warn(),
            Notice::Finished => theme::ok(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Notices {
    working: HashMap<WindowKind, Work>,
    /// The requests that waited for an answer at the last look, so each rings once.
    asked: HashSet<(SessionId, String)>,
    /// Finished while the user was elsewhere.
    unseen: HashSet<WindowKind>,
}

impl Notices {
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

    /// Why the chat `kind` wants the user, if it does. Waiting for an answer comes first.
    pub(crate) fn notice(&self, kind: WindowKind) -> Option<Notice> {
        let waits = |vm: &SessionVm| vm.shown_status() == SessionStatus::NeedsApproval;
        let needs_you = match kind {
            WindowKind::Session(id) => self.sessions.get(&id).is_some_and(waits),
            WindowKind::MultiSession(id) => self
                .sessions
                .values()
                .any(|vm| vm.session.multi_session_id == Some(id) && waits(vm)),
            _ => return None,
        };
        if needs_you {
            Some(Notice::NeedsYou)
        } else {
            let unseen = self.notices.unseen.contains(&kind);
            unseen.then_some(Notice::Finished)
        }
    }

    /// The most pressing notice among the chats of a project.
    pub(crate) fn workspace_notice(&self, id: WorkspaceId) -> Option<Notice> {
        let mut found = None;
        for vm in self.sessions.values() {
            if vm.session.workspace_id == id {
                match self.notice(self.chat_of(vm.session.id)) {
                    Some(Notice::NeedsYou) => return Some(Notice::NeedsYou),
                    notice => found = found.or(notice),
                }
            }
        }
        found
    }

    /// Marks the chats that finished and plays one sound for all the news since the last look:
    /// a chat that waits for the user goes before those that finished. The chat the user is in
    /// needs neither.
    pub(super) fn poll_notices(&mut self, ctx: &egui::Context, now: Instant) {
        let watched = ctx
            .input(|i| i.focused)
            .then(|| self.focused())
            .flatten()
            .filter(|_| self.view == View::Workspace);
        let asked: HashSet<(SessionId, String)> = self
            .sessions
            .values()
            .filter(|vm| vm.shown_status() == SessionStatus::NeedsApproval)
            .filter_map(|vm| {
                let request = vm.pending_permission.as_ref()?;
                Some((vm.session.id, request.request_id.clone()))
            })
            .collect();
        let mut notices = std::mem::take(&mut self.notices);
        let needs_you = asked
            .difference(&notices.asked)
            .any(|(id, _)| Some(self.chat_of(*id)) != watched);
        notices.asked = asked;
        notices.working.retain(|kind, _| self.chat_exists(*kind));
        notices
            .unseen
            .retain(|kind| Some(*kind) != watched && self.chat_exists(*kind));
        let (finished, wait) = notices.settle(now, |kind| self.chat_works(kind));
        let elsewhere = finished.into_iter().filter(|kind| Some(*kind) != watched);
        let before = notices.unseen.len();
        notices.unseen.extend(elsewhere);
        let finished = notices.unseen.len() > before;
        self.notices = notices;
        if needs_you && self.config.attention_sound != Sound::Off {
            self.play_sound(&self.config.attention_sound);
        } else if finished {
            self.play_sound(&self.config.finish_sound);
        }
        if let Some(wait) = wait {
            ctx.request_repaint_after(wait);
        }
    }

    /// Plays `sound` where the app has a player (the tests have none).
    pub(crate) fn play_sound(&self, sound: &Sound) {
        if let Some(play) = self.sound.as_ref().filter(|_| *sound != Sound::Off) {
            play(sound.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: fn() -> WindowKind = || WindowKind::Session(SessionId::new());

    #[test]
    fn a_chat_finishes_once_after_staying_quiet() {
        let (mut f, chat, start) = (Notices::default(), CHAT(), Instant::now());
        f.started(chat);
        assert_eq!(f.settle(start, |_| true), (vec![], None));
        assert_eq!(f.settle(start, |_| false), (vec![], Some(SETTLE)));
        assert_eq!(f.settle(start + SETTLE, |_| false), (vec![chat], None));
        assert_eq!(f.settle(start + SETTLE * 2, |_| false), (vec![], None));
    }

    #[test]
    fn work_that_goes_on_starts_the_wait_again() {
        let (mut f, chat, start) = (Notices::default(), CHAT(), Instant::now());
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
        let (mut f, chat, start) = (Notices::default(), CHAT(), Instant::now());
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

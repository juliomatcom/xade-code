//! Which session wrote a file. Sessions share one live folder and files carry no author, so the
//! ledger keeps when each session's tool calls ran: a file belongs to the call that was open
//! when it was written. Tool names and shell commands are never read.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use xade_core::SessionId;

/// How late a call may be announced after it started (the kernel's file clock also lags by a
/// few milliseconds).
const SLACK: Duration = Duration::from_millis(50);
/// A file changed earlier than this before its call was announced is not logged.
const LATE_LIMIT: Duration = Duration::from_secs(3);
/// How long a finished turn is kept for the comparison that runs after it.
const KEEP: Duration = Duration::from_secs(60);

/// Whose change a file is, for the session asking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Owner {
    #[default]
    Own,
    /// This session wrote it, or may have, and so did another.
    Shared,
    Other,
    /// Changed while no session's call was open: the user, another app or a background process.
    Unknown,
}

struct Call {
    session: SessionId,
    root: PathBuf,
    id: String,
    start: SystemTime,
    end: Option<SystemTime>,
    /// Files the call's input names.
    paths: Vec<PathBuf>,
    /// Made by a subagent.
    nested: bool,
    /// Ran a subagent whose own calls are recorded: those say what it wrote.
    container: bool,
    /// Not allowed to run yet.
    waiting: bool,
}

struct Turn {
    session: SessionId,
    root: PathBuf,
    start: SystemTime,
    end: Option<SystemTime>,
}

/// A successful call that named a file and changed it. Outlives a later write by someone else.
struct Credit {
    session: SessionId,
    path: PathBuf,
    at: SystemTime,
}

#[derive(Default)]
struct State {
    calls: Vec<Call>,
    turns: Vec<Turn>,
    credits: Vec<Credit>,
}

fn before(t: SystemTime, by: Duration) -> SystemTime {
    t.checked_sub(by).unwrap_or(SystemTime::UNIX_EPOCH)
}

fn within(t: SystemTime, start: SystemTime, end: Option<SystemTime>) -> bool {
    t >= before(start, SLACK) && end.is_none_or(|end| t <= end)
}

impl State {
    fn owner(
        &self,
        me: SessionId,
        root: &Path,
        path: &Path,
        written: Option<SystemTime>,
        since: SystemTime,
    ) -> Owner {
        let since = before(since, SLACK);
        let mut writers: Vec<SessionId> = self
            .credits
            .iter()
            .filter(|c| c.at >= since && c.path == path)
            .map(|c| c.session)
            .collect();
        // An older time says nothing: the file came with a renamed folder.
        match written.filter(|t| *t >= since) {
            Some(t) => {
                let open: Vec<&Call> = self
                    .calls
                    .iter()
                    .filter(|c| c.root == root && !c.container && !c.waiting)
                    .filter(|c| within(t, c.start, c.end))
                    .collect();
                let naming = |c: &&&Call| c.paths.iter().any(|p| p == path);
                if open.iter().any(|c| naming(&c)) {
                    writers.extend(open.iter().filter(naming).map(|c| c.session));
                } else if open.is_empty() {
                    // A call announced a little after the write it names still owns it.
                    let late: Vec<&Call> = self
                        .calls
                        .iter()
                        .filter(|c| c.root == root && !c.container && !c.waiting)
                        .filter(|c| c.paths.iter().any(|p| p == path))
                        .filter(|c| {
                            t < c.start && c.start.duration_since(t).is_ok_and(|d| d < LATE_LIMIT)
                        })
                        .collect();
                    if late.is_empty() {
                        return Owner::Unknown;
                    }
                    writers.extend(late.into_iter().map(|c| c.session));
                } else {
                    writers.extend(open.iter().map(|c| c.session));
                }
            }
            // Deleted or moved, by nobody known: any turn that ran meanwhile may have done it,
            // unless no call was open at all.
            None if writers.is_empty() => {
                let call_open = self
                    .calls
                    .iter()
                    .any(|c| c.root == root && !c.waiting && c.end.is_none_or(|end| end >= since));
                if !call_open {
                    return Owner::Unknown;
                }
                writers.extend(
                    self.turns
                        .iter()
                        .filter(|turn| turn.root == root && turn.end.is_none_or(|end| end >= since))
                        .map(|turn| turn.session),
                );
            }
            None => {}
        }
        if writers.is_empty() {
            Owner::Unknown
        } else if writers.iter().all(|w| *w == me) {
            Owner::Own
        } else if writers.contains(&me) {
            Owner::Shared
        } else {
            Owner::Other
        }
    }

    /// Forgets what ended before every turn that runs, or whose comparison may still run.
    fn prune(&mut self, now: SystemTime) {
        let recent = before(now, KEEP);
        let oldest = self
            .turns
            .iter()
            .filter(|t| t.end.is_none_or(|end| end >= recent))
            .map(|t| t.start)
            .min()
            .unwrap_or(now);
        let cutoff = before(oldest, KEEP);
        let kept = |end: Option<SystemTime>| end.is_none_or(|end| end >= cutoff);
        self.calls.retain(|c| kept(c.end));
        self.turns.retain(|t| kept(t.end));
        self.credits.retain(|c| c.at >= cutoff);
    }
}

/// The app's one ledger, fed by every session actor.
#[derive(Default)]
pub struct Ledger(Mutex<State>);

pub fn ledger() -> &'static Ledger {
    static LEDGER: LazyLock<Ledger> = LazyLock::new(Ledger::default);
    &LEDGER
}

impl Ledger {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does nothing when the session's turn is already open.
    pub fn begin_turn(&self, session: SessionId, root: &Path, now: SystemTime) {
        let mut state = self.state();
        if state
            .turns
            .iter()
            .any(|t| t.session == session && t.end.is_none())
        {
            return;
        }
        state.prune(now);
        state.turns.push(Turn {
            session,
            root: root.to_path_buf(),
            start: now,
            end: None,
        });
    }

    /// Closes the turn and its calls left open. `background` says subagents still work: their
    /// calls stay open.
    pub fn end_turn(&self, session: SessionId, background: bool, now: SystemTime) {
        let mut state = self.state();
        for turn in state.turns.iter_mut().filter(|t| t.session == session) {
            turn.end.get_or_insert(now);
        }
        for call in state.calls.iter_mut().filter(|c| c.session == session) {
            if !(background && call.nested) {
                call.end.get_or_insert(now);
            }
        }
    }

    /// `parent` is the call that runs the subagent making this one.
    pub fn begin_call(
        &self,
        session: SessionId,
        root: &Path,
        id: &str,
        paths: Vec<PathBuf>,
        parent: Option<&str>,
        now: SystemTime,
    ) {
        let mut state = self.state();
        if let Some(parent) = parent {
            for call in state.calls.iter_mut().filter(|c| c.session == session) {
                call.container |= call.id == parent;
            }
        }
        state.calls.push(Call {
            session,
            root: root.to_path_buf(),
            id: id.to_string(),
            start: now,
            end: None,
            paths,
            nested: parent.is_some(),
            container: false,
            waiting: false,
        });
    }

    /// The call waits for the user: until [`Self::release`] it writes nothing.
    pub fn hold(&self, session: SessionId, id: &str) {
        for call in self.state().calls.iter_mut() {
            call.waiting |= call.session == session && call.id == id && call.end.is_none();
        }
    }

    /// The user allowed what was waiting: it runs from now on.
    pub fn release(&self, session: SessionId, now: SystemTime) {
        for call in self.state().calls.iter_mut() {
            if call.session == session && call.waiting && call.end.is_none() {
                call.waiting = false;
                call.start = now;
            }
        }
    }

    /// Closes the call and credits the session with the files it names and changed.
    pub fn end_call(&self, session: SessionId, id: &str, ok: bool, now: SystemTime) {
        let (start, paths) = {
            let mut state = self.state();
            let Some(call) = state
                .calls
                .iter_mut()
                .rev()
                .find(|c| c.session == session && c.id == id && c.end.is_none())
            else {
                return;
            };
            call.end = Some(now);
            if !ok {
                return;
            }
            call.waiting = false;
            (call.start, call.paths.clone())
        };
        // Files are read without holding the lock.
        let changed: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| match written_at(p) {
                Some(t) => {
                    if let Ok(late) = start.duration_since(t) {
                        if late > SLACK && late < LATE_LIMIT {
                            let late_ms = late.as_millis() as u64;
                            tracing::debug!(
                                session = %session.0,
                                late_ms,
                                "file changed before its call was announced"
                            );
                        }
                    }
                    p.is_file() && within(t, start, Some(now))
                }
                // A successful call that names a file no longer there removed it.
                None => true,
            })
            .collect();
        self.state()
            .credits
            .extend(changed.into_iter().map(|path| Credit {
                session,
                path,
                at: now,
            }));
    }

    /// Whose change `path` is, among the sessions working in the repo at `root` since `since`.
    pub fn owner(&self, me: SessionId, root: &Path, path: &Path, since: SystemTime) -> Owner {
        let written = written_at(path);
        self.state().owner(me, root, path, written, since)
    }
}

/// When the file was last written or renamed; `None` when it is not there.
pub fn written_at(path: &Path) -> Option<SystemTime> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    // The change time: unlike the modification time, no tool can set it back.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let secs = u64::try_from(meta.ctime()).ok()?;
        let nanos = u32::try_from(meta.ctime_nsec()).ok()?;
        Some(SystemTime::UNIX_EPOCH + Duration::new(secs, nanos))
    }
    #[cfg(not(unix))]
    meta.modified().ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn at(ms: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000) + Duration::from_millis(ms)
    }

    /// Two sessions whose turns opened at 0 in `/r`.
    fn two() -> (Ledger, SessionId, SessionId) {
        let (l, a, b) = (Ledger::default(), SessionId::new(), SessionId::new());
        l.begin_turn(a, Path::new("/r"), at(0));
        l.begin_turn(b, Path::new("/r"), at(0));
        (l, a, b)
    }

    fn call(l: &Ledger, s: SessionId, id: &str, paths: &[&str], start: u64, end: u64) {
        let paths = paths.iter().map(PathBuf::from).collect();
        l.begin_call(s, Path::new("/r"), id, paths, None, at(start));
        l.end_call(s, id, false, at(end));
    }

    fn who(l: &Ledger, me: SessionId, written: Option<u64>) -> Owner {
        let state = l.state();
        state.owner(
            me,
            Path::new("/r"),
            Path::new("/r/f"),
            written.map(at),
            at(0),
        )
    }

    #[test]
    fn a_file_belongs_to_the_only_call_open_when_it_was_written() {
        let (l, a, b) = two();
        call(&l, a, "1", &[], 100, 200);
        call(&l, b, "2", &[], 300, 400);
        assert_eq!(who(&l, a, Some(150)), Owner::Own);
        assert_eq!(who(&l, b, Some(150)), Owner::Other);
        // Announced a little late.
        assert_eq!(who(&l, b, Some(270)), Owner::Own);
    }

    #[test]
    fn overlapping_calls_share_a_file_unless_one_names_it() {
        let (l, a, b) = two();
        call(&l, a, "1", &[], 100, 900);
        call(&l, b, "2", &[], 400, 500);
        assert_eq!(who(&l, a, Some(450)), Owner::Shared);
        assert_eq!(who(&l, b, Some(450)), Owner::Shared);
        call(&l, b, "3", &["/r/f"], 600, 700);
        assert_eq!(who(&l, a, Some(650)), Owner::Other);
        assert_eq!(who(&l, b, Some(650)), Owner::Own);
    }

    #[test]
    fn an_earlier_edit_survives_a_later_write_by_another_session() {
        let (l, a, b) = two();
        l.state().credits.push(Credit {
            session: a,
            path: "/r/f".into(),
            at: at(100),
        });
        call(&l, b, "2", &[], 300, 400);
        assert_eq!(who(&l, a, Some(350)), Owner::Shared);
        assert_eq!(who(&l, b, Some(350)), Owner::Shared);
    }

    #[test]
    fn a_file_written_outside_calls_is_unknown_with_one_or_two_turns_open() {
        let l = Ledger::default();
        let a = SessionId::new();
        let b = SessionId::new();
        l.begin_turn(a, Path::new("/r"), at(0));
        assert_eq!(who(&l, a, Some(100)), Owner::Unknown);
        l.begin_turn(b, Path::new("/r"), at(0));
        assert_eq!(who(&l, a, Some(100)), Owner::Unknown);
        assert_eq!(who(&l, b, Some(100)), Owner::Unknown);
        l.end_turn(a, false, at(200));
        l.end_turn(b, false, at(200));
        assert_eq!(who(&l, a, Some(100)), Owner::Unknown);
    }

    #[test]
    fn a_write_after_the_credited_call_ended_is_unknown() {
        let (l, a, _) = two();
        l.state().credits.push(Credit {
            session: a,
            path: "/r/f".into(),
            at: at(100),
        });
        assert_eq!(who(&l, a, Some(300)), Owner::Unknown);
    }

    #[test]
    fn a_file_written_while_a_call_waits_for_approval_is_unknown() {
        let (l, a, b) = two();
        l.begin_call(
            a,
            Path::new("/r"),
            "1",
            vec![PathBuf::from("/r/f")],
            None,
            at(100),
        );
        l.hold(a, "1");
        assert_eq!(who(&l, a, Some(150)), Owner::Unknown);
        assert_eq!(who(&l, b, Some(150)), Owner::Unknown);
    }

    #[test]
    fn a_call_announced_one_second_late_owns_the_file_it_named() {
        let (l, a, b) = two();
        call(&l, a, "1", &["/r/f"], 1000, 2000);
        assert_eq!(who(&l, a, Some(0)), Owner::Own);
        assert_eq!(who(&l, b, Some(0)), Owner::Other);
    }

    #[test]
    fn a_deleted_file_is_unknown_without_calls_else_its_known_removers() {
        let (l, a, b) = two();
        assert_eq!(who(&l, a, None), Owner::Unknown);
        l.state().credits.push(Credit {
            session: b,
            path: "/r/f".into(),
            at: at(100),
        });
        assert_eq!(who(&l, a, None), Owner::Other);
        assert_eq!(who(&l, b, None), Owner::Own);
    }

    #[test]
    fn a_deleted_file_with_an_own_shell_call_is_own() {
        let l = Ledger::default();
        let a = SessionId::new();
        l.begin_turn(a, Path::new("/r"), at(0));
        call(&l, a, "sh", &[], 100, 200);
        assert_eq!(who(&l, a, None), Owner::Own);
    }

    #[test]
    fn a_waiting_call_writes_nothing_until_it_is_allowed() {
        let (l, a, b) = two();
        l.begin_call(a, Path::new("/r"), "1", Vec::new(), None, at(100));
        l.hold(a, "1");
        call(&l, b, "2", &[], 200, 300);
        assert_eq!(who(&l, b, Some(250)), Owner::Own);
        l.release(a, at(400));
        l.end_call(a, "1", true, at(500));
        assert_eq!(who(&l, b, Some(250)), Owner::Own);
        assert_eq!(who(&l, a, Some(450)), Owner::Own);
    }

    #[test]
    fn a_subagents_own_calls_replace_the_call_that_runs_it() {
        let (l, a, b) = two();
        l.begin_call(a, Path::new("/r"), "agent", Vec::new(), None, at(100));
        l.begin_call(a, Path::new("/r"), "n1", Vec::new(), Some("agent"), at(150));
        l.end_call(a, "n1", true, at(200));
        call(&l, b, "2", &[], 300, 400);
        assert_eq!(who(&l, a, Some(180)), Owner::Own);
        assert_eq!(who(&l, b, Some(350)), Owner::Own);
    }

    #[test]
    fn background_subagents_keep_their_calls_after_the_turn() {
        let (l, a, b) = two();
        l.begin_call(a, Path::new("/r"), "n1", Vec::new(), Some("agent"), at(100));
        l.end_turn(a, true, at(200));
        assert_eq!(who(&l, b, Some(300)), Owner::Other);
        l.end_turn(a, false, at(400));
        assert_eq!(who(&l, b, Some(500)), Owner::Unknown);
    }

    #[test]
    fn another_repo_does_not_count() {
        let (l, a, b) = (Ledger::default(), SessionId::new(), SessionId::new());
        l.begin_turn(a, Path::new("/r"), at(0));
        l.begin_turn(b, Path::new("/other"), at(0));
        call(&l, a, "own", &[], 50, 150);
        l.begin_call(b, Path::new("/other"), "1", Vec::new(), None, at(50));
        assert_eq!(who(&l, a, Some(100)), Owner::Own);
    }

    #[test]
    fn a_new_turn_forgets_old_calls_but_not_those_of_a_long_turn_just_ended() {
        let (l, a, b) = (Ledger::default(), SessionId::new(), SessionId::new());
        l.begin_turn(a, Path::new("/r"), at(0));
        call(&l, a, "1", &[], 100, 200);
        l.end_turn(a, false, at(3_600_000));
        l.begin_turn(b, Path::new("/r"), at(3_601_000));
        assert_eq!(l.state().calls.len(), 1);
        l.end_turn(b, false, at(3_602_000));
        l.begin_turn(b, Path::new("/r"), at(9_000_000));
        assert!(l.state().calls.is_empty());
        assert_eq!(l.state().turns.len(), 1);
    }

    #[test]
    fn a_successful_call_is_credited_with_named_files_it_changed_only() {
        let dir = std::env::temp_dir().join(format!("xade-ledger-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (read, edited) = (dir.join("read"), dir.join("edited"));
        std::fs::write(&read, "x").unwrap();
        std::thread::sleep(Duration::from_millis(120));
        let (l, a) = (Ledger::default(), SessionId::new());
        let named = vec![read.clone(), edited.clone(), dir.clone()];
        l.begin_call(a, &dir, "1", named, None, SystemTime::now());
        std::fs::write(&edited, "y").unwrap();
        std::thread::sleep(Duration::from_millis(10));
        l.end_call(a, "1", true, SystemTime::now());
        let credited: Vec<PathBuf> = l.state().credits.iter().map(|c| c.path.clone()).collect();
        assert_eq!(credited, [edited]);
        let _ = std::fs::remove_dir_all(dir);
    }
}

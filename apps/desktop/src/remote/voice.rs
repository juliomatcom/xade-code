//! Voice input from the phone: its recording arrives in pieces, is checked, then queued on the
//! app's `VoiceWorker` like the desktop's own dictation. The text goes back to the phone only; it
//! never reaches a desktop composer, is never saved, and is not an upload (no `#path` mention).

use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::watch;
use uuid::Uuid;
use xade_remote::HostMsg;

use crate::voice::{wav, VoiceError, VoiceJob, VoiceWorker};

/// Largest recording the phone may send (five minutes of 16 kHz audio is 9.6 MB).
pub const MAX_BYTES: usize = 10 * 1024 * 1024;
/// Recordings being received at once; a newer one past this drops the oldest.
const MAX_ACTIVE: usize = 2;

/// What the phone's replies are made of: short codes it words in its own language.
pub mod code {
    pub const NOT_READY: &str = "not_ready";
    pub const BUSY: &str = "busy";
    pub const NOTHING_HEARD: &str = "nothing_heard";
    pub const INVALID_AUDIO: &str = "invalid_audio";
    pub const TOO_LARGE: &str = "too_large";
    pub const BAD_PIECES: &str = "bad_pieces";
    pub const FAILED: &str = "failed";
}

/// What the app knows about voice input, as the phone needs it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceState {
    /// The speech engine is installed and has a model.
    pub ready: bool,
    /// The language `voice.language` asks for; `None` detects it.
    pub lang: Option<String>,
}

/// The app's voice input, shared with the relay: the one worker and its readiness.
#[derive(Clone)]
pub struct VoiceLink {
    pub worker: Arc<VoiceWorker>,
    pub state: watch::Receiver<VoiceState>,
}

struct Assembling {
    bytes: Vec<u8>,
    next: u32,
    total: u32,
}

/// One phone connection's recordings.
pub struct Dictations {
    link: Option<VoiceLink>,
    /// Names this connection to the worker, so its jobs can be cancelled together.
    owner: String,
    replies: UnboundedSender<HostMsg>,
    active: HashMap<String, Assembling>,
    order: Vec<String>,
}

fn failed(job_id: String, error: &str) -> HostMsg {
    tracing::debug!(%job_id, error, "remote: transcription refused");
    HostMsg::TranscribeFailed {
        job_id,
        error: error.into(),
    }
}

impl Dictations {
    /// Recordings of one connection, answered on `replies` once transcribed.
    pub fn new(link: VoiceLink, replies: UnboundedSender<HostMsg>) -> Self {
        Self::with(Some(link), replies)
    }

    /// For a desktop with no voice input wired in (tests): every recording is refused.
    pub fn off() -> Self {
        Self::with(None, unbounded_channel().0)
    }

    fn with(link: Option<VoiceLink>, replies: UnboundedSender<HostMsg>) -> Self {
        Self {
            link,
            owner: format!("phone-{}", Uuid::new_v4()),
            replies,
            active: HashMap::new(),
            order: Vec::new(),
        }
    }

    /// Whether the desktop can transcribe now: what the `hello` tells the phone.
    pub fn ready(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.state.borrow().ready)
    }

    /// One piece of a recording. Answers at once only when something is wrong; the text comes
    /// back on `replies` after the last piece.
    pub fn piece(&mut self, job_id: String, index: u32, total: u32, data: &str) -> Option<HostMsg> {
        match self.take(&job_id, index, total, data) {
            Ok(None) => None,
            Ok(Some(bytes)) => self.submit(job_id, bytes),
            Err(code) => {
                self.discard(&job_id);
                Some(failed(job_id, code))
            }
        }
    }

    fn take(
        &mut self,
        id: &str,
        index: u32,
        total: u32,
        data: &str,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        if id.is_empty()
            || id.len() > 64
            || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(code::BAD_PIECES);
        }
        if !self.ready() {
            return Err(code::NOT_READY);
        }
        if total == 0 || index >= total {
            return Err(code::BAD_PIECES);
        }
        let piece = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| code::BAD_PIECES)?;
        if index == 0 {
            self.discard(id);
            if self.order.len() >= MAX_ACTIVE {
                let oldest = self.order.remove(0);
                self.active.remove(&oldest);
            }
            self.order.push(id.to_string());
            self.active.insert(
                id.to_string(),
                Assembling {
                    bytes: Vec::new(),
                    next: 0,
                    total,
                },
            );
        }
        let rec = self.active.get_mut(id).ok_or(code::BAD_PIECES)?;
        if index != rec.next || total != rec.total {
            return Err(code::BAD_PIECES);
        }
        if rec.bytes.len() + piece.len() > MAX_BYTES {
            return Err(code::TOO_LARGE);
        }
        rec.bytes.extend_from_slice(&piece);
        rec.next += 1;
        if rec.next < rec.total {
            return Ok(None);
        }
        self.order.retain(|o| o != id);
        Ok(self.active.remove(id).map(|r| r.bytes))
    }

    /// Checks the whole recording and queues it.
    fn submit(&mut self, job_id: String, bytes: Vec<u8>) -> Option<HostMsg> {
        if wav::validate_wav(&bytes).is_err() {
            return Some(failed(job_id, code::INVALID_AUDIO));
        }
        // The desktop checks its own recordings; a phone's silence never reaches the worker.
        if wav::is_silent_wav(&bytes) {
            return Some(failed(job_id, code::NOTHING_HEARD));
        }
        let link = self.link.as_ref()?;
        let lang = link.state.borrow().lang.clone();
        let job = VoiceJob {
            id: job_id.clone(),
            owner: self.owner.clone(),
            wav: bytes,
            lang,
        };
        let (replies, id) = (self.replies.clone(), job_id.clone());
        let reply = Box::new(move |result: Result<String, VoiceError>| {
            // A cancelled job is one the phone gave up on: it hears nothing more of it.
            let msg = match result {
                Ok(text) => HostMsg::Transcribed { job_id: id, text },
                Err(VoiceError::Cancelled) => return,
                Err(e) => failed(id, error_code(&e)),
            };
            let _ = replies.send(msg);
        });
        match link.worker.submit(job, reply) {
            Ok(()) => None,
            Err(e) => Some(failed(job_id, error_code(&e))),
        }
    }

    /// Drops the recording `job_id`, received or running; a running `whisper-cli` is killed.
    pub fn cancel(&mut self, job_id: &str) {
        self.discard(job_id);
        if let Some(link) = &self.link {
            link.worker.cancel(&self.owner, job_id);
        }
    }

    /// Drops every recording of this connection (the phone paused, left or lost the link).
    pub fn clear(&mut self) {
        self.active.clear();
        self.order.clear();
        if let Some(link) = &self.link {
            link.worker.cancel_owner(&self.owner);
        }
    }

    fn discard(&mut self, id: &str) {
        self.active.remove(id);
        self.order.retain(|o| o != id);
    }
}

impl Drop for Dictations {
    fn drop(&mut self) {
        self.clear();
    }
}

fn error_code(e: &VoiceError) -> &'static str {
    match e {
        VoiceError::NoBinary | VoiceError::NoModel => code::NOT_READY,
        VoiceError::Busy => code::BUSY,
        VoiceError::SilentAudio => code::NOTHING_HEARD,
        VoiceError::InvalidWav(_) => code::INVALID_AUDIO,
        _ => code::FAILED,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::voice::FakeTranscriber;

    fn recording() -> Vec<u8> {
        let pcm: Vec<i16> = (0..8000)
            .map(|i| ((i as f32 * 0.3).sin() * 9000.0) as i16)
            .collect();
        wav::encode_wav(&pcm)
    }

    fn pieces(bytes: &[u8], size: usize) -> Vec<String> {
        bytes
            .chunks(size)
            .map(|c| base64::engine::general_purpose::STANDARD.encode(c))
            .collect()
    }

    struct Rig {
        dictations: Dictations,
        replies: UnboundedReceiver<HostMsg>,
        worker: Arc<VoiceWorker>,
        state: watch::Sender<VoiceState>,
    }

    fn rig(transcriber: FakeTranscriber, ready: bool) -> Rig {
        let worker = Arc::new(VoiceWorker::new(Arc::new(transcriber)));
        let (state, state_rx) = watch::channel(VoiceState { ready, lang: None });
        let (tx, replies) = unbounded_channel();
        let link = VoiceLink {
            worker: worker.clone(),
            state: state_rx,
        };
        Rig {
            dictations: Dictations::new(link, tx),
            replies,
            worker,
            state,
        }
    }

    /// Sends every piece of `bytes` as `job`, returning the first answer given at once.
    fn send(rig: &mut Rig, job: &str, bytes: &[u8], size: usize) -> Option<HostMsg> {
        let parts = pieces(bytes, size);
        let total = parts.len() as u32;
        for (i, part) in parts.iter().enumerate() {
            if let Some(answer) = rig.dictations.piece(job.into(), i as u32, total, part) {
                return Some(answer);
            }
        }
        None
    }

    fn next(replies: &mut UnboundedReceiver<HostMsg>) -> Option<HostMsg> {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Ok(m) = replies.try_recv() {
                return Some(m);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn a_recording_in_pieces_is_transcribed_and_answered_by_job() {
        let mut rig = rig(FakeTranscriber::new(Ok("hello there".into())), true);
        assert_eq!(send(&mut rig, "job-1", &recording(), 3000), None);
        assert_eq!(
            next(&mut rig.replies),
            Some(HostMsg::Transcribed {
                job_id: "job-1".into(),
                text: "hello there".into()
            })
        );
    }

    #[test]
    fn a_recording_that_is_not_ready_or_has_bad_pieces_is_refused() {
        let mut rig = rig(FakeTranscriber::echo(), false);
        let first = pieces(&recording(), 3000).remove(0);
        assert_eq!(
            rig.dictations.piece("j".into(), 0, 3, &first),
            Some(failed("j".into(), code::NOT_READY))
        );
        rig.state
            .send(VoiceState {
                ready: true,
                lang: None,
            })
            .unwrap();
        for (id, index, total, data, expected) in [
            ("", 0, 1, "AA==", code::BAD_PIECES),
            ("a b", 0, 1, "AA==", code::BAD_PIECES),
            ("j", 0, 0, "AA==", code::BAD_PIECES),
            ("j", 2, 2, "AA==", code::BAD_PIECES),
            ("j", 0, 2, "not base64!", code::BAD_PIECES),
            // A piece with no start, and one out of order.
            ("j", 1, 2, "AA==", code::BAD_PIECES),
        ] {
            assert_eq!(
                rig.dictations.piece(id.into(), index, total, data),
                Some(failed(id.into(), expected)),
                "{id} {index}/{total}"
            );
        }
        assert_eq!(rig.dictations.piece("j".into(), 0, 3, &first), None);
        assert_eq!(
            rig.dictations.piece("j".into(), 2, 3, &first),
            Some(failed("j".into(), code::BAD_PIECES))
        );
        assert_eq!(rig.worker.pending(), 0);
    }

    #[test]
    fn a_recording_over_ten_megabytes_is_refused_and_forgotten() {
        let mut rig = rig(FakeTranscriber::echo(), true);
        let mib = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 1024 * 1024]);
        let total = 12;
        let mut answer = None;
        for i in 0..total {
            answer = rig.dictations.piece("big".into(), i, total, &mib);
            if answer.is_some() {
                assert_eq!(i, 10, "the eleventh MiB goes over the cap");
                break;
            }
        }
        assert_eq!(answer, Some(failed("big".into(), code::TOO_LARGE)));
        assert!(rig.dictations.active.is_empty());
        assert_eq!(rig.worker.pending(), 0);
    }

    #[test]
    fn audio_that_is_not_the_exact_wav_layout_is_refused_before_the_worker() {
        let mut rig = rig(FakeTranscriber::echo(), true);
        let mut bad = recording();
        bad[22] = 2; // two channels
        for junk in [bad, vec![1u8; 300], recording()[..40].to_vec()] {
            assert_eq!(
                send(&mut rig, "j", &junk, 1000),
                Some(failed("j".into(), code::INVALID_AUDIO))
            );
        }
        assert_eq!(rig.worker.pending(), 0);
    }

    #[test]
    fn cancelling_or_pausing_kills_the_running_job_and_says_nothing_more() {
        let slow = FakeTranscriber::new(Ok("late".into())).with_delay(Duration::from_secs(30));
        let mut rig = rig(slow, true);
        assert_eq!(send(&mut rig, "one", &recording(), 4000), None);
        let until = Instant::now() + Duration::from_secs(5);
        while rig.worker.pending() == 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(rig.worker.pending(), 1);
        rig.dictations.cancel("one");
        let until = Instant::now() + Duration::from_secs(5);
        while rig.worker.pending() > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(rig.worker.pending(), 0);

        // A pause drops what is being received and what runs, whatever its id.
        assert_eq!(send(&mut rig, "two", &recording(), 4000), None);
        let half = pieces(&recording(), 3000).remove(0);
        assert_eq!(rig.dictations.piece("three".into(), 0, 3, &half), None);
        rig.dictations.clear();
        assert!(rig.dictations.active.is_empty());
        let until = Instant::now() + Duration::from_secs(5);
        while rig.worker.pending() > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(rig.worker.pending(), 0);
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            rig.replies.try_recv().is_err(),
            "a cancelled job never answers"
        );
    }

    #[test]
    fn dropping_the_connection_cancels_its_jobs() {
        let slow = FakeTranscriber::new(Ok("late".into())).with_delay(Duration::from_secs(30));
        let mut rig = rig(slow, true);
        assert_eq!(send(&mut rig, "one", &recording(), 4000), None);
        let worker = rig.worker.clone();
        drop(rig.dictations);
        let until = Instant::now() + Duration::from_secs(5);
        while worker.pending() > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(worker.pending(), 0);
    }

    #[test]
    fn a_silent_phone_recording_is_nothing_heard_and_never_queued() {
        let silent = wav::encode_wav(&vec![0i16; 8000]);
        let mut rig = rig(FakeTranscriber::new(Ok("never".into())), true);
        assert_eq!(
            send(&mut rig, "j", &silent, 4000),
            Some(failed("j".into(), code::NOTHING_HEARD))
        );
        assert_eq!(rig.worker.pending(), 0);
        assert!(rig.replies.try_recv().is_err());
    }

    #[test]
    fn engine_errors_reach_the_phone_as_codes() {
        for (error, expected) in [
            (VoiceError::SilentAudio, code::NOTHING_HEARD),
            (VoiceError::NoModel, code::NOT_READY),
            (VoiceError::Transcribe("x".into()), code::FAILED),
        ] {
            let mut rig = rig(FakeTranscriber::new(Err(error)), true);
            assert_eq!(send(&mut rig, "j", &recording(), 4000), None);
            assert_eq!(next(&mut rig.replies), Some(failed("j".into(), expected)));
        }
    }

    #[test]
    fn a_desktop_without_voice_refuses_every_recording() {
        let mut off = Dictations::off();
        assert!(!off.ready());
        assert_eq!(
            off.piece("j".into(), 0, 1, "AA=="),
            Some(failed("j".into(), code::NOT_READY))
        );
        off.cancel("j");
        off.clear();
    }
}

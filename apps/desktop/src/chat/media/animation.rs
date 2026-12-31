//! The moving part of a GIF: a thread decodes its frames a little ahead of the one on screen, so
//! a long one takes no more memory than a short one and no frame of the app waits for it. It plays
//! once: the thread ends with the last frame, and what is left costs the same as a still picture.

use std::io::Cursor;
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, DynamicImage, ImageDecoder};

/// Frames held at most besides the one on screen: one waiting, one waiting to be handed over.
pub const FRAMES_AHEAD: usize = 2;
/// A frame meant to last less gets `DEFAULT_DELAY`, as in browsers: such files expect it.
const MIN_DELAY: Duration = Duration::from_millis(20);
const DEFAULT_DELAY: Duration = Duration::from_millis(100);

/// A GIF, which plays once for as long as it is asked to `advance`, and once more on `replay`.
#[derive(Debug)]
pub struct Gif {
    file: Arc<[u8]>,
    /// The width and height its frames are shrunk to fit.
    max: (u32, u32),
    /// The frame on screen, from 0; the first one as soon as it is to play again.
    frame: usize,
    state: State,
}

#[derive(Debug)]
enum State {
    /// Its thread starts the first time it is asked to move.
    Ready,
    Playing(Player),
    Ended,
}

impl Gif {
    pub fn new(file: Arc<[u8]>, max: (u32, u32)) -> Gif {
        Gif {
            file,
            max,
            frame: 0,
            state: State::Ready,
        }
    }

    pub fn file(&self) -> Arc<[u8]> {
        Arc::clone(&self.file)
    }

    pub fn frame(&self) -> usize {
        self.frame
    }

    pub fn playing(&self) -> bool {
        matches!(self.state, State::Playing(_))
    }

    /// Whether it has stopped on its last frame. Never when that is its only one: it is a still.
    pub fn can_replay(&self) -> bool {
        self.frame > 0 && matches!(self.state, State::Ended)
    }

    /// Plays it again from the start, once it has stopped.
    pub fn replay(&mut self) {
        if self.can_replay() {
            self.frame = 0;
            self.state = State::Ready;
        }
    }

    /// Goes to frame `index`, waiting for its thread to get there, and returns it. `None` when
    /// there is no such frame: it stays on the first one. Blocking.
    pub fn open_on(&mut self, index: usize) -> Option<egui::ColorImage> {
        let mut player = Player::start(self.file(), self.max, index)?;
        let frame = player.frames.recv().ok()?;
        player.due = Some(Instant::now() + frame.delay);
        self.frame = frame.index;
        self.state = State::Playing(player);
        Some(frame.image)
    }

    /// The frame to show from `now` on, when it is time for another one, and when to ask again.
    /// `None` when there is no need to: it has stopped, or the next frame is late and its thread
    /// asks `ctx` for a draw once it is ready.
    pub fn advance(
        &mut self,
        ctx: &egui::Context,
        now: Instant,
    ) -> Option<(Option<egui::ColorImage>, Duration)> {
        if matches!(self.state, State::Ready) {
            let player = Player::start(self.file(), self.max, self.frame);
            self.state = player.map_or(State::Ended, State::Playing);
        }
        let State::Playing(player) = &mut self.state else {
            return None;
        };
        let due = player.due.unwrap_or(now);
        if now < due {
            return Some((None, due - now));
        }
        match player.next(ctx) {
            Ok(frame) => {
                // On time, the delays add up exactly; late (it was off screen), it goes on from
                // here instead of rushing through what it missed.
                let next = Some(due + frame.delay).filter(|next| *next > now);
                let next = next.unwrap_or(now + frame.delay);
                player.due = Some(next);
                self.frame = frame.index;
                Some((Some(frame.image), next - now))
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.state = State::Ended;
                // One last draw, to show that it can play again.
                Some((None, Duration::ZERO))
            }
        }
    }
}

#[derive(Debug)]
struct Frame {
    index: usize,
    image: egui::ColorImage,
    delay: Duration,
}

/// The thread that decodes a GIF up to its last frame. Dropping this ends it.
#[derive(Debug)]
struct Player {
    frames: Receiver<Frame>,
    /// When the frame on screen has lasted its time; `None` before the first one.
    due: Option<Instant>,
    waiting: Waiting,
}

/// The app, while it waits for a frame that was not decoded in time.
type Waiting = Arc<Mutex<Option<egui::Context>>>;

impl Player {
    fn start(file: Arc<[u8]>, max: (u32, u32), from: usize) -> Option<Player> {
        let (tx, frames) = sync_channel(FRAMES_AHEAD - 1);
        let waiting = Waiting::default();
        let app = Arc::clone(&waiting);
        std::thread::Builder::new()
            .name("gif".into())
            .spawn(move || {
                decode(&file, max, from, |frame| {
                    let wanted = tx.send(frame).is_ok();
                    wake(&app);
                    wanted
                });
                // The app may be waiting for the end too, so that comes before the last call.
                drop(tx);
                wake(&app);
            })
            .map_err(|e| tracing::warn!(error = %e, "a GIF stays still: no thread for it"))
            .ok()?;
        Some(Player {
            frames,
            due: None,
            waiting,
        })
    }

    /// The next frame. While it is not ready, leaves `ctx` for the thread to `wake`.
    fn next(&self, ctx: &egui::Context) -> Result<Frame, TryRecvError> {
        // Held while looking, so a frame that lands right after is not missed.
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let next = self.frames.try_recv();
        if matches!(next, Err(TryRecvError::Empty)) {
            *waiting = Some(ctx.clone());
        }
        next
    }
}

/// Asks for a draw if the app waits for one.
fn wake(waiting: &Waiting) {
    let app = waiting
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(ctx) = app {
        ctx.request_repaint();
    }
}

/// Hands over every frame from `from` on, until there are no more or `send` says to stop.
fn decode(file: &[u8], max: (u32, u32), from: usize, mut send: impl FnMut(Frame) -> bool) {
    let frames = GifDecoder::new(Cursor::new(file)).and_then(|mut decoder| {
        decoder.set_limits(super::decode_limits())?;
        Ok(decoder.into_frames())
    });
    let frames = match frames {
        Ok(frames) => frames,
        Err(e) => {
            tracing::debug!(error = %e, "gif not played");
            return;
        }
    };
    // A file cut short plays the frames it has.
    for (index, frame) in frames.map_while(Result::ok).enumerate().skip(from) {
        let delay = Duration::from(frame.delay());
        let delay = if delay < MIN_DELAY {
            DEFAULT_DELAY
        } else {
            delay
        };
        let image = DynamicImage::ImageRgba8(frame.into_buffer());
        let image = super::shrunk(image, max.0, max.1);
        if !send(Frame {
            index,
            image,
            delay,
        }) {
            return;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use egui::Color32;

    pub(crate) const RED: Color32 = Color32::from_rgb(255, 0, 0);
    pub(crate) const BLUE: Color32 = Color32::from_rgb(0, 0, 255);

    /// A GIF whose frames are each one color for so many milliseconds.
    pub(crate) fn gif([width, height]: [u32; 2], frames: &[(Color32, u32)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        for (color, ms) in frames {
            let pixels = image::RgbaImage::from_pixel(width, height, image::Rgba(color.to_array()));
            let delay = image::Delay::from_numer_denom_ms(*ms, 1);
            encoder
                .encode_frame(image::Frame::from_parts(pixels, 0, 0, delay))
                .unwrap();
        }
        drop(encoder);
        bytes
    }

    fn open(file: Vec<u8>) -> Gif {
        Gif::new(file.into(), (100, 100))
    }

    /// `advance`, once the thread has the next frame ready; `None` when there are no more.
    fn next(gif: &mut Gif, now: Instant) -> Option<(egui::ColorImage, Duration)> {
        let ctx = egui::Context::default();
        let give_up = Instant::now() + Duration::from_secs(10);
        loop {
            match gif.advance(&ctx, now) {
                Some((Some(image), wait)) => return Some((image, wait)),
                _ if matches!(gif.state, State::Ended) => return None,
                _ => assert!(Instant::now() < give_up, "no frame"),
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn frames_play_once_each_for_its_time_and_again_on_request() {
        let ctx = egui::Context::default();
        let frames = [RED, BLUE, RED, BLUE].map(|color| (color, 200));
        let mut gif = open(gif([40, 20], &frames));
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for (ms, color) in [(0, RED), (200, BLUE)] {
            let (image, wait) = next(&mut gif, at(ms)).unwrap();
            assert_eq!(
                (image.resolution(), image.pixels()[0]),
                ([40, 20], color),
                "{ms}"
            );
            assert_eq!(wait, Duration::from_millis(200));
            let early = gif.advance(&ctx, at(ms + 150)).unwrap();
            assert!(early.0.is_none() && early.1 == Duration::from_millis(50));
        }
        // Drawn a little late, the next frame is not; after a long time away nothing is skipped.
        let (_, wait) = next(&mut gif, at(430)).unwrap();
        assert_eq!(wait, Duration::from_millis(170));
        let (image, wait) = next(&mut gif, at(60_000)).unwrap();
        assert_eq!(image.pixels()[0], BLUE);
        assert_eq!(wait, Duration::from_millis(200));

        // The last one lasts its time too. Then there is nothing to draw, until it is replayed.
        gif.replay();
        assert!(gif.playing() && !gif.can_replay());
        assert!(next(&mut gif, at(60_200)).is_none());
        assert!(!gif.playing() && gif.can_replay());
        assert!(gif.advance(&ctx, at(90_000)).is_none());
        gif.replay();
        assert!(!gif.can_replay());
        let (image, _) = next(&mut gif, at(90_000)).unwrap();
        assert_eq!(image.pixels()[0], RED);
    }

    #[test]
    fn frames_are_shrunk_and_a_missing_delay_is_the_usual_one() {
        let mut gif = open(gif([400, 20], &[(RED, 0), (BLUE, 0)]));
        let (image, wait) = next(&mut gif, Instant::now()).unwrap();
        assert_eq!((image.resolution(), wait), ([100, 5], DEFAULT_DELAY));
    }

    #[test]
    fn a_still_never_replays_and_a_file_cut_short_plays_what_it_has() {
        let day = Duration::from_secs(86_400);
        let mut still = open(gif([40, 20], &[(RED, 200)]));
        assert!(next(&mut still, Instant::now()).is_some());
        assert!(next(&mut still, Instant::now() + day).is_none());
        assert!(!still.can_replay());

        let mut cut = gif([40, 20], &[(RED, 200), (BLUE, 200), (RED, 200)]);
        cut.truncate(cut.len() - 12);
        let mut cut = open(cut);
        let frames = (1..6)
            .map_while(|n| next(&mut cut, Instant::now() + day * n))
            .count();
        assert!((2..=3).contains(&frames), "{frames}");
        assert!(cut.can_replay());
    }

    #[test]
    fn a_late_frame_and_the_end_ask_for_their_own_draw() {
        let frames = [RED, BLUE, RED, BLUE].map(|color| (color, 200));
        let mut gif = open(gif([400, 400], &frames));
        // Far faster than it plays, so that its thread is late.
        let mut now = Instant::now();
        let mut shown = 0;
        while !gif.can_replay() {
            let (ask, asked) = std::sync::mpsc::channel();
            let ctx = egui::Context::default();
            ctx.set_request_repaint_callback(move |_| ask.send(()).unwrap_or_default());
            match gif.advance(&ctx, now) {
                Some((image, wait)) => {
                    shown += usize::from(image.is_some());
                    now += wait;
                }
                None => asked.recv_timeout(Duration::from_secs(10)).unwrap(),
            }
        }
        assert_eq!(shown, 4);
    }

    #[test]
    fn it_opens_on_any_of_its_frames_and_goes_on_from_there() {
        let day = Duration::from_secs(86_400);
        let file = gif([40, 20], &[(RED, 200), (BLUE, 200), (RED, 200)]);
        let mut gif = open(file.clone());
        let image = gif.open_on(1).unwrap();
        assert_eq!((image.pixels()[0], gif.frame()), (BLUE, 1));
        let (image, _) = next(&mut gif, Instant::now() + day).unwrap();
        assert_eq!((image.pixels()[0], gif.frame()), (RED, 2));
        assert!(next(&mut gif, Instant::now() + 2 * day).is_none());

        // On the last one there is nothing left to play, but it can start over.
        let mut gif = open(file.clone());
        assert!(gif.open_on(2).is_some());
        assert!(next(&mut gif, Instant::now() + day).is_none());
        assert!(gif.can_replay());

        let mut gif = open(file);
        assert!(gif.open_on(3).is_none());
        let (image, _) = next(&mut gif, Instant::now()).unwrap();
        assert_eq!((image.pixels()[0], gif.frame()), (RED, 0));
    }
}

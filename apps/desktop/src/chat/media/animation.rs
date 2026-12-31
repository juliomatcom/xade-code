//! The moving part of a GIF: a thread decodes its frames a little ahead of the one on screen, so
//! a long one takes no more memory than a short one and no frame of the app waits for it.

use std::io::Cursor;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat};

/// Frames held at most besides the one on screen: one waiting, one waiting to be handed over.
pub const FRAMES_AHEAD: usize = 2;
/// A frame meant to last less gets `DEFAULT_DELAY`, as in browsers: such files expect it.
const MIN_DELAY: Duration = Duration::from_millis(20);
const DEFAULT_DELAY: Duration = Duration::from_millis(100);
/// When to look again for a frame that is not decoded yet.
const NOT_READY: Duration = Duration::from_millis(15);

type Frame = (egui::ColorImage, Duration);

/// A GIF that plays in a loop for as long as it is asked to `advance`. Dropping it ends its thread.
#[derive(Debug)]
pub struct Animation {
    frames: Receiver<Frame>,
    /// When the frame on screen has lasted its time; `None` before the first one.
    due: Option<Instant>,
}

impl Animation {
    /// Starts decoding `bytes`, each frame shrunk to fit `max_w` x `max_h`; `None` when they are
    /// not a GIF.
    pub fn start(bytes: Vec<u8>, max_w: u32, max_h: u32) -> Option<Animation> {
        if image::guess_format(&bytes).ok() != Some(ImageFormat::Gif) {
            return None;
        }
        let (tx, frames) = sync_channel(FRAMES_AHEAD - 1);
        std::thread::Builder::new()
            .name("gif".into())
            .spawn(move || while decode_once(&bytes, max_w, max_h, &tx) {})
            .map_err(|e| tracing::warn!(error = %e, "a GIF stays still: no thread for it"))
            .ok()?;
        Some(Animation { frames, due: None })
    }

    /// The frame to show from `now` on, when it is time for another one, and how long until the
    /// next. `None` once there is nothing more to play: the picture has a single frame.
    pub fn advance(&mut self, now: Instant) -> Option<(Option<egui::ColorImage>, Duration)> {
        let due = self.due.unwrap_or(now);
        if now < due {
            return Some((None, due - now));
        }
        match self.frames.try_recv() {
            Ok((image, delay)) => {
                // On time, the delays add up exactly; late (it was off screen), it goes on from
                // here instead of rushing through what it missed.
                let next = Some(due + delay).filter(|next| *next > now);
                let next = next.unwrap_or(now + delay);
                self.due = Some(next);
                Some((Some(image), next - now))
            }
            Err(TryRecvError::Empty) => Some((None, NOT_READY)),
            Err(TryRecvError::Disconnected) => None,
        }
    }
}

/// Sends every frame, waiting while there are enough ahead. False when there is no point in
/// playing it again: nobody listens anymore, or it does not move.
fn decode_once(bytes: &[u8], max_w: u32, max_h: u32, to: &SyncSender<Frame>) -> bool {
    let frames = GifDecoder::new(Cursor::new(bytes)).and_then(|mut decoder| {
        decoder.set_limits(super::decode_limits())?;
        Ok(decoder.into_frames())
    });
    let frames = match frames {
        Ok(frames) => frames,
        Err(e) => {
            tracing::debug!(error = %e, "gif not played");
            return false;
        }
    };
    let mut sent = 0;
    // A file cut short plays the frames it has.
    for frame in frames.map_while(Result::ok) {
        let delay = Duration::from(frame.delay());
        let delay = if delay < MIN_DELAY {
            DEFAULT_DELAY
        } else {
            delay
        };
        let image = DynamicImage::ImageRgba8(frame.into_buffer());
        if to
            .send((super::shrunk(image, max_w, max_h), delay))
            .is_err()
        {
            return false;
        }
        sent += 1;
    }
    sent > 1
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use egui::Color32;

    pub(crate) const RED: Color32 = Color32::from_rgb(255, 0, 0);
    pub(crate) const BLUE: Color32 = Color32::from_rgb(0, 0, 255);

    /// A GIF of `width` x 20 with one frame per color, each lasting `ms`.
    pub(crate) fn gif(width: u32, colors: &[Color32], ms: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        for color in colors {
            let [r, g, b, a] = color.to_array();
            let pixels = image::RgbaImage::from_pixel(width, 20, image::Rgba([r, g, b, a]));
            let delay = image::Delay::from_numer_denom_ms(ms, 1);
            encoder
                .encode_frame(image::Frame::from_parts(pixels, 0, 0, delay))
                .unwrap();
        }
        drop(encoder);
        bytes
    }

    /// `advance`, once the thread has the next frame ready.
    fn next(animation: &mut Animation, now: Instant) -> Option<(egui::ColorImage, Duration)> {
        let give_up = Instant::now() + Duration::from_secs(10);
        loop {
            match animation.advance(now)? {
                (Some(image), wait) => return Some((image, wait)),
                (None, _) => assert!(Instant::now() < give_up, "no frame"),
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn frames_play_in_a_loop_each_for_its_time() {
        let mut gif = Animation::start(gif(40, &[RED, BLUE], 200), 100, 100).unwrap();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for (ms, color) in [(0, RED), (200, BLUE), (400, RED), (600, BLUE)] {
            let (image, wait) = next(&mut gif, at(ms)).unwrap();
            assert_eq!(
                (image.resolution(), image.pixels()[0]),
                ([40, 20], color),
                "{ms}"
            );
            assert_eq!(wait, Duration::from_millis(200));
            let early = gif.advance(at(ms + 150)).unwrap();
            assert!(early.0.is_none() && early.1 == Duration::from_millis(50));
        }
        // Drawn a little late, the next frame is not; after a long time away nothing is skipped.
        let (_, wait) = next(&mut gif, at(830)).unwrap();
        assert_eq!(wait, Duration::from_millis(170));
        let (image, wait) = next(&mut gif, at(60_000)).unwrap();
        assert_eq!(image.pixels()[0], BLUE);
        assert_eq!(wait, Duration::from_millis(200));
    }

    #[test]
    fn frames_are_shrunk_and_a_missing_delay_is_the_usual_one() {
        let mut gif = Animation::start(gif(400, &[RED, BLUE], 0), 100, 100).unwrap();
        let (image, wait) = next(&mut gif, Instant::now()).unwrap();
        assert_eq!((image.resolution(), wait), ([100, 5], DEFAULT_DELAY));
    }

    #[test]
    fn a_still_gif_ends_a_cut_one_plays_what_it_has_and_others_never_start() {
        let day = Duration::from_secs(86_400);
        let mut still = Animation::start(gif(40, &[RED], 200), 100, 100).unwrap();
        next(&mut still, Instant::now()).unwrap();
        assert!(next(&mut still, Instant::now() + day).is_none());

        let mut cut = gif(40, &[RED, BLUE, RED], 200);
        let last = cut.len() - 12;
        cut.truncate(last);
        let mut cut = Animation::start(cut, 100, 100).unwrap();
        for day in (1..6).map(|n| day * n) {
            assert!(next(&mut cut, Instant::now() + day).is_some());
        }

        let png = crate::chat::media::tests::png(4, 4);
        assert!(Animation::start(png, 100, 100).is_none());
    }
}

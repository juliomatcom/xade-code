//! The short sounds the app makes: each is a few decaying tones worked out when it plays, so
//! there are no audio files, sent to the default output on a thread of its own.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig};

/// What plays when an agent finishes (`finish_sound` in settings.json).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FinishSound {
    Off,
    #[default]
    Bell,
    Chime,
    Marimba,
}

impl FinishSound {
    pub const ALL: [FinishSound; 4] = [
        FinishSound::Off,
        FinishSound::Bell,
        FinishSound::Chime,
        FinishSound::Marimba,
    ];

    /// The `finish_sound` value in settings.json.
    pub fn key(self) -> &'static str {
        match self {
            FinishSound::Off => "off",
            FinishSound::Bell => "bell",
            FinishSound::Chime => "chime",
            FinishSound::Marimba => "marimba",
        }
    }

    pub fn label(self) -> &'static str {
        let t = &crate::i18n::t().settings;
        match self {
            FinishSound::Off => t.sm_sound_off,
            FinishSound::Bell => t.sm_sound_bell,
            FinishSound::Chime => t.sm_sound_chime,
            FinishSound::Marimba => t.sm_sound_marimba,
        }
    }

    fn tones(self) -> &'static [Tone] {
        match self {
            FinishSound::Off => &[],
            FinishSound::Bell => &BELL,
            FinishSound::Chime => &CHIME,
            FinishSound::Marimba => &MARIMBA,
        }
    }
}

/// Plays a sound without blocking the caller.
pub type Play = Arc<dyn Fn(FinishSound) + Send + Sync>;

/// One sine that starts at `at` seconds and loses 60 dB in `fade` seconds.
struct Tone {
    at: f32,
    hz: f32,
    gain: f32,
    fade: f32,
}

const fn tone(at: f32, hz: f32, gain: f32, fade: f32) -> Tone {
    Tone { at, hz, gain, fade }
}

/// A struck bell: its partials are not whole multiples of the lowest.
const BELL: [Tone; 5] = [
    tone(0.0, 740.0, 1.0, 1.5),
    tone(0.0, 1480.0, 0.45, 1.1),
    tone(0.0, 2042.0, 0.35, 0.8),
    tone(0.0, 2990.0, 0.18, 0.5),
    tone(0.0, 3996.0, 0.1, 0.3),
];
/// Two soft notes going up a fifth.
const CHIME: [Tone; 4] = [
    tone(0.0, 659.26, 1.0, 0.7),
    tone(0.0, 1318.51, 0.2, 0.4),
    tone(0.14, 987.77, 1.0, 1.0),
    tone(0.14, 1975.53, 0.2, 0.5),
];
/// Three quick wooden notes; a bar's second partial is two octaves up.
const MARIMBA: [Tone; 6] = [
    tone(0.0, 523.25, 1.0, 0.35),
    tone(0.0, 2093.0, 0.25, 0.1),
    tone(0.09, 659.26, 1.0, 0.35),
    tone(0.09, 2637.02, 0.25, 0.1),
    tone(0.18, 783.99, 1.0, 0.5),
    tone(0.18, 3135.96, 0.25, 0.12),
];

/// The loudest a sound gets, of full scale: heard over music without startling.
const PEAK: f32 = 0.3;
/// A tone rises this long, so it does not start with a click.
const ATTACK: f32 = 0.004;

/// The sound as mono samples at `rate` Hz.
fn samples(sound: FinishSound, rate: u32) -> Vec<f32> {
    let tones = sound.tones();
    let seconds = tones.iter().map(|t| t.at + t.fade).fold(0.0, f32::max);
    let rate = rate as f32;
    let mut out: Vec<f32> = (0..(seconds * rate) as usize)
        .map(|n| {
            let now = n as f32 / rate;
            tones
                .iter()
                .filter(|t| now >= t.at && now < t.at + t.fade)
                .map(|t| {
                    let age = now - t.at;
                    // 60 dB is a factor of 1000; the last part goes straight to silence.
                    let decay = 0.001_f32.powf(age / t.fade) * (1.0 - age / t.fade);
                    let rise = (age / ATTACK).min(1.0);
                    (std::f32::consts::TAU * t.hz * age).sin() * t.gain * decay * rise
                })
                .sum()
        })
        .collect();
    let loudest = out.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    if loudest > 0.0 {
        out.iter_mut().for_each(|s| *s *= PEAK / loudest);
    }
    out
}

/// The real player: the system's default output. A new sound ends the one still playing.
pub fn speaker() -> Play {
    let newest = Arc::new(AtomicU64::new(0));
    Arc::new(move |sound| {
        if sound == FinishSound::Off {
            return;
        }
        let turn = newest.fetch_add(1, Ordering::Relaxed) + 1;
        let newest = newest.clone();
        let spawned = std::thread::Builder::new()
            .name("finish-sound".into())
            .spawn(move || {
                if let Err(error) = play(sound, || newest.load(Ordering::Relaxed) == turn) {
                    tracing::warn!(%error, "could not play the finish sound");
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not start the finish sound");
        }
    })
}

/// How often a sound that plays checks whether it is over or replaced.
const POLL: Duration = Duration::from_millis(40);
/// What a device may hold back after the last sample was handed over.
const DRAIN: Duration = Duration::from_millis(200);

/// Plays `sound` to its end, or until `current` says another took its place.
fn play(sound: FinishSound, current: impl Fn() -> bool) -> Result<(), String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("there is no audio output")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let config = supported.config();
    let audio = Arc::new(samples(sound, supported.sample_rate()));
    let length = Duration::from_secs_f32(audio.len() as f32 / supported.sample_rate() as f32);
    let out = Output {
        audio,
        at: Arc::new(AtomicUsize::new(0)),
        failure: Arc::new(OnceLock::new()),
    };
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, &out),
        SampleFormat::F64 => build::<f64>(&device, &config, &out),
        SampleFormat::I16 => build::<i16>(&device, &config, &out),
        SampleFormat::I32 => build::<i32>(&device, &config, &out),
        SampleFormat::I8 => build::<i8>(&device, &config, &out),
        SampleFormat::U16 => build::<u16>(&device, &config, &out),
        SampleFormat::U8 => build::<u8>(&device, &config, &out),
        other => return Err(format!("unsupported output sample format {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    // A device that never asks for audio must not keep the thread.
    let deadline = std::time::Instant::now() + length + Duration::from_secs(2);
    while current() && std::time::Instant::now() < deadline {
        if let Some(error) = out.failure.get() {
            return Err(error.clone());
        }
        if out.at.load(Ordering::Relaxed) >= out.audio.len() {
            std::thread::sleep(DRAIN);
            break;
        }
        std::thread::sleep(POLL);
    }
    Ok(())
}

/// What the audio callback reads and reports.
struct Output {
    audio: Arc<Vec<f32>>,
    /// The next sample to hand over.
    at: Arc<AtomicUsize>,
    failure: Arc<OnceLock<String>>,
}

/// An output stream over samples of type `T`, with the same sound on every channel.
fn build<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    out: &Output,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    let (audio, at, failure) = (out.audio.clone(), out.at.clone(), out.failure.clone());
    device.build_output_stream(
        *config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let start = at.load(Ordering::Relaxed);
            let frames = data.chunks_mut(channels);
            let count = frames.len();
            for (n, frame) in frames.enumerate() {
                let sample = audio.get(start + n).copied().unwrap_or(0.0);
                frame.fill(T::from_sample(sample));
            }
            at.store(start + count, Ordering::Relaxed);
        },
        move |e: cpal::Error| {
            // The stream goes on after both.
            if matches!(e.kind(), ErrorKind::Xrun | ErrorKind::DeviceChanged) {
                tracing::debug!(error = %e, "finish sound stream hiccup");
                return;
            }
            let _ = failure.set(e.to_string());
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_is_short_even_and_ends_in_silence() {
        for rate in [44_100, 48_000] {
            for sound in FinishSound::ALL {
                let audio = samples(sound, rate);
                if sound == FinishSound::Off {
                    assert!(audio.is_empty());
                    continue;
                }
                let seconds = audio.len() as f32 / rate as f32;
                assert!((0.4..=1.6).contains(&seconds), "{sound:?} lasts {seconds}");
                let loudest = audio.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
                assert!(
                    (loudest - PEAK).abs() < 1e-4,
                    "{sound:?} peaks at {loudest}"
                );
                assert!(audio[0].abs() < 0.01, "{sound:?} starts with a click");
                let tail = &audio[audio.len() - 64..];
                assert!(tail.iter().all(|s| s.abs() < 0.001), "{sound:?} is cut off");
            }
        }
    }

    /// Plays every sound on this machine's speakers: `cargo test -p xade --lib
    /// sound::tests::play_them_all -- --ignored`.
    #[test]
    #[ignore = "makes noise and needs an audio output"]
    fn play_them_all() {
        for sound in FinishSound::ALL {
            if sound != FinishSound::Off {
                assert_eq!(play(sound, || true), Ok(()), "{sound:?}");
            }
        }
    }
}

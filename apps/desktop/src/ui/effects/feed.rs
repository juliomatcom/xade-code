//! What a theme's effect knows about the computer and the providers at work, made smooth: values
//! glide from one reading to the next, and providers fade in and out.

use eframe::egui::emath::exponential_smooth_factor;
use eframe::egui::Color32;
use xade_core::ids::ProviderId;

use super::gpu::Pixels;
use crate::metrics::Reading;

/// The providers an effect sees, in the order of `fx.providers`.
pub const PROVIDERS: usize = 6;
/// The most cores it sees; with more, neighbors share one.
const CORES: usize = 64;
const LOADS: usize = 4;
const PROVIDER_FLOATS: usize = 4;
/// In the order of `_FxUniforms`: load, flow, cores and providers.
pub(super) const FLOATS: usize = 2 * LOADS + CORES + PROVIDERS * PROVIDER_FLOATS;
/// How the uniforms say that something is not known.
const UNKNOWN: f32 = -1.0;

/// How long values take to get most of the way to a new reading, in seconds.
const GLIDE: f32 = 0.9;
/// How long a provider takes to appear, and to go.
const FADE: f32 = 3.0;
/// The clocks of `flow` start over after this, to stay precise.
const WRAP: f32 = 3600.0;

/// In the order of `fx.providers`. Local models have no server: they run on this computer's own
/// graphics card, which shows them at work.
pub const ORDER: [ProviderId; PROVIDERS] = [
    ProviderId::Claude,
    ProviderId::Antigravity,
    ProviderId::Codex,
    ProviderId::OpenCode,
    ProviderId::Grok,
    ProviderId::Copilot,
];

/// The side of a logo's square, and the room around the logo in it: neighbors never mix.
pub(super) const LOGO: usize = 96;
const ROOM: usize = 8;

/// Blocking: the logos of [`ORDER`] side by side.
pub(super) fn logos() -> Pixels {
    let mut sheet = vec![Color32::TRANSPARENT; LOGO * PROVIDERS * LOGO];
    for (n, provider) in ORDER.into_iter().enumerate() {
        let Some(logo) = crate::chat::conversation::company_image(provider) else {
            continue;
        };
        for y in 0..logo.height().min(LOGO - ROOM) {
            for x in 0..logo.width().min(LOGO - ROOM) {
                sheet[(y + ROOM) * LOGO * PROVIDERS + n * LOGO + x + ROOM] = logo[(x, y)];
            }
        }
    }
    let rgba = sheet.iter().flat_map(Color32::to_srgba_unmultiplied);
    Pixels {
        size: [(LOGO * PROVIDERS) as u32, LOGO as u32],
        rgba: rgba.collect::<Vec<u8>>().into(),
    }
}

/// What one provider is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Provider {
    /// It has an open session whose CLI is there.
    pub connected: bool,
    /// One of them is working.
    pub busy: bool,
    /// How much of its 5-hour quota is used, from 0 to 1, when it reports that.
    pub quota: Option<f32>,
}

/// A value that glides, and the time that passes at its speed.
#[derive(Clone, Copy, Debug, Default)]
struct Level {
    now: Option<f32>,
    flow: f32,
}

impl Level {
    /// It starts from nothing, and keeps its place while it is not known.
    fn follow(&mut self, to: Option<f32>, step: f32) {
        self.now = to.map(|to| {
            let from = self.now.unwrap_or(0.0);
            from + (to - from) * exponential_smooth_factor(0.9, GLIDE, step)
        });
        self.flow = (self.flow + self.now.unwrap_or(0.0) * step) % WRAP;
    }

    fn shown(self) -> f32 {
        self.now.unwrap_or(UNKNOWN)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Link {
    /// How far it has appeared, evenly.
    shown: f32,
    busy: Level,
    quota: Level,
}

#[derive(Debug, Default)]
pub(super) struct Feed {
    loads: [Level; LOADS],
    cores: Vec<Level>,
    links: [Link; PROVIDERS],
}

impl Feed {
    /// Moves on by `step` seconds.
    pub(super) fn advance(&mut self, step: f32, reading: &Reading, now: &[Provider; PROVIDERS]) {
        let loads = [
            reading.cpu(),
            reading.memory,
            reading.gpu,
            reading.gpu_memory,
        ];
        for (level, load) in self.loads.iter_mut().zip(loads) {
            level.follow(load, step);
        }
        let each = reading.cores.len().div_ceil(CORES).max(1);
        let cores = reading.cores.chunks(each);
        self.cores.resize(cores.len(), Level::default());
        for (level, some) in self.cores.iter_mut().zip(cores) {
            let load = some.iter().sum::<f32>() / some.len() as f32;
            level.follow(Some(load), step);
        }
        for (link, provider) in self.links.iter_mut().zip(now) {
            let towards = if provider.connected { step } else { -step };
            link.shown = (link.shown + towards / FADE).clamp(0.0, 1.0);
            let busy = provider.connected && provider.busy;
            link.busy.follow(Some(f32::from(u8::from(busy))), step);
            // One that is leaving keeps its color.
            if provider.connected {
                link.quota.follow(provider.quota, step);
            }
        }
    }

    pub(super) fn core_count(&self) -> f32 {
        self.cores.len() as f32
    }

    pub(super) fn floats(&self) -> [f32; FLOATS] {
        let mut floats = [0.0; FLOATS];
        let (loads, rest) = floats.split_at_mut(2 * LOADS);
        let (cores, links) = rest.split_at_mut(CORES);
        for (n, level) in self.loads.iter().enumerate() {
            loads[n] = level.shown();
            loads[LOADS + n] = level.flow;
        }
        cores.fill(UNKNOWN);
        for (to, level) in cores.iter_mut().zip(&self.cores) {
            *to = level.shown();
        }
        for (to, link) in links
            .as_chunks_mut::<PROVIDER_FLOATS>()
            .0
            .iter_mut()
            .zip(&self.links)
        {
            let eased = link.shown * link.shown * (3.0 - 2.0 * link.shown);
            to.copy_from_slice(&[eased, link.busy.shown(), link.quota.shown(), link.busy.flow]);
        }
        floats
    }

    /// Everything there and busy: the most an effect may have to draw.
    pub(super) fn full() -> Self {
        let level = |now| Level {
            now: Some(now),
            flow: 7.0,
        };
        Self {
            loads: [level(0.9); LOADS],
            cores: vec![level(0.8); CORES],
            links: [Link {
                shown: 1.0,
                busy: level(1.0),
                quota: level(0.5),
            }; PROVIDERS],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINKS: usize = 2 * LOADS + CORES;

    fn reading(load: f32, cores: usize) -> Reading {
        Reading {
            cores: vec![load; cores],
            memory: Some(load),
            gpu: None,
            gpu_memory: None,
        }
    }

    #[test]
    fn values_glide_and_what_is_not_known_says_so() {
        let mut feed = Feed::default();
        assert_eq!(feed.floats()[..4], [UNKNOWN; 4]);
        let idle = Default::default();
        feed.advance(0.1, &reading(0.8, 4), &idle);
        let first = feed.floats();
        assert!(first[0] > 0.0 && first[0] < 0.4, "{}", first[0]);
        assert_eq!(first[2..4], [UNKNOWN; 2]);
        for _ in 0..100 {
            feed.advance(0.1, &reading(0.8, 4), &idle);
        }
        let last = feed.floats();
        assert!((last[0] - 0.8).abs() < 0.01 && (last[1] - 0.8).abs() < 0.01);
        assert_eq!(feed.core_count(), 4.0);
        assert!((last[2 * LOADS] - 0.8).abs() < 0.01);
        assert_eq!(last[2 * LOADS + 4], UNKNOWN);
        // Ten seconds at 0.8 are nearly eight.
        assert!((7.0..8.0).contains(&last[LOADS]), "{}", last[LOADS]);
    }

    #[test]
    fn a_provider_fades_both_ways_and_keeps_its_color() {
        let mut feed = Feed::default();
        let mut now = [Provider::default(); PROVIDERS];
        now[2] = Provider {
            connected: true,
            busy: true,
            quota: Some(1.0),
        };
        let nothing = Reading::default();
        let link = |feed: &Feed| {
            let at = LINKS + 2 * PROVIDER_FLOATS;
            feed.floats()[at..at + PROVIDER_FLOATS].to_vec()
        };
        feed.advance(FADE / 2.0, &nothing, &now);
        assert!((link(&feed)[0] - 0.5).abs() < 0.01);
        for _ in 0..50 {
            feed.advance(0.1, &nothing, &now);
        }
        assert_eq!(link(&feed)[0], 1.0);
        assert!(link(&feed)[1] > 0.9 && link(&feed)[2] > 0.9);
        now[2] = Provider::default();
        feed.advance(FADE / 2.0, &nothing, &now);
        assert!((link(&feed)[0] - 0.5).abs() < 0.01);
        assert!(link(&feed)[2] > 0.9);
        feed.advance(FADE, &nothing, &now);
        assert_eq!(link(&feed)[0], 0.0);
        // The others never showed.
        assert_eq!(feed.floats()[LINKS], 0.0);
    }

    #[test]
    fn a_computer_with_many_cores_shares_places() {
        let mut feed = Feed::default();
        feed.advance(1.0, &reading(0.5, 192), &Default::default());
        assert_eq!(feed.core_count(), 64.0);
        feed.advance(1.0, &reading(0.5, 96), &Default::default());
        assert_eq!(feed.core_count(), 48.0);
    }
}

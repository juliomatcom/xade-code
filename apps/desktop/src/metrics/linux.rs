//! Linux: `/proc`, the kernel's files for AMD cards, and `nvidia-smi` for NVIDIA ones.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use super::{parse, share, Reading, Ticks};

/// It starts a program, so not as often as the rest.
const NVIDIA_EVERY: Duration = Duration::from_secs(2);
/// A driver that hangs must not take the other values with it.
const NVIDIA_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Sampler {
    ticks: Ticks,
    card: Option<Card>,
}

enum Card {
    /// The folder of the card with most memory.
    Amd(PathBuf),
    Nvidia {
        read: Option<Instant>,
        last: (Option<f32>, Option<f32>),
    },
    None,
}

impl Sampler {
    pub(super) fn sample(&mut self) -> Reading {
        let text = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        let (gpu, gpu_memory) = self.card.get_or_insert_with(find_card).read();
        Reading {
            cores: self.ticks.loads(parse::proc_stat(&text("/proc/stat"))),
            memory: parse::meminfo(&text("/proc/meminfo")),
            gpu,
            gpu_memory,
        }
    }
}

fn number(path: PathBuf) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn find_card() -> Card {
    if std::path::Path::new("/proc/driver/nvidia/version").exists() {
        return Card::Nvidia {
            read: None,
            last: (None, None),
        };
    }
    let cards = std::fs::read_dir("/sys/class/drm").into_iter().flatten();
    let amd = cards.flatten().filter_map(|card| {
        let device = card.path().join("device");
        Some((number(device.join("mem_info_vram_total"))?, device))
    });
    amd.max()
        .map_or(Card::None, |(_, device)| Card::Amd(device))
}

impl Card {
    fn read(&mut self) -> (Option<f32>, Option<f32>) {
        match self {
            Card::None => (None, None),
            Card::Amd(device) => {
                let of = |name: &str| number(device.join(name));
                let used = of("mem_info_vram_used").zip(of("mem_info_vram_total"));
                (
                    of("gpu_busy_percent").and_then(|busy| share(busy, 100)),
                    used.and_then(|(used, total)| share(used, total)),
                )
            }
            Card::Nvidia { read, last } => {
                if read.is_none_or(|at| at.elapsed() >= NVIDIA_EVERY) {
                    let Some(now) = nvidia() else {
                        *self = Card::None;
                        return (None, None);
                    };
                    (*read, *last) = (Some(Instant::now()), now);
                }
                *last
            }
        }
    }
}

/// `None` when the program is missing, fails or hangs, which it then always does.
fn nvidia() -> Option<(Option<f32>, Option<f32>)> {
    let mut command = Command::new("nvidia-smi");
    command.args([
        "--query-gpu=utilization.gpu,memory.used,memory.total",
        "--format=csv,noheader,nounits",
    ]);
    let text = xade_core::proc::output_within(command, NVIDIA_TIMEOUT);
    if text.is_none() {
        tracing::debug!("no answer from nvidia-smi");
    }
    text.map(|text| parse::nvidia_smi(&text))
}

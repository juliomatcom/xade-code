//! Reading what Linux, Windows and `nvidia-smi` tell as text.

/// The busy and the whole time of each core, from `/proc/stat`.
#[cfg(any(target_os = "linux", test))]
pub(super) fn proc_stat(text: &str) -> Vec<(u64, u64)> {
    let cores = text.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let core = words.next()?.strip_prefix("cpu")?;
        core.parse::<u32>().ok()?;
        // user, nice, system, idle, iowait, irq, softirq, steal; guest time is in user already.
        let times: Vec<u64> = words.take(8).map_while(|w| w.parse().ok()).collect();
        let all: u64 = times.iter().sum();
        let idle = times.get(3)? + times.get(4).unwrap_or(&0);
        Some((all - idle, all))
    });
    cores.collect()
}

/// The memory in use, from `/proc/meminfo`.
#[cfg(any(target_os = "linux", test))]
pub(super) fn meminfo(text: &str) -> Option<f32> {
    let of = |key: &str| {
        let line = text.lines().find_map(|l| l.strip_prefix(key))?;
        line.split_whitespace().next()?.parse::<u64>().ok()
    };
    let total = of("MemTotal:")?;
    super::share(total.saturating_sub(of("MemAvailable:")?), total)
}

/// The load and the memory in use of the busiest card, from `nvidia-smi --query-gpu=
/// utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits`.
#[cfg(any(target_os = "linux", test))]
pub(super) fn nvidia_smi(text: &str) -> (Option<f32>, Option<f32>) {
    let mut most = (None, None);
    for line in text.lines() {
        let cells: Vec<Option<f32>> = line.split(',').map(|c| c.trim().parse().ok()).collect();
        let [load, used, total] = cells[..] else {
            continue;
        };
        let load = load.map(|l: f32| (l / 100.0).clamp(0.0, 1.0));
        let memory = used.zip(total).filter(|(_, total)| *total > 0.0);
        let memory = memory.map(|(used, total)| (used / total).clamp(0.0, 1.0));
        most = (larger(most.0, load), larger(most.1, memory));
    }
    most
}

#[cfg(any(target_os = "linux", test))]
fn larger(a: Option<f32>, b: Option<f32>) -> Option<f32> {
    a.into_iter().chain(b).reduce(f32::max)
}

/// The load of the busiest engine, from the instances of Windows' `GPU Engine` counter: one for
/// every process on every engine, such as `pid_4_luid_0x0_0xD3_phys_0_eng_0_engtype_3D`.
#[cfg(any(windows, test))]
pub(super) fn gpu_engines(instances: &[(String, f64)]) -> Option<f32> {
    let mut engines = std::collections::HashMap::<&str, f64>::new();
    for (name, percent) in instances {
        let engine = name.find("luid_").map_or(name.as_str(), |at| &name[at..]);
        *engines.entry(engine).or_default() += percent;
    }
    let busiest = engines.into_values().reduce(f64::max)?;
    Some((busiest / 100.0).clamp(0.0, 1.0) as f32)
}

/// The load of each core, from the instances of Windows' `Processor Information` counter: `0,3` is
/// a core, `0,_Total` and `_Total` are sums.
#[cfg(any(windows, test))]
pub(super) fn cores(instances: &[(String, f64)]) -> Vec<f32> {
    let mut cores: Vec<((u32, u32), f32)> = instances
        .iter()
        .filter_map(|(name, percent)| {
            let (group, core) = name.split_once(',')?;
            let at = (group.parse().ok()?, core.parse().ok()?);
            Some((at, (percent / 100.0).clamp(0.0, 1.0) as f32))
        })
        .collect();
    cores.sort_by_key(|(at, _)| *at);
    cores.into_iter().map(|(_, load)| load).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_files_are_read() {
        let stat = "cpu  30 0 10 160 0 0 0 0 0 0\ncpu0 10 0 5 80 5 0 0 0 0 0\ncpu1 20 0 5 75 0 0 0 0 9 9\nintr 1\n";
        assert_eq!(proc_stat(stat), [(15, 100), (25, 100)]);
        let memory = "MemTotal:       1000 kB\nMemFree:  100 kB\nMemAvailable:    250 kB\n";
        assert_eq!(meminfo(memory), Some(0.75));
        assert_eq!(meminfo("MemTotal: 1000 kB\n"), None);
    }

    #[test]
    fn the_busiest_nvidia_card_counts() {
        assert_eq!(
            nvidia_smi("20, 1000, 4000\n80, 500, 1000\n"),
            (Some(0.8), Some(0.5))
        );
        assert_eq!(nvidia_smi("[N/A], 1000, 4000\n"), (None, Some(0.25)));
        assert_eq!(nvidia_smi("No devices were found\n"), (None, None));
    }

    #[test]
    fn windows_counters_are_read() {
        let of = |all: &[(&str, f64)]| -> Vec<(String, f64)> {
            all.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect()
        };
        let engines = of(&[
            ("pid_1_luid_0x0_0xA_phys_0_eng_0_engtype_3D", 30.0),
            ("pid_2_luid_0x0_0xA_phys_0_eng_0_engtype_3D", 25.0),
            ("pid_2_luid_0x0_0xA_phys_0_eng_3_engtype_Copy", 40.0),
        ]);
        assert_eq!(gpu_engines(&engines), Some(0.55));
        assert_eq!(gpu_engines(&[]), None);
        let processors = of(&[
            ("0,10", 100.0),
            ("0,2", 50.0),
            ("0,_Total", 75.0),
            ("_Total", 75.0),
        ]);
        assert_eq!(cores(&processors), [0.5, 1.0]);
    }
}

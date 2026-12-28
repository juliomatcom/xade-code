//! macOS: the kernel's counters, and what the graphics driver tells the system's registry.

use std::ffi::{c_char, c_void, CStr};

use super::{share, Reading, Ticks};

type CFTypeRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDictionaryGetValue(dictionary: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFNumberGetValue(number: CFTypeRef, kind: isize, value: *mut c_void) -> u8;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(port: u32, matching: *mut c_void, found: *mut u32) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: CFTypeRef,
        alloc: *const c_void,
        options: u32,
    ) -> CFTypeRef;
}

extern "C" {
    static mach_task_self_: u32;
    fn mach_host_self() -> u32;
    fn host_processor_info(
        host: u32,
        flavor: i32,
        processors: *mut u32,
        info: *mut *mut i32,
        count: *mut u32,
    ) -> i32;
    fn host_statistics64(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
    fn vm_deallocate(task: u32, address: usize, size: usize) -> i32;
}

const PROCESSOR_CPU_LOAD_INFO: i32 = 2;
const HOST_VM_INFO64: i32 = 4;
/// User, system, idle and nice time.
const CPU_STATES: usize = 4;
const CPU_IDLE: usize = 2;
const UTF8: u32 = 0x0800_0100;
const NUMBER_I64: isize = 4;

pub(super) struct Sampler {
    host: u32,
    ticks: Ticks,
    ram: u64,
    /// What the graphics card may use of it, where they share it.
    vram: Option<u64>,
    keys: Keys,
}

/// The names of what is read from the registry, released with the sampler.
struct Keys {
    statistics: CFTypeRef,
    load: CFTypeRef,
    memory: CFTypeRef,
}

impl Default for Sampler {
    fn default() -> Self {
        let hardware = super::hardware();
        // SAFETY: the names are NUL-terminated literals; each string is released once, in `Drop`.
        let name = |name: &CStr| unsafe {
            CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8)
        };
        Self {
            // SAFETY: no arguments; the port lasts as long as the process.
            host: unsafe { mach_host_self() },
            ticks: Ticks::default(),
            ram: hardware.ram_bytes,
            vram: hardware.vram_bytes.filter(|_| hardware.unified_memory),
            keys: Keys {
                statistics: name(c"PerformanceStatistics"),
                load: name(c"Device Utilization %"),
                memory: name(c"In use system memory"),
            },
        }
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        for key in [self.statistics, self.load, self.memory] {
            if !key.is_null() {
                // SAFETY: created in `default` and released only here.
                unsafe { CFRelease(key) };
            }
        }
    }
}

impl Sampler {
    pub(super) fn sample(&mut self) -> Reading {
        let now = self.processors();
        let (gpu, used) = self.graphics();
        Reading {
            cores: self.ticks.loads(now),
            memory: self.memory().and_then(|used| share(used, self.ram)),
            gpu: gpu.map(beyond_the_desktop),
            gpu_memory: used.zip(self.vram).and_then(|(used, all)| share(used, all)),
        }
    }

    fn processors(&self) -> Vec<(u64, u64)> {
        let (mut processors, mut count) = (0u32, 0u32);
        let mut info: *mut i32 = std::ptr::null_mut();
        // SAFETY: the pointers are live locals. On success `info` holds `count` numbers of memory
        // that is ours, copied here and then given back.
        unsafe {
            let result = host_processor_info(
                self.host,
                PROCESSOR_CPU_LOAD_INFO,
                &mut processors,
                &mut info,
                &mut count,
            );
            if result != 0 || info.is_null() {
                return Vec::new();
            }
            let numbers = std::slice::from_raw_parts(info, count as usize);
            let ticks = numbers.as_chunks::<CPU_STATES>().0.iter().map(|states| {
                let of = |n: &i32| u64::from(*n as u32);
                let all: u64 = states.iter().map(of).sum();
                (all - of(&states[CPU_IDLE]), all)
            });
            let ticks = ticks.collect();
            vm_deallocate(
                mach_task_self_,
                info as usize,
                count as usize * size_of::<i32>(),
            );
            ticks
        }
    }

    /// The bytes in use as Activity Monitor counts them: of apps, wired and compressed.
    fn memory(&self) -> Option<u64> {
        // SAFETY: plain numbers, for which zeros are fine.
        let mut info: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        let mut count = (size_of_val(&info) / size_of::<i32>()) as u32;
        // SAFETY: `info` is as long as `count` says, and both live through the call.
        let result = unsafe {
            host_statistics64(
                self.host,
                HOST_VM_INFO64,
                std::ptr::from_mut(&mut info).cast(),
                &mut count,
            )
        };
        // SAFETY: asks for a constant of the system.
        let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        let apps = info
            .internal_page_count
            .saturating_sub(info.purgeable_count);
        let pages = [apps, info.wire_count, info.compressor_page_count];
        (result == 0).then(|| pages.into_iter().map(u64::from).sum::<u64>() * page)
    }

    /// The load of the busiest graphics card and the bytes they use.
    fn graphics(&self) -> (Option<f32>, Option<u64>) {
        let (mut load, mut memory) = (None::<f32>, None::<u64>);
        // SAFETY: the matching dictionary is taken over by the call that gets it. Every object the
        // iterator gives, the iterator itself and the copied property are released once. Values
        // are borrowed from the property while it lives, and used only after their type is checked.
        unsafe {
            let mut found = 0u32;
            let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
            if matching.is_null() || IOServiceGetMatchingServices(0, matching, &mut found) != 0 {
                return (None, None);
            }
            loop {
                let card = IOIteratorNext(found);
                if card == 0 {
                    break;
                }
                let statistics = IORegistryEntryCreateCFProperty(
                    card,
                    self.keys.statistics,
                    std::ptr::null(),
                    0,
                );
                IOObjectRelease(card);
                if statistics.is_null() {
                    continue;
                }
                if CFGetTypeID(statistics) == CFDictionaryGetTypeID() {
                    if let Some(percent) = number(statistics, self.keys.load) {
                        let now = (percent as f32 / 100.0).clamp(0.0, 1.0);
                        load = Some(load.map_or(now, |l| l.max(now)));
                    }
                    if let Some(bytes) = number(statistics, self.keys.memory) {
                        memory = Some(memory.unwrap_or(0) + u64::try_from(bytes).unwrap_or(0));
                    }
                }
                CFRelease(statistics);
            }
            IOObjectRelease(found);
        }
        (load, memory)
    }
}

/// The driver counts the time the card is awake, however slowly it runs: drawing the desktop alone
/// gives 40 to 50 percent, and a local model close to 100. This is what is above the first.
fn beyond_the_desktop(awake: f32) -> f32 {
    const DESKTOP: f32 = 0.4;
    let above = ((awake - DESKTOP) / (1.0 - DESKTOP)).clamp(0.0, 1.0);
    above * above * (3.0 - 2.0 * above)
}

/// # Safety
/// `dictionary` must be a live `CFDictionary` and `key` a live `CFString`.
unsafe fn number(dictionary: CFTypeRef, key: CFTypeRef) -> Option<i64> {
    let value = CFDictionaryGetValue(dictionary, key);
    if value.is_null() || CFGetTypeID(value) != CFNumberGetTypeID() {
        return None;
    }
    let mut number = 0i64;
    let done = CFNumberGetValue(value, NUMBER_I64, std::ptr::from_mut(&mut number).cast());
    (done != 0).then_some(number)
}

#[cfg(test)]
mod tests {
    use super::beyond_the_desktop;

    #[test]
    fn drawing_the_desktop_is_no_load_and_a_local_model_is() {
        assert_eq!(beyond_the_desktop(0.3), 0.0);
        assert!(beyond_the_desktop(0.5) < 0.1);
        assert!(beyond_the_desktop(0.95) > 0.9);
        assert_eq!(beyond_the_desktop(1.0), 1.0);
    }
}

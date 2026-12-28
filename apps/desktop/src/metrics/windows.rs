//! Windows: the system's performance counters, which every graphics driver feeds.

use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use super::{parse, share, Reading};

/// `PDH_FMT_NOCAP100`: several processes add up on one engine before the sum is capped.
const UNCAPPED: u32 = 0x8000;

pub(super) struct Sampler {
    query: Option<Query>,
    /// The memory of the graphics card, where it is known.
    vram: Option<u64>,
}

struct Query {
    handle: PDH_HQUERY,
    processors: Option<PDH_HCOUNTER>,
    engines: Option<PDH_HCOUNTER>,
    memory: Option<PDH_HCOUNTER>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            query: Query::open(),
            vram: super::hardware().vram_bytes,
        }
    }
}

impl Sampler {
    pub(super) fn sample(&mut self) -> Reading {
        let mut reading = Reading {
            memory: memory(),
            ..Reading::default()
        };
        let Some(query) = &self.query else {
            return reading;
        };
        // SAFETY: the query is open until it is dropped.
        if unsafe { PdhCollectQueryData(query.handle) } != 0 {
            return reading;
        }
        reading.cores = parse::cores(&instances(query.processors));
        reading.gpu = parse::gpu_engines(&instances(query.engines));
        let used = instances(query.memory).into_iter().map(|(_, bytes)| bytes);
        let used = used.reduce(f64::max).map(|bytes| bytes.max(0.0) as u64);
        reading.gpu_memory = used.zip(self.vram).and_then(|(used, all)| share(used, all));
        reading
    }
}

impl Query {
    fn open() -> Option<Self> {
        let mut handle: PDH_HQUERY = std::ptr::null_mut();
        // SAFETY: the out-pointer is a live local; no data source means this computer.
        let result = unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut handle) };
        if result != 0 {
            tracing::warn!(result, "no performance counters");
            return None;
        }
        let add = |path: &str| {
            let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
            let mut counter: PDH_HCOUNTER = std::ptr::null_mut();
            // SAFETY: the query is open, the path ends in a NUL and outlives the call.
            let result = unsafe { PdhAddEnglishCounterW(handle, path.as_ptr(), 0, &mut counter) };
            (result == 0).then_some(counter)
        };
        Some(Self {
            handle,
            processors: add(r"\Processor Information(*)\% Processor Time"),
            engines: add(r"\GPU Engine(*)\Utilization Percentage"),
            memory: add(r"\GPU Adapter Memory(*)\Dedicated Usage"),
        })
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: opened in `open` and closed only here, its counters with it.
        unsafe { PdhCloseQuery(self.handle) };
    }
}

/// The name and value of each instance of a counter; none the first time, as most need two reads.
fn instances(counter: Option<PDH_HCOUNTER>) -> Vec<(String, f64)> {
    let Some(counter) = counter else {
        return Vec::new();
    };
    let (mut bytes, mut count) = (0u32, 0u32);
    let format = PDH_FMT_DOUBLE | UNCAPPED;
    // SAFETY: with no room given it only tells how much it needs.
    let result = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            format,
            &mut bytes,
            &mut count,
            std::ptr::null_mut(),
        )
    };
    if result != PDH_MORE_DATA {
        return Vec::new();
    }
    // The names follow the items in the same room, which is why it is counted in bytes.
    let room = (bytes as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
    let mut items: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = Vec::with_capacity(room);
    // SAFETY: `items` has room for `bytes`. On success its first `count` items are set, and their
    // names are NUL-terminated strings in the same room, copied before it is freed.
    unsafe {
        let result = PdhGetFormattedCounterArrayW(
            counter,
            format,
            &mut bytes,
            &mut count,
            items.as_mut_ptr(),
        );
        if result != 0 {
            return Vec::new();
        }
        let items = std::slice::from_raw_parts(items.as_ptr(), count as usize);
        let read = items.iter().filter(|item| item.FmtValue.CStatus <= 1);
        read.map(|item| {
            let length = (0..).take_while(|n| *item.szName.add(*n) != 0).count();
            let name = std::slice::from_raw_parts(item.szName, length);
            let value = item.FmtValue.Anonymous.doubleValue;
            (String::from_utf16_lossy(name), value)
        })
        .collect()
    }
}

fn memory() -> Option<f32> {
    // SAFETY: plain numbers, for which zeros are fine.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `status` is live and says how long it is.
    let done = unsafe { GlobalMemoryStatusEx(&mut status) } != 0;
    let used = status.ullTotalPhys.saturating_sub(status.ullAvailPhys);
    done.then(|| share(used, status.ullTotalPhys)).flatten()
}

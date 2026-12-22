//! Phase 0 Go/No-Go spike: benchmark the child renderer over stdin/stdout and test the watchdog.
//!
//! Parent mode (no arguments) re-executes this same example with `--child <ripple|raymarch|endless>`.

use std::ffi::OsString;
use std::path::Path;
use std::str::FromStr;
use std::time::{Duration, Instant};

use xade_sandbox::protocol::FrameReq;
use xade_sandbox::{run_child, SandboxClient, SandboxError, SpikeShader};

const MEASURED_FRAMES: usize = 100;
const WATCHDOG_SIZE: (u32, u32) = (160, 90);
const RECOVERY_SIZE: (u32, u32) = (320, 180);

type DynError = Box<dyn std::error::Error>;

#[derive(Debug, Clone)]
struct BenchResult {
    case: String,
    mode: String,
    adapter: String,
    backend: String,
    device_type: String,
    driver: String,
    width: u32,
    height: u32,
    first_frame_ms: f64,
    pipe: Stats,
    copy: Stats,
    total: Stats,
    fps: f64,
}

#[derive(Debug, Clone, Copy)]
struct Stats {
    p50_ms: f64,
    p95_ms: f64,
}

#[derive(Debug, Clone)]
struct WatchdogResult {
    elapsed_ms: f64,
    timeout_ms: u128,
    child_alive: bool,
    pid_alive: bool,
    recovery_ok: bool,
}

fn main() -> Result<(), DynError> {
    let mut child_kind = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--child" {
            let value = args
                .next()
                .ok_or_else(|| String::from("--child requires a shader name"))?;
            child_kind = Some(SpikeShader::from_str(&value)?);
        } else {
            return Err(format!("unknown argument: {arg}").into());
        }
    }

    if let Some(kind) = child_kind {
        run_child(kind)?;
        return Ok(());
    }

    run_benchmarks()
}

fn child_args(kind: SpikeShader) -> Vec<OsString> {
    vec![OsString::from("--child"), OsString::from(kind.as_str())]
}

fn run_benchmarks() -> Result<(), DynError> {
    let exe = std::env::current_exe()?;
    let mut results = Vec::new();
    for (kind, width, height, software) in [
        (SpikeShader::Ripple, 1280, 720, false),
        (SpikeShader::Ripple, 1280, 720, true),
        (SpikeShader::Raymarch, 1280, 720, false),
        (SpikeShader::Raymarch, 1280, 720, true),
        (SpikeShader::Raymarch, 640, 360, false),
        (SpikeShader::Raymarch, 640, 360, true),
    ] {
        let label = match (kind, software) {
            (SpikeShader::Ripple, false) => "ripple",
            (SpikeShader::Ripple, true) => "ripple-llvmpipe",
            (SpikeShader::Raymarch, false) => "raymarch",
            (SpikeShader::Raymarch, true) => "raymarch-llvmpipe",
            _ => kind.as_str(),
        };
        let result = benchmark(&exe, label, kind, width, height, software)?;
        println!("bench {}: {}", result.case, result.adapter);
        results.push(result);
    }

    println!();
    println!(
        "Phase 0 sandbox spike — first frame reported separately + {} measured frames per case; 2 s watchdog",
        MEASURED_FRAMES
    );
    println!(
        "Columns: first = request 0 including shader compilation, excluded from stats/FPS; pipe = request→validated RGBA over stdin/stdout; copy = RGBA into reusable pixel buffer; total = pipe + copy; times are p50 / p95 ms."
    );
    println!(
        "| Case | Env | Adapter | Backend | DeviceType | Driver | Size | First frame ms | Pipe p50/p95 ms | Copy p50/p95 ms | Total p50/p95 ms | FPS |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    for r in &results {
        println!(
            "| {} | {} | {} | {} | {} | {} | {}x{} | {:.2} | {:.2} / {:.2} | {:.2} / {:.2} | {:.2} / {:.2} | {:.1} |",
            r.case,
            r.mode,
            r.adapter,
            r.backend,
            r.device_type,
            r.driver,
            r.width,
            r.height,
            r.first_frame_ms,
            r.pipe.p50_ms,
            r.pipe.p95_ms,
            r.copy.p50_ms,
            r.copy.p95_ms,
            r.total.p50_ms,
            r.total.p95_ms,
            r.fps,
        );
    }

    println!();
    match watchdog_test(&exe)? {
        Some(w) => {
            println!(
                "watchdog: endless shader under LIBGL_ALWAYS_SOFTWARE=1 killed after {:.1} ms (configured timeout {} ms); child_alive={}, pid_alive={}, recovery_ok={}",
                w.elapsed_ms, w.timeout_ms, w.child_alive, w.pid_alive, w.recovery_ok
            );
            if w.child_alive || w.pid_alive || !w.recovery_ok {
                return Err("watchdog verification failed".into());
            }
        }
        None => {
            println!("watchdog: skipped on this platform (requires Linux LIBGL_ALWAYS_SOFTWARE=1)")
        }
    }
    Ok(())
}

fn benchmark(
    exe: &Path,
    case: &str,
    kind: SpikeShader,
    width: u32,
    height: u32,
    software: bool,
) -> Result<BenchResult, DynError> {
    let args = child_args(kind);
    let mut client = if software {
        SandboxClient::spawn_with_software(exe.as_os_str(), &args, true)?
    } else {
        SandboxClient::spawn(exe.as_os_str(), &args)?
    };
    let hello = client.hello().clone();
    let expected = FrameReq::new(width, height, 0).expected_len()?;

    let first_started = Instant::now();
    let first_rgba = client.request_frame(FrameReq::new(width, height, 0))?;
    let first_frame_ms = first_started.elapsed().as_secs_f64() * 1000.0;
    if first_rgba.len() != expected {
        return Err(format!(
            "child returned {} bytes for first frame, expected {expected}",
            first_rgba.len()
        )
        .into());
    }

    let mut pipe_ms = Vec::with_capacity(MEASURED_FRAMES);
    let mut copy_ms = Vec::with_capacity(MEASURED_FRAMES);
    let mut total_ms = Vec::with_capacity(MEASURED_FRAMES);
    let mut pixel_copy = Vec::with_capacity(expected);
    let wall = Instant::now();
    for i in 0..MEASURED_FRAMES {
        let frame = 1 + i as u32;
        let started = Instant::now();
        let rgba = client.request_frame(FrameReq::new(width, height, frame))?;
        let pipe = started.elapsed();
        let copy_started = Instant::now();
        pixel_copy.clear();
        pixel_copy.extend_from_slice(&rgba);
        let copy = copy_started.elapsed();
        let total = started.elapsed();
        if rgba.len() != expected {
            return Err(format!("child returned {} bytes, expected {expected}", rgba.len()).into());
        }
        pipe_ms.push(pipe.as_secs_f64() * 1000.0);
        copy_ms.push(copy.as_secs_f64() * 1000.0);
        total_ms.push(total.as_secs_f64() * 1000.0);
    }
    let elapsed = wall.elapsed().as_secs_f64();
    let fps = MEASURED_FRAMES as f64 / elapsed.max(f64::EPSILON);

    Ok(BenchResult {
        case: case.to_owned(),
        mode: if software {
            "LIBGL_ALWAYS_SOFTWARE=1".to_owned()
        } else {
            "default".to_owned()
        },
        adapter: hello.name,
        backend: hello.backend,
        device_type: hello.device_type,
        driver: hello.driver,
        width,
        height,
        first_frame_ms,
        pipe: stats(&mut pipe_ms)?,
        copy: stats(&mut copy_ms)?,
        total: stats(&mut total_ms)?,
        fps,
    })
}

fn stats(samples: &mut [f64]) -> Result<Stats, DynError> {
    if samples.is_empty() {
        return Err("no benchmark samples".into());
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    Ok(Stats {
        p50_ms: percentile(samples, 50.0),
        p95_ms: percentile(samples, 95.0),
    })
}

fn percentile(sorted: &[f64], percent: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((percent / 100.0) * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

fn watchdog_test(exe: &Path) -> Result<Option<WatchdogResult>, DynError> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }

    // Strictly forced software rendering: never run the endless shader on hardware or virgl.
    let endless_args = child_args(SpikeShader::Endless);
    let mut endless = SandboxClient::spawn_with_software(exe.as_os_str(), &endless_args, true)?;
    let pid = endless.pid();
    let started = Instant::now();
    let result = endless.request_frame(FrameReq::new(WATCHDOG_SIZE.0, WATCHDOG_SIZE.1, 0));
    let elapsed = started.elapsed();
    let timeout_ms = match result {
        Err(SandboxError::FrameTimeout(timeout)) => timeout.as_millis(),
        Ok(frame) => {
            return Err(format!(
                "endless shader unexpectedly returned a {}-byte frame",
                frame.len()
            )
            .into());
        }
        Err(other) => return Err(format!("endless shader failed without timeout: {other}").into()),
    };
    if elapsed < Duration::from_millis(1800) || elapsed > Duration::from_secs(4) {
        return Err(format!(
            "watchdog returned after {:.1} ms, expected about 2000 ms",
            elapsed.as_secs_f64() * 1000.0
        )
        .into());
    }
    let child_alive = endless.is_alive();
    let pid_alive = pid.is_some_and(xade_core::proc::pid_alive);
    let recovery = recovery_frame(exe)?;

    Ok(Some(WatchdogResult {
        elapsed_ms: elapsed.as_secs_f64() * 1000.0,
        timeout_ms,
        child_alive,
        pid_alive,
        recovery_ok: recovery,
    }))
}

fn recovery_frame(exe: &Path) -> Result<bool, DynError> {
    let args = child_args(SpikeShader::Ripple);
    let mut client = SandboxClient::spawn_with_software(exe.as_os_str(), &args, true)?;
    let req = FrameReq::new(RECOVERY_SIZE.0, RECOVERY_SIZE.1, 0);
    let rgba = client.request_frame(req)?;
    Ok(rgba.len() == req.expected_len()?)
}

//! End-to-end worker and client tests for the sandbox child process.

use std::error::Error;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use xade_sandbox::{
    prepare_shader, run_shader_child, run_shader_child_with_timeouts, FrameReq, FrameUpdate,
    InitShader, SandboxClient, SandboxError, SandboxTimeouts, SandboxWorker, WorkerEvent,
    WorkerFrame, FIXED_DT,
};

const CHILD_FLAG: &str = "--xade-sandbox-test-child";
const CHILD_FIRST_FRAME_MS_FLAG: &str = "--xade-sandbox-test-first-frame-ms";
const CHILD_PID_FILE_FLAG: &str = "--xade-sandbox-test-pid-file";

type DynError = Box<dyn Error>;
type TestFn = fn() -> Result<(), DynError>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == CHILD_FLAG) {
        if let Some(index) = args.iter().position(|arg| arg == CHILD_PID_FILE_FLAG) {
            let Some(path) = args.get(index + 1) else {
                eprintln!("missing {CHILD_PID_FILE_FLAG} path");
                std::process::exit(2);
            };
            if let Err(error) = std::fs::write(path, std::process::id().to_string()) {
                eprintln!("failed to write pid file: {error}");
                std::process::exit(2);
            }
        }
        let result =
            if let Some(index) = args.iter().position(|arg| arg == CHILD_FIRST_FRAME_MS_FLAG) {
                let Some(ms) = args
                    .get(index + 1)
                    .and_then(|value| value.parse::<u64>().ok())
                else {
                    eprintln!("invalid {CHILD_FIRST_FRAME_MS_FLAG} value");
                    std::process::exit(2);
                };
                let first = Duration::from_millis(ms);
                let timeouts = SandboxTimeouts {
                    child_first_frame: first,
                    child_frame: first,
                    ..SandboxTimeouts::default()
                };
                run_shader_child_with_timeouts(timeouts)
            } else {
                run_shader_child()
            };
        if let Err(error) = result {
            eprintln!("sandbox test child error: {error}");
            std::process::exit(1);
        }
        return;
    }

    let tests: &[(&str, TestFn)] = &[
        (
            "worker_runs_simulate_image_with_slider",
            worker_runs_simulate_image_with_slider,
        ),
        (
            "first_dt_zero_and_large_seed_once",
            first_dt_zero_and_large_seed_once,
        ),
        (
            "worker_reports_bad_shader_error",
            worker_reports_bad_shader_error,
        ),
        (
            "worker_unread_holds_only_one_frame",
            worker_unread_holds_only_one_frame,
        ),
        (
            "worker_press_and_release_reaches_shader",
            worker_press_and_release_reaches_shader,
        ),
        (
            "worker_stop_with_unread_frame_reaps_child",
            worker_stop_with_unread_frame_reaps_child,
        ),
        (
            "worker_callback_flag_try_recv_receives_200_frames",
            worker_callback_flag_try_recv_receives_200_frames,
        ),
        (
            "client_endless_shader_times_out_and_recovers",
            client_endless_shader_times_out_and_recovers,
        ),
        (
            "client_child_self_watchdog_fires_before_parent_timeout",
            client_child_self_watchdog_fires_before_parent_timeout,
        ),
    ];
    let mut failed = 0usize;
    for (name, test) in tests {
        match test() {
            Ok(()) => println!("test {name} ... ok"),
            Err(error) => {
                eprintln!("test {name} ... FAILED: {error}");
                failed += 1;
            }
        }
    }
    if failed > 0 {
        std::process::exit(1);
    }
}

fn helper_args() -> Vec<OsString> {
    vec![OsString::from(CHILD_FLAG)]
}

fn helper_args_with_first_frame_ms(ms: u64) -> Vec<OsString> {
    vec![
        OsString::from(CHILD_FLAG),
        OsString::from(CHILD_FIRST_FRAME_MS_FLAG),
        OsString::from(ms.to_string()),
    ]
}

fn helper_args_with_pid_file(path: &Path) -> Vec<OsString> {
    vec![
        OsString::from(CHILD_FLAG),
        OsString::from(CHILD_PID_FILE_FLAG),
        path.as_os_str().to_os_string(),
    ]
}

fn temp_pid_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "xade-sandbox-test-{}-{tag}.pid",
        std::process::id()
    ))
}

fn read_pid_file(path: &Path) -> Result<u32, DynError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                return Ok(pid);
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for child pid file".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn child_exe() -> Result<OsString, DynError> {
    Ok(std::env::current_exe()?.into_os_string())
}

fn spawn_worker(init: InitShader) -> Result<SandboxWorker, DynError> {
    Ok(SandboxWorker::spawn(
        child_exe()?,
        helper_args(),
        init,
        None,
    )?)
}

fn recv_event(worker: &SandboxWorker, timeout: Duration) -> Result<WorkerEvent, DynError> {
    worker.events().recv_timeout(timeout).map_err(|error| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("timed out waiting for worker event: {error}"),
        )
        .into()
    })
}

fn expect_ready(worker: &SandboxWorker) -> Result<xade_sandbox::Hello, DynError> {
    match recv_event(worker, Duration::from_secs(10))? {
        WorkerEvent::Ready(hello) => Ok(hello),
        WorkerEvent::Error { message, .. } => {
            Err(format!("worker errored during init: {message}").into())
        }
        other => Err(format!("expected Ready, got {other:?}").into()),
    }
}

fn recv_frame_notification(
    worker: &SandboxWorker,
    timeout: Duration,
) -> Result<(u32, u32, f32), DynError> {
    match recv_event(worker, timeout)? {
        WorkerEvent::Frame {
            width,
            height,
            frame_ms,
        } => Ok((width, height, frame_ms)),
        WorkerEvent::Error { message, .. } => Err(format!("worker error: {message}").into()),
        other => Err(format!("expected Frame event, got {other:?}").into()),
    }
}

fn recv_frame(worker: &SandboxWorker, timeout: Duration) -> Result<WorkerFrame, DynError> {
    let _ = recv_frame_notification(worker, timeout)?;
    worker
        .take_frame()
        .ok_or_else(|| "Frame event arrived without a held frame".into())
}

fn stop_and_wait(worker: &SandboxWorker) -> Result<(), DynError> {
    worker.stop();
    loop {
        match recv_event(worker, Duration::from_secs(5))? {
            WorkerEvent::Exited => return Ok(()),
            WorkerEvent::Frame { .. } => continue,
            other => return Err(format!("expected Exited after stop, got {other:?}").into()),
        }
    }
}

fn simulate_shader() -> Result<InitShader, DynError> {
    let source = r#"
// @state 16 16
// @slider gain 0.0 1.0 0.5
fn simulate(cell: vec2i) -> vec4f {
    let pv = prev(cell);
    if (u.frame == 0u) {
        return vec4f(0.0, 0.0, 0.25, 1.0);
    }
    return vec4f(pv.x, pv.y, pv.z + 0.0625, 1.0);
}
fn image(pixel: vec2f) -> vec4f {
    let p = pixel / u.size;
    let s = sample_state(p);
    return vec4f(params.gain, 0.0, s.z, 1.0);
}
"#;
    Ok(prepare_shader(source)?.init_shader())
}

fn ripple_shader() -> Result<InitShader, DynError> {
    let source = r#"
fn image(pixel: vec2f) -> vec4f {
    return vec4f(pixel / u.size, 0.0, 1.0);
}
"#;
    Ok(prepare_shader(source)?.init_shader())
}

fn worker_runs_simulate_image_with_slider() -> Result<(), DynError> {
    let worker = spawn_worker(simulate_shader()?)?;
    let _hello = expect_ready(&worker)?;
    let mut update = FrameUpdate::new(32, 32, 1.0, 0.0);
    update.sliders = vec![0.75];
    worker.request_frame(update);
    let frame = recv_frame(&worker, Duration::from_secs(5))?;
    assert_eq!(frame.width, 32);
    assert_eq!(frame.height, 32);
    assert_eq!(frame.rgba.len(), 32 * 32 * 4);
    assert!(frame.frame_ms.is_finite() && frame.frame_ms > 0.0);
    let pixel = (16 * 32 + 16) * 4;
    let red = frame.rgba[pixel];
    let blue = frame.rgba[pixel + 2];
    assert!(
        (184..=198).contains(&red),
        "slider gain 0.75 should produce ~191 red, got {red}"
    );
    assert!(
        (55..=72).contains(&blue),
        "large first dt must seed exactly once (blue ~64), got {blue}"
    );

    // A large later dt is clamped to 4/60 s: 0.25 + 4 * 0.0625 = 0.5.
    let mut second = FrameUpdate::new(32, 32, 5.0 * FIXED_DT, 1.0);
    second.sliders = vec![0.75];
    worker.request_frame(second);
    let frame = recv_frame(&worker, Duration::from_secs(5))?;
    assert_eq!(frame.rgba.len(), 32 * 32 * 4);
    let blue = frame.rgba[pixel + 2];
    assert!(
        (120..=136).contains(&blue),
        "4 capped simulation steps should produce ~128 blue, got {blue}"
    );
    stop_and_wait(&worker)?;
    Ok(())
}

fn first_frame_blue(first_dt: f32) -> Result<u8, DynError> {
    let worker = spawn_worker(simulate_shader()?)?;
    let _hello = expect_ready(&worker)?;
    let mut update = FrameUpdate::new(32, 32, first_dt, 0.0);
    update.sliders = vec![0.75];
    worker.request_frame(update);
    let frame = recv_frame(&worker, Duration::from_secs(5))?;
    let blue = frame.rgba[(16 * 32 + 16) * 4 + 2];
    stop_and_wait(&worker)?;
    Ok(blue)
}

fn first_dt_zero_and_large_seed_once() -> Result<(), DynError> {
    for first_dt in [0.0, 1.0] {
        let blue = first_frame_blue(first_dt)?;
        assert!(
            (55..=72).contains(&blue),
            "first dt {first_dt} must seed exactly once (blue ~64), got {blue}"
        );
    }
    Ok(())
}

fn worker_reports_bad_shader_error() -> Result<(), DynError> {
    let init = InitShader {
        wgsl: "fn image(pixel: vec2f) -> vec4f { return nope; }".to_owned(),
        state_width: 256,
        state_height: 256,
        has_simulate: false,
        slider_count: 0,
    };
    let worker = spawn_worker(init)?;
    let message = match recv_event(&worker, Duration::from_secs(10))? {
        WorkerEvent::Error { message, .. } => message,
        WorkerEvent::Exited => return Err("worker exited without an error message".into()),
        other => return Err(format!("expected Error, got {other:?}").into()),
    };
    assert!(
        message.contains("nope") || message.to_ascii_lowercase().contains("error"),
        "expected shader error text, got: {message}"
    );
    match recv_event(&worker, Duration::from_secs(5))? {
        WorkerEvent::Exited => {}
        other => return Err(format!("expected Exited after error, got {other:?}").into()),
    }
    Ok(())
}

/// Waits for the `Ready` callback, which runs just after its event is received: a test that resets
/// its counter before then would count it as a frame's.
fn wait_for_callback(called: impl Fn() -> bool) -> Result<(), DynError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !called() {
        if Instant::now() >= deadline {
            return Err("the Ready callback never ran".into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

fn worker_unread_holds_only_one_frame() -> Result<(), DynError> {
    let callbacks = Arc::new(AtomicUsize::new(0));
    let callback_count = callbacks.clone();
    let exe = child_exe()?;
    let worker = SandboxWorker::spawn(
        exe,
        helper_args(),
        ripple_shader()?,
        Some(Box::new(move || {
            callback_count.fetch_add(1, Ordering::SeqCst);
        })),
    )?;
    let _hello = expect_ready(&worker)?;
    wait_for_callback(|| callbacks.load(Ordering::SeqCst) == 1)?;
    callbacks.store(0, Ordering::SeqCst);

    for index in 0..100 {
        worker.request_frame(FrameUpdate::new(32, 32, FIXED_DT, index as f32));
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while callbacks.load(Ordering::SeqCst) == 0 {
        if Instant::now() >= deadline {
            return Err("worker never started the first frame".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        callbacks.load(Ordering::SeqCst),
        1,
        "an unread worker must render only one frame"
    );

    worker.stop();
    let mut saw_exited = false;
    while !saw_exited {
        match recv_event(&worker, Duration::from_secs(5))? {
            WorkerEvent::Frame { .. } => {}
            WorkerEvent::Exited => saw_exited = true,
            other => return Err(format!("unexpected event while stopping: {other:?}").into()),
        }
    }
    assert!(
        worker.take_frame().is_some(),
        "the single held frame should still be available"
    );
    Ok(())
}

fn worker_press_and_release_reaches_shader() -> Result<(), DynError> {
    let source = r#"
fn image(pixel: vec2f) -> vec4f {
    return vec4f(f32(u.mouse_down), u.dt, 0.0, 1.0);
}
"#;
    let init = prepare_shader(source)?.init_shader();
    let worker = spawn_worker(init)?;
    let _hello = expect_ready(&worker)?;

    // Fill the frame slot with an unread frame so both click updates coalesce.
    let initial = FrameUpdate::new(32, 32, 0.0, 0.0);
    worker.request_frame(initial);
    let _ = recv_frame_notification(&worker, Duration::from_secs(5))?;

    let mut press = FrameUpdate::new(32, 32, 0.01, 1.0);
    press.mouse_down = true;
    let release = FrameUpdate::new(32, 32, 0.02, 2.0);
    worker.request_frame(press);
    worker.request_frame(release);

    let initial = worker
        .take_frame()
        .ok_or("initial frame was not in the slot")?;
    assert!(initial.rgba[(16 * 32 + 16) * 4] < 5);

    let clicked = recv_frame(&worker, Duration::from_secs(5))?;
    let pixel = (16 * 32 + 16) * 4;
    let red = clicked.rgba[pixel];
    let green = clicked.rgba[pixel + 1];
    assert!(
        red > 240,
        "press+release between frames must still reach shader, got red {red}"
    );
    assert!(
        (7..=9).contains(&green),
        "merged dt 0.03 should reach image as ~0.03 (green ~8), got {green}"
    );

    // A later huge dt is clamped to 4/60 s for image() and delivers the released state.
    let mut released = FrameUpdate::new(32, 32, 1.0, 3.0);
    released.mouse_down = false;
    worker.request_frame(released);
    let frame = recv_frame(&worker, Duration::from_secs(5))?;
    let red = frame.rgba[pixel];
    let green = frame.rgba[pixel + 1];
    assert!(
        red < 5,
        "released mouse state should reach shader, got {red}"
    );
    assert!(
        (14..=20).contains(&green),
        "image dt should clamp to 4/60 s (~17), got {green}"
    );
    stop_and_wait(&worker)?;
    Ok(())
}

fn worker_stop_with_unread_frame_reaps_child() -> Result<(), DynError> {
    let pid_path = temp_pid_path("unread");
    let _ = std::fs::remove_file(&pid_path);
    let exe = child_exe()?;
    let worker = SandboxWorker::spawn(
        exe,
        helper_args_with_pid_file(&pid_path),
        ripple_shader()?,
        None,
    )?;
    let _hello = expect_ready(&worker)?;
    let pid = read_pid_file(&pid_path)?;
    worker.request_frame(FrameUpdate::new(16, 16, FIXED_DT, 0.0));
    let _ = recv_frame_notification(&worker, Duration::from_secs(5))?;
    // The frame is held unread in the shared slot; stop must still reap the child.
    worker.stop();
    let mut saw_exited = false;
    while !saw_exited {
        match recv_event(&worker, Duration::from_secs(5))? {
            WorkerEvent::Exited => saw_exited = true,
            WorkerEvent::Frame { .. } => {}
            other => return Err(format!("unexpected event while stopping: {other:?}").into()),
        }
    }
    assert!(
        !xade_core::proc::pid_alive(pid),
        "child pid {pid} was still alive after stop with an unread frame"
    );
    let _ = std::fs::remove_file(&pid_path);
    Ok(())
}

fn worker_callback_flag_try_recv_receives_200_frames() -> Result<(), DynError> {
    let flag = Arc::new(AtomicBool::new(false));
    let callback_flag = flag.clone();
    let exe = child_exe()?;
    let worker = SandboxWorker::spawn(
        exe,
        helper_args(),
        ripple_shader()?,
        Some(Box::new(move || {
            callback_flag.store(true, Ordering::SeqCst);
        })),
    )?;
    let _hello = expect_ready(&worker)?;
    wait_for_callback(|| flag.load(Ordering::SeqCst))?;
    for index in 0..200u32 {
        flag.store(false, Ordering::SeqCst);
        worker.request_frame(FrameUpdate::new(16, 16, FIXED_DT, index as f32));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !flag.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return Err(format!("frame {index}: callback flag was never set").into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut got_notification = false;
        loop {
            match worker.events().try_recv() {
                Ok(WorkerEvent::Frame { .. }) => got_notification = true,
                Ok(WorkerEvent::Error { message, .. }) => {
                    return Err(format!("frame {index}: worker error: {message}").into());
                }
                Ok(WorkerEvent::Exited) => {
                    return Err(format!("frame {index}: worker exited early").into());
                }
                Ok(WorkerEvent::Ready(_)) => {}
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(format!("frame {index}: event channel disconnected").into());
                }
            }
        }
        assert!(
            got_notification,
            "frame {index}: callback ran without the frame event being stored"
        );
        let frame = worker
            .take_frame()
            .ok_or_else(|| format!("frame {index}: frame was not in the shared slot"))?;
        assert_eq!(frame.rgba.len(), 16 * 16 * 4);
    }
    stop_and_wait(&worker)?;
    Ok(())
}

/// Mesa's software renderer ends any loop after 65535 iterations, so this one is not truly endless
/// there: each iteration is heavy, and the largest frame of it (`endless_frame`) far outlasts the
/// watchdogs.
#[cfg(test)]
fn endless_shader() -> Result<InitShader, DynError> {
    let source = r#"
fn image(pixel: vec2f) -> vec4f {
    var v = pixel / u.size;
    loop {
        v = fract(v + vec2f(0.07, 0.11));
        v = sin(sin(sin(sin(sin(sin(sin(sin(v * 9.0))))))));
        v = sin(sin(sin(sin(sin(sin(sin(sin(v * 9.0))))))));
        v = sin(sin(sin(sin(sin(sin(sin(sin(v * 9.0))))))));
        v = sin(sin(sin(sin(sin(sin(sin(sin(v * 9.0))))))));
        if (u.mouse_down > 1u) {
            break;
        }
    }
    return vec4f(v, 0.0, 1.0);
}
"#;
    Ok(prepare_shader(source)?.init_shader())
}

fn endless_frame() -> FrameReq {
    FrameReq::new(1280, 720, FIXED_DT, 0.0)
}

fn client_endless_shader_times_out_and_recovers() -> Result<(), DynError> {
    let exe = child_exe()?;
    let args = helper_args();
    let timeouts = SandboxTimeouts {
        parent_first_frame: Duration::from_secs(2),
        ..SandboxTimeouts::default()
    };
    let mut client = SandboxClient::spawn_with_software_and_timeouts(&exe, &args, true, timeouts)?;
    let hello = client.hello().clone();
    if hello.device_type != "Cpu" {
        // Never send the endless fixture to a hardware or virtual GPU.
        eprintln!(
            "skipping endless watchdog test: adapter is not CPU ({})",
            hello.device_type
        );
        client.terminate();
        return Ok(());
    }
    client.init_shader(&endless_shader()?)?;
    let started = Instant::now();
    let result = client.request_frame(endless_frame());
    let elapsed = started.elapsed();
    match result {
        Err(SandboxError::FrameTimeout(timeout)) => {
            assert_eq!(timeout, Duration::from_secs(2));
        }
        Ok(frame) => {
            return Err(format!(
                "endless shader unexpectedly returned a {}-byte frame",
                frame.len()
            )
            .into());
        }
        Err(other) => {
            return Err(format!("endless shader failed without timeout: {other}").into());
        }
    }
    assert!(
        (Duration::from_millis(1800)..=Duration::from_secs(4)).contains(&elapsed),
        "parent watchdog fired after {elapsed:?}, expected about 2 s"
    );
    assert!(!client.is_alive(), "timed-out child was not reaped");
    assert!(client.pid().is_none());

    let mut recovered = SandboxClient::spawn_with_timeouts(&exe, &args, timeouts)?;
    recovered.init_shader(&ripple_shader()?)?;
    let rgba = recovered.request_frame(FrameReq::new(32, 32, FIXED_DT, 0.0))?;
    assert_eq!(rgba.len(), 32 * 32 * 4);
    Ok(())
}

fn client_child_self_watchdog_fires_before_parent_timeout() -> Result<(), DynError> {
    let exe = child_exe()?;
    let args = helper_args_with_first_frame_ms(500);
    let timeouts = SandboxTimeouts {
        parent_first_frame: Duration::from_secs(5),
        ..SandboxTimeouts::default()
    };
    let mut client = SandboxClient::spawn_with_software_and_timeouts(&exe, &args, true, timeouts)?;
    let hello = client.hello().clone();
    if hello.device_type != "Cpu" {
        eprintln!(
            "skipping child self-watchdog test: adapter is not CPU ({})",
            hello.device_type
        );
        client.terminate();
        return Ok(());
    }
    client.init_shader(&endless_shader()?)?;
    let started = Instant::now();
    let result = client.request_frame(endless_frame());
    let elapsed = started.elapsed();
    match result {
        Ok(frame) => {
            return Err(format!(
                "endless shader unexpectedly returned a {}-byte frame",
                frame.len()
            )
            .into());
        }
        Err(SandboxError::FrameTimeout(_)) => {
            return Err("parent timeout fired before the child self-watchdog".into());
        }
        Err(_) => {}
    }
    assert!(
        (Duration::from_millis(350)..=Duration::from_secs(3)).contains(&elapsed),
        "child self-watchdog fired after {elapsed:?}, expected about 500 ms"
    );
    assert!(!client.is_alive(), "self-watchdog child was not reaped");
    Ok(())
}

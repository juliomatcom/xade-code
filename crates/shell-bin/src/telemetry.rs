//! Best-effort loopback NDJSON telemetry with a hard 250 ms budget.

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use xade_core::{ShellRunWire, ShellWireMessage};

use crate::env::TelemetryConfig;

const BUDGET: Duration = Duration::from_millis(240);

pub fn send(config: &TelemetryConfig, run: ShellRunWire) {
    let _ = try_send(config, run);
}

fn remaining(deadline: Instant) -> std::io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(std::io::Error::new(
            ErrorKind::TimedOut,
            "telemetry deadline",
        ));
    }
    Ok(left)
}

fn try_send(config: &TelemetryConfig, run: ShellRunWire) -> std::io::Result<()> {
    let deadline = Instant::now() + BUDGET;
    let message = ShellWireMessage {
        auth: config.token.clone(),
        session_id: config.session.clone(),
        run,
    };
    let line = serde_json::to_string(&message).map_err(std::io::Error::other)?;
    let mut payload = Vec::with_capacity(line.len() + 1);
    payload.extend_from_slice(line.as_bytes());
    payload.push(b'\n');

    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), config.port);
    let mut stream = TcpStream::connect_timeout(&addr, remaining(deadline)?)?;
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    stream.write_all(&payload)?;

    let mut response = Vec::new();
    let mut chunk = [0_u8; 128];
    loop {
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                response.extend_from_slice(&chunk[..count]);
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&response) {
                    if value.get("ok") == Some(&serde_json::Value::Bool(true)) {
                        return Ok(());
                    }
                    return Err(std::io::Error::new(
                        ErrorKind::PermissionDenied,
                        "telemetry rejected",
                    ));
                }
                if response.contains(&b'\n') || response.len() > 1024 {
                    break;
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    match serde_json::from_slice::<serde_json::Value>(&response) {
        Ok(value) if value.get("ok") == Some(&serde_json::Value::Bool(true)) => Ok(()),
        _ => Err(std::io::Error::new(
            ErrorKind::PermissionDenied,
            "telemetry not accepted",
        )),
    }
}

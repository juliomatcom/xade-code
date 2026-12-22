//! Out-of-process sandbox runner for untrusted GPU shaders and programs.

pub mod client;
pub mod protocol;
pub mod runner;

pub use client::{SandboxClient, FRAME_TIMEOUT, STARTUP_TIMEOUT};
pub use protocol::{FrameReq, Hello, FRAME_MAGIC, HELLO_MAGIC};
pub use runner::{run_child, SpikeShader};

use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("failed to spawn sandbox child: {0}")]
    Spawn(#[source] std::io::Error),
    #[error(transparent)]
    Protocol(#[from] protocol::ProtocolError),
    #[error("sandbox I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sandbox child startup timed out after {0:?}")]
    StartupTimeout(Duration),
    #[error("sandbox frame timed out after {0:?}; child killed")]
    FrameTimeout(Duration),
    #[error("sandbox child is not running")]
    Closed,
    #[error("sandbox child closed its reply channel")]
    ReplyClosed,
    #[error("sandbox startup failed in default mode: {first}; software fallback: {second}")]
    StartupFallbackFailed { first: String, second: String },
    #[error("wgpu: {0}")]
    Wgpu(String),
}

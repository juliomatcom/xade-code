//! Out-of-process sandbox runner for untrusted GPU shaders and programs.

pub mod client;
pub mod protocol;
pub mod runner;
pub mod shader;
pub mod worker;

pub use client::{SandboxClient, FRAME_TIMEOUT, STARTUP_TIMEOUT};
pub use protocol::{
    FrameReq, Hello, InitResult, InitShader, FRAME_MAGIC, HELLO_MAGIC, INIT_RESULT_MAGIC,
    INIT_SHADER_MAGIC, RUNTIME_ERROR_MAGIC,
};
pub use runner::{
    run_shader_child, run_shader_child_with_timeouts, FIXED_DT, MAX_FRAME_DT, MAX_STEPS_PER_FRAME,
};
pub use shader::{prepare_shader, ShaderError, ShaderProgram, Slider};
pub use worker::{FrameUpdate, SandboxWorker, WorkerEvent, WorkerFrame};

use std::time::Duration;

/// Timeouts for parent/child lifecycle and frame watchdogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxTimeouts {
    /// Parent wait for `Hello` and `InitResult`.
    pub parent_init: Duration,
    /// Parent wait for the first frame (includes driver shader compilation).
    pub parent_first_frame: Duration,
    /// Parent wait for later frames.
    pub parent_frame: Duration,
    /// Child self-watchdog for GPU/device init and shader init.
    pub child_init: Duration,
    /// Child self-watchdog for the first frame.
    pub child_first_frame: Duration,
    /// Child self-watchdog for later frames.
    pub child_frame: Duration,
}

impl Default for SandboxTimeouts {
    fn default() -> Self {
        Self {
            parent_init: Duration::from_secs(10),
            parent_first_frame: Duration::from_secs(10),
            parent_frame: Duration::from_secs(2),
            child_init: Duration::from_secs(15),
            child_first_frame: Duration::from_secs(15),
            child_frame: Duration::from_secs(5),
        }
    }
}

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
    #[error("sandbox shader init timed out after {0:?}; child killed")]
    InitTimeout(Duration),
    #[error("sandbox frame timed out after {0:?}; child killed")]
    FrameTimeout(Duration),
    #[error("{0}")]
    Init(String),
    #[error("{0}")]
    Runtime(String),
    #[error("sandbox child is not running")]
    Closed,
    #[error("sandbox child closed its reply channel")]
    ReplyClosed,
    #[error("sandbox shader was not initialized")]
    NotInitialized,
    #[error("sandbox shader was already initialized")]
    AlreadyInitialized,
    #[error("sandbox startup failed in default mode: {first}; software fallback: {second}")]
    StartupFallbackFailed { first: String, second: String },
    #[error("wgpu: {0}")]
    Wgpu(String),
}

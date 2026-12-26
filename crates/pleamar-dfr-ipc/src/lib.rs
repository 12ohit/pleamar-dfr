//! Unix stream socket IPC protocol and HAL client adapters connecting
//! the privileged hardware daemon (`pleamar-dfrd`) and the user-session
//! renderer daemon (`pleamar-dfr`).

pub mod client;
pub mod protocol;

pub use client::{IpcBacklight, IpcClient, IpcDisplay, IpcKeys, IpcTouch, request_snapshot};
pub use protocol::{
    ClientMessage, DaemonMessage, FrameAccumulator, MAX_PAYLOAD_BYTES, PROTOCOL_VERSION,
};

use pleamar_dfr_hal::HalError;
use std::fmt;
use std::path::{Path, PathBuf};

/// Default runtime Unix socket path created by `pleamar-dfrd`.
pub const DEFAULT_SOCKET_PATH: &str = "/run/pleamar-dfr/dfrd.sock";

/// Environment variable overriding the IPC Unix socket path.
pub const SOCKET_ENV_VAR: &str = "PLEAMAR_DFR_SOCKET";

/// Resolves the IPC socket path from explicit CLI override, `$PLEAMAR_DFR_SOCKET`,
/// or [`DEFAULT_SOCKET_PATH`].
#[must_use]
pub fn resolve_socket_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Some(env) = std::env::var_os(SOCKET_ENV_VAR).filter(|v| !v.is_empty()) {
        return PathBuf::from(env);
    }
    PathBuf::from(DEFAULT_SOCKET_PATH)
}

/// Errors produced by IPC framing, decoding, or socket transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcError {
    /// Socket connection closed cleanly by peer.
    Disconnected,
    /// Wire payload exceeded `MAX_PAYLOAD_BYTES` or failed decoding.
    Protocol(String),
    /// Socket or I/O error.
    Io(String),
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected => write!(f, "ipc peer disconnected"),
            Self::Protocol(msg) => write!(f, "ipc protocol error: {msg}"),
            Self::Io(msg) => write!(f, "ipc I/O error: {msg}"),
        }
    }
}

impl std::error::Error for IpcError {}

impl From<std::io::Error> for IpcError {
    fn from(err: std::io::Error) -> Self {
        if matches!(
            err.kind(),
            std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::ConnectionReset
        ) {
            Self::Disconnected
        } else {
            Self::Io(err.to_string())
        }
    }
}

impl From<IpcError> for HalError {
    fn from(err: IpcError) -> Self {
        Self::Io(err.to_string())
    }
}

/// Convenience result alias for IPC operations.
pub type Result<T> = std::result::Result<T, IpcError>;

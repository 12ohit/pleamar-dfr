//! Privileged Touch Bar hardware bridge daemon (`pleamar-dfrd`).

pub mod fallback;
pub mod server;

pub use fallback::FallbackStrip;
pub use server::{DaemonConfig, DaemonEngine};

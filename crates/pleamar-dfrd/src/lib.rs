//! Privileged Touch Bar hardware bridge daemon (`pleamar-dfrd`).

pub mod fallback;
pub mod server;
pub mod sleep;

pub use fallback::FallbackStrip;
pub use server::{DaemonConfig, DaemonEngine, is_peer_uid_authorized_in};
pub use sleep::spawn_prepare_for_sleep_listener;

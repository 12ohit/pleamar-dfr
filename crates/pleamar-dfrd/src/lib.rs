//! Privileged Touch Bar hardware bridge daemon (`pleamar-dfrd`).

pub mod fallback;
pub mod server;
pub mod sleep;

pub use fallback::FallbackStrip;
pub use server::{DaemonConfig, DaemonEngine, is_peer_uid_authorized_in};
pub use sleep::{
    SystemPowerEvent, read_acpi_lid_closed_in, spawn_prepare_for_sleep_listener,
    spawn_system_power_listener, spawn_system_power_listener_with_wake,
};

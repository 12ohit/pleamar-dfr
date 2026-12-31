//! System D-Bus listener for `org.freedesktop.login1.Manager` `PrepareForSleep`,
//! `delay` sleep inhibitor management, and `LidClosed` monitoring (with ACPI `/proc/acpi/button/lid` fallback).

use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

const INHIBIT_ACK_TIMEOUT: Duration = Duration::from_millis(1500);

/// Power/lid lifecycle notifications delivered from `systemd-logind` (or tests) to `DaemonEngine`.
#[derive(Debug)]
pub enum SystemPowerEvent {
    /// `PrepareForSleep(sleeping)`:
    /// When `sleeping == true`, `ack` (if present) should be signaled or dropped once
    /// OLED blanking and DRM/evdev release finish so the `delay` sleep inhibitor releases.
    PrepareForSleep {
        sleeping: bool,
        ack: Option<mpsc::Sender<()>>,
    },
    /// Laptop lid closed (`true`) or opened (`false`).
    LidClosed(bool),
}

/// Reads ACPI lid state from `<lid_root>/*/state` (e.g. `/proc/acpi/button/lid`),
/// returning `Some(true)` if any lid reports `closed`, `Some(false)` if `open`, or `None`.
#[must_use]
pub fn read_acpi_lid_closed_in(lid_root: &Path) -> Option<bool> {
    let entries = std::fs::read_dir(lid_root).ok()?;
    let mut found_open = false;
    for entry in entries.flatten() {
        let state_path = entry.path().join("state");
        let Ok(text) = std::fs::read_to_string(&state_path) else {
            continue;
        };
        if let Some((_, val)) = text.split_once(':') {
            let trimmed = val.trim().to_ascii_lowercase();
            if trimmed == "closed" {
                return Some(true);
            }
            if trimmed == "open" {
                found_open = true;
            }
        }
    }
    found_open.then_some(false)
}

/// Spawns background listeners on system D-Bus for:
/// 1. `org.freedesktop.login1.Manager.PrepareForSleep(bool)` paired with a `"delay"` sleep inhibitor
///    so `pleamar-dfrd` blanks the OLED and releases DRM/`evdev` before kernel suspend proceeds.
/// 2. `org.freedesktop.login1.Manager.LidClosed` property changes (for docked/clamshell mode).
///
/// Gracefully degrades when system D-Bus or `systemd-logind` is unavailable (e.g. `--simulator`).
#[must_use]
pub fn spawn_system_power_listener() -> mpsc::Receiver<SystemPowerEvent> {
    spawn_system_power_listener_with_wake(None)
}

/// Same as [`spawn_system_power_listener`], invoking `wake` whenever an event
/// is queued so an event-driven `poll(2)` loop wakes up immediately.
#[must_use]
pub fn spawn_system_power_listener_with_wake(
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) -> mpsc::Receiver<SystemPowerEvent> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("dfrd-logind-sleep".into())
        .spawn(move || run_logind_sleep_loop(tx, wake));
    rx
}

/// Legacy convenience wrapper forwarding `PrepareForSleep(bool)` transitions.
#[must_use]
pub fn spawn_prepare_for_sleep_listener() -> mpsc::Receiver<bool> {
    let (tx, rx) = mpsc::channel();
    let power_rx = spawn_system_power_listener();
    let _ = std::thread::Builder::new()
        .name("dfrd-sleep-compat".into())
        .spawn(move || {
            while let Ok(ev) = power_rx.recv() {
                if let SystemPowerEvent::PrepareForSleep { sleeping, ack } = ev {
                    drop(ack);
                    if tx.send(sleeping).is_err() {
                        break;
                    }
                }
            }
        });
    rx
}

fn notify_wake(wake: &Option<Arc<dyn Fn() + Send + Sync>>) {
    if let Some(cb) = wake {
        cb();
    }
}

fn run_logind_sleep_loop(
    tx: mpsc::Sender<SystemPowerEvent>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let conn = match zbus::blocking::Connection::system() {
        Ok(c) => c,
        Err(err) => {
            eprintln!(
                "pleamar-dfrd: system D-Bus unavailable; PrepareForSleep/LidClosed listener disabled ({err})"
            );
            return;
        }
    };
    let proxy = match zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    ) {
        Ok(p) => p,
        Err(err) => {
            eprintln!(
                "pleamar-dfrd: failed to create logind D-Bus proxy; PrepareForSleep/LidClosed disabled ({err})"
            );
            return;
        }
    };

    if let Ok(closed) = proxy.get_property::<bool>("LidClosed") {
        let _ = tx.send(SystemPowerEvent::LidClosed(closed));
        notify_wake(&wake);
    }

    // Spawn a companion thread watching `PropertiesChanged` for `LidClosed` updates.
    let lid_conn = conn.clone();
    let lid_tx = tx.clone();
    let lid_wake = wake.clone();
    let _ = std::thread::Builder::new()
        .name("dfrd-logind-lid".into())
        .spawn(move || run_logind_lid_loop(lid_conn, lid_tx, lid_wake));

    let signals = match proxy.receive_signal("PrepareForSleep") {
        Ok(s) => s,
        Err(err) => {
            eprintln!("pleamar-dfrd: failed to subscribe to PrepareForSleep signal ({err})");
            return;
        }
    };

    let mut inhibit_fd = acquire_sleep_inhibitor(&proxy);
    println!(
        "pleamar-dfrd · subscribed to org.freedesktop.login1.Manager.PrepareForSleep (delay_inhibit={})",
        inhibit_fd.is_some()
    );

    for msg in signals {
        let Ok(sleeping) = msg.body().deserialize::<bool>() else {
            continue;
        };
        if sleeping {
            let (ack_tx, ack_rx) = mpsc::channel();
            if tx
                .send(SystemPowerEvent::PrepareForSleep {
                    sleeping: true,
                    ack: Some(ack_tx),
                })
                .is_err()
            {
                break;
            }
            notify_wake(&wake);
            if inhibit_fd.is_some() {
                let _ = ack_rx.recv_timeout(INHIBIT_ACK_TIMEOUT);
                // Release the delay inhibitor so systemd-logind proceeds with suspend.
                inhibit_fd = None;
            }
        } else {
            if inhibit_fd.is_none() {
                inhibit_fd = acquire_sleep_inhibitor(&proxy);
            }
            if let Ok(closed) = proxy.get_property::<bool>("LidClosed") {
                let _ = tx.send(SystemPowerEvent::LidClosed(closed));
            }
            if tx
                .send(SystemPowerEvent::PrepareForSleep {
                    sleeping: false,
                    ack: None,
                })
                .is_err()
            {
                break;
            }
            notify_wake(&wake);
        }
    }
}

fn run_logind_lid_loop(
    conn: zbus::blocking::Connection,
    tx: mpsc::Sender<SystemPowerEvent>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let Ok(props) = zbus::blocking::fdo::PropertiesProxy::builder(&conn)
        .destination("org.freedesktop.login1")
        .and_then(|b| b.path("/org/freedesktop/login1"))
        .and_then(|b| b.build())
    else {
        return;
    };
    let Ok(signals) = props.receive_properties_changed() else {
        return;
    };
    for sig in signals {
        let Ok(args) = sig.args() else {
            continue;
        };
        if args.interface_name.as_str() != "org.freedesktop.login1.Manager" {
            continue;
        }
        if let Some(val) = args.changed_properties.get("LidClosed")
            && let Ok(closed) = bool::try_from(val)
        {
            if tx.send(SystemPowerEvent::LidClosed(closed)).is_err() {
                break;
            }
            notify_wake(&wake);
        }
    }
}

fn acquire_sleep_inhibitor(proxy: &zbus::blocking::Proxy<'_>) -> Option<zbus::zvariant::OwnedFd> {
    proxy
        .call::<_, _, zbus::zvariant::OwnedFd>(
            "Inhibit",
            &(
                "sleep",
                "pleamar-dfrd",
                "Blank Touch Bar OLED and release hardware handles",
                "delay",
            ),
        )
        .ok()
}

//! System D-Bus listener for `org.freedesktop.login1.Manager.PrepareForSleep`.

use std::sync::mpsc;

/// Spawns a background thread subscribing to `org.freedesktop.login1.Manager.PrepareForSleep(bool)`
/// on the system D-Bus and forwarding transitions over the returned channel.
///
/// If the system D-Bus or `systemd-logind` is unavailable (for example in `--simulator`
/// mode or inside containers), the thread logs a notice and exits cleanly.
#[must_use]
pub fn spawn_prepare_for_sleep_listener() -> mpsc::Receiver<bool> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("dfrd-logind-sleep".into())
        .spawn(move || {
            let conn = match zbus::blocking::Connection::system() {
                Ok(c) => c,
                Err(err) => {
                    eprintln!(
                        "pleamar-dfrd: system D-Bus unavailable; PrepareForSleep listener disabled ({err})"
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
                        "pleamar-dfrd: failed to create logind D-Bus proxy; PrepareForSleep disabled ({err})"
                    );
                    return;
                }
            };
            let signals = match proxy.receive_signal("PrepareForSleep") {
                Ok(s) => s,
                Err(err) => {
                    eprintln!(
                        "pleamar-dfrd: failed to subscribe to PrepareForSleep signal ({err})"
                    );
                    return;
                }
            };
            println!("pleamar-dfrd · subscribed to org.freedesktop.login1.Manager.PrepareForSleep");
            for msg in signals {
                if let Ok(sleeping) = msg.body().deserialize::<bool>()
                    && tx.send(sleeping).is_err()
                {
                    break;
                }
            }
        });
    rx
}

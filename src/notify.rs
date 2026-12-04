//! Best-effort Linux desktop notifications for Rufix (flash completion,
//! errors, and download outcomes).
//!
//! Spawns `notify-send` (falling back to `gdbus` against
//! `org.freedesktop.Notifications`) on a detached thread so it never blocks
//! the GUI or fails on headless systems. Set `RUFIX_NO_NOTIFY=1` to silence.

use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    Normal,
    Critical,
}

impl Urgency {
    fn as_notify_send(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Critical => "critical",
        }
    }

    fn as_dbus_byte(self) -> u8 {
        match self {
            Self::Normal => 1,
            Self::Critical => 2,
        }
    }
}

/// Send a desktop notification asynchronously. Never panics or blocks.
pub fn send_notification(title: impl Into<String>, body: impl Into<String>, urgency: Urgency) {
    if std::env::var_os("RUFIX_NO_NOTIFY").is_some_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    let title = title.into();
    let body = body.into();
    let _ = std::thread::Builder::new()
        .name("rufix-notify".into())
        .spawn(move || {
            send_blocking(&title, &body, urgency);
        });
}

fn send_blocking(title: &str, body: &str, urgency: Urgency) {
    let status = Command::new("notify-send")
        .args([
            "--app-name=Rufix",
            "--icon=rufix",
            &format!("--urgency={}", urgency.as_notify_send()),
            "--",
            title,
            body,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    if status.is_ok_and(|s| s.success()) {
        return;
    }

    // Zero-dependency D-Bus fallback when `notify-send` is not installed.
    let hints = format!("{{'urgency': <byte {}>}}", urgency.as_dbus_byte());
    let _ = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.Notifications",
            "--object-path",
            "/org/freedesktop/Notifications",
            "--method",
            "org.freedesktop.Notifications.Notify",
            "Rufix",
            "0",
            "rufix",
            title,
            body,
            "[]",
            &hints,
            "-1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

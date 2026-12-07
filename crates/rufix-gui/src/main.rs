//! Rufix GUI — a clean, minimal GPUI desktop app for creating bootable
//! Windows USB drives from an ISO, with built-in unattended setup options.

mod app;
mod components;
mod i18n;
mod state;
mod theme;

fn main() {
    app::RufixApp::run();
}

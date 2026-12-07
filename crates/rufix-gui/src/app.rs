//! GPUI view, layout and event wiring for the Rufix desktop app.
//!
//! A single light-grey column: a top bar, one scrolling body and a footer that
//! always stays visible. All state transitions live in [`GuiState`]; this
//! module only renders it and forwards user events.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui::{
    ClipboardItem,
    actions, div, point, prelude::*, px, relative, size, App, Application, Bounds, ClickEvent,
    Context, CursorStyle, Decorations, Div, ElementId, FocusHandle, FontWeight, Hsla, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathPromptOptions, Render,
    ResizeEdge, ScrollHandle, SharedString, Tiling, Timer, TitlebarOptions, Window, WindowBounds,
    WindowControlArea, WindowControls, WindowDecorations, WindowOptions,
};
use rufix::devices::{format_bytes, list_devices, BlockDevice, BlockDeviceMonitor};
use rufix::download::{self as dl, Arch as DlArch, Release};
use rufix::hash::compute_all_checksums;
use rufix::iso::{inspect_iso, IsoReport};
use rufix::notify::{send_notification, Urgency};
use rufix::options::{
    Architecture, BadBlocksPasses, BootSelection, ClusterSize, FileSystem, ImageOption,
    PartitionScheme, TargetSystem, WriteMode, GIB,
};
use rufix::ventoy::supported_extensions_display;

use crate::components::{self, ButtonKind, WindowControlKind};
use crate::state::{bug_report_url, system_summary, DownloadJob, DownloadUi, GuiState, OsChoice, WueOpenOrigin, SILENT_ACK_LABELS};
use crate::i18n::tr;
use crate::theme;

actions!(rufix_gui, [Quit]);

/// An event streamed from the privileged writer thread.
enum WriteEvent {
    Line(String),
    Done(Option<i32>),
    SpawnError(String),
}

enum WritePurpose {
    Flash,
    Save(PathBuf),
}

/// The single root view. All state transitions live in [`GuiState`]; this view
/// only renders them and forwards user events.
pub struct RufixApp {
    state: GuiState,
    volume_focus: FocusHandle,
    wue_username_focus: FocusHandle,
    wue_computer_focus: FocusHandle,
    wue_setup_cmd_focus: FocusHandle,
    wue_logon_cmd_focus: FocusHandle,
    wue_timezone_focus: FocusHandle,
    wue_locale_focus: FocusHandle,
    wue_keyboard_focus: FocusHandle,
    modal_focus: FocusHandle,
    demo_mode: bool,
    scan_in_flight: bool,
    rescan_pending: bool,
    wue_expanded: bool,
    show_plan: bool,
    body_scroll: ScrollHandle,
    scrollbar_drag: Option<(f32, f32)>,
    _device_monitor: Option<BlockDeviceMonitor>,
    /// A newer release, found by the startup update check.
    update: Option<rufix::update::Update>,
}

impl RufixApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let variant = demo_variant();
        let demo_mode = variant.is_some();
        let mut app = Self {
            state: GuiState::new(),
            volume_focus: cx.focus_handle(),
            wue_username_focus: cx.focus_handle(),
            wue_computer_focus: cx.focus_handle(),
            wue_setup_cmd_focus: cx.focus_handle(),
            wue_logon_cmd_focus: cx.focus_handle(),
            wue_timezone_focus: cx.focus_handle(),
            wue_locale_focus: cx.focus_handle(),
            wue_keyboard_focus: cx.focus_handle(),
            modal_focus: cx.focus_handle(),
            demo_mode,
            scan_in_flight: false,
            rescan_pending: false,
            wue_expanded: false,
            show_plan: false,
            body_scroll: ScrollHandle::new(),
            scrollbar_drag: None,
            _device_monitor: None,
            update: None,
        };
        if app.demo_mode {
            app.seed_demo(variant.as_deref());
        } else {
            app.spawn_device_scan(cx);
            app.start_usb_hotplug_monitor(cx);
            app.spawn_update_check(cx);
        }
        app
    }

    /// Ask GitHub once, in the background, whether a newer release exists.
    /// Only shows a notice; nothing is downloaded. Failures are just logged.
    fn spawn_update_check(&mut self, cx: &mut Context<Self>) {
        if rufix::update::disabled() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { rufix::update::check() }).await;
            this.update(cx, |view, cx| {
                match result {
                    Ok(Some(update)) => {
                        view.state.push_log(format!("Rufix {} is available: {}", update.version, update.url));
                        view.update = Some(update);
                    }
                    Ok(None) => {}
                    Err(error) => view.state.push_log(format!("Update check failed: {error:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn run() {
        Application::new().run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(900.0), px(740.0)), cx);
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Rufix".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    window_decorations: Some(WindowDecorations::Client),
                    app_id: Some("rufix".to_string()),
                    window_min_size: Some(size(px(380.0), px(460.0))),
                    ..Default::default()
                },
                |window, cx| {
                    cx.new(|cx| {
                        cx.observe_window_appearance(window, |_, window, _| {
                            window.refresh();
                        })
                        .detach();
                        Self::new(cx)
                    })
                },
            )
            .expect("failed to open the Rufix window");
            cx.activate(true);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([gpui::KeyBinding::new("cmd-q", Quit, None)]);
        });
    }

    // -----------------------------------------------------------------
    // Scanning
    // -----------------------------------------------------------------

    fn spawn_device_scan(&mut self, cx: &mut Context<Self>) {
        self.spawn_device_scan_inner(false, cx);
    }

    fn spawn_device_scan_inner(&mut self, from_hotplug: bool, cx: &mut Context<Self>) {
        if self.demo_mode {
            return;
        }
        if self.scan_in_flight {
            if from_hotplug {
                self.rescan_pending = true;
            }
            return;
        }
        self.scan_in_flight = true;
        if !from_hotplug {
            self.state.status_message = "Scanning drives…".to_string();
            cx.notify();
        }
        let include_usb_hard_drives = self.state.config.advanced_drive.list_usb_hard_drives;
        cx.spawn(async move |this, cx| {
            let devices = cx
                .background_spawn(async move { list_devices(include_usb_hard_drives, false) })
                .await;
            this.update(cx, |view, cx| {
                view.scan_in_flight = false;
                let mut should_notify = !from_hotplug;
                match devices {
                    Ok(devices) => {
                        if from_hotplug {
                            should_notify = view.state.refresh_devices_hotplug(devices);
                        } else {
                            view.state.refresh_devices(devices);
                        }
                    }
                    Err(error) => {
                        if !from_hotplug {
                            view.state.status_message = "Could not list block devices.".to_string();
                            view.state.push_log(format!("lsblk error: {error:#}"));
                        }
                    }
                }
                if view.rescan_pending {
                    view.rescan_pending = false;
                    view.spawn_device_scan_inner(true, cx);
                }
                if should_notify {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Listen to kernel/udev block device events via `udevadm monitor` with
    /// ~0% idle CPU and instant wakeup on USB plug/unplug.
    fn start_usb_hotplug_monitor(&mut self, cx: &mut Context<Self>) {
        match BlockDeviceMonitor::start(Duration::from_millis(250)) {
            Ok(monitor) => {
                let rx = monitor.receiver();
                self._device_monitor = Some(monitor);
                cx.spawn(async move |this, cx| loop {
                    let rx_clone = rx.clone();
                    let event = cx
                        .background_spawn(async move {
                            rx_clone.lock().ok().and_then(|guard| guard.recv().ok())
                        })
                        .await;
                    if event.is_none() {
                        break;
                    }
                    let alive = this.update(cx, |view, cx| {
                        // Ignore udev churn caused by our own flashing steps.
                        if !view.state.is_running {
                            view.spawn_device_scan_inner(true, cx);
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                })
                .detach();
            }
            Err(err) => {
                self.state
                    .push_log(format!("USB auto-detection unavailable: {err:#}"));
            }
        }
    }

    fn choose_ventoy_images(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Select Ventoy bootable images (.iso, .wim, .img, .vhd, .vhdx, .efi)".into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => paths,
                Ok(Ok(_)) => return,
                Ok(Err(error)) => {
                    this.update(cx, |view, cx| {
                        view.state
                            .push_log(format!("Ventoy image picker error: {error}"));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Err(_) => return,
            };
            this.update(cx, |view, cx| {
                view.state.add_ventoy_images(paths);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -----------------------------------------------------------------
    // Async actions & event handlers
    // -----------------------------------------------------------------

    fn choose_iso(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select Disk or ISO image".into()),
        });
        cx.spawn(async move |this, cx| {
            let path = match receiver.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => path,
                    None => return,
                },
                Ok(Ok(None)) => return,
                Ok(Err(error)) => {
                    this.update(cx, |view, cx| {
                        view.state.push_log(format!("Image picker error: {error}"));
                        view.state.status_message = "File picker failed.".to_string();
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Err(error) => {
                    this.update(cx, |view, cx| {
                        view.state
                            .push_log(format!("File picker unavailable: {error}"));
                        view.state.status_message = "File picker unavailable.".to_string();
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };

            this.update(cx, |view, cx| view.load_image(path, cx)).ok();
        })
        .detach();
    }

    /// Inspect `path` in the background and make it the selected image.
    fn load_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let inspection = cx
                .background_spawn(async move {
                    let result = inspect_iso(&path, false);
                    (path, result)
                })
                .await;
            this.update(cx, |view, cx| {
                let (path, result) = inspection;
                match result {
                    Ok(report) => {
                        let dd = report.is_dd_only;
                        view.state.apply_iso_report(report);
                        view.state.set_write_mode(if dd {
                            WriteMode::DdImage
                        } else {
                            WriteMode::IsoImage
                        });
                    }
                    Err(error) => {
                        let msg = format!("{error:#}");
                        view.state.set_iso_error(msg.clone());
                        view.state
                            .push_log(format!("ISO inspect failed: {}", path.display()));
                        if !view.demo_mode {
                            send_notification("Rufix — Image Error", msg, Urgency::Critical);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_checksums(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(iso_path) = self.state.config.iso_path.clone() else {
            return;
        };
        self.state.checksums_modal_open = true;
        window.focus(&self.modal_focus);
        if self.state.checksums.is_some() || self.state.checksums_loading {
            cx.notify();
            return;
        }
        self.state.checksums_loading = true;
        self.state.checksums_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { compute_all_checksums(&iso_path) })
                .await;
            this.update(cx, |view, cx| {
                view.state.checksums_loading = false;
                match result {
                    Ok(sums) => {
                        view.state
                            .push_log(format!("SHA-256 ({}): {}", sums.size_bytes, sums.sha256));
                        view.state.checksums = Some(sums);
                    }
                    Err(error) => {
                        let message = format!("{error:#}");
                        view.state
                            .push_log(format!("Checksum computation failed: {message}"));
                        view.state.checksums_error = Some(message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -----------------------------------------------------------------
    // Windows ISO download
    // -----------------------------------------------------------------

    fn open_download(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.state.download.open(false);
        window.focus(&self.modal_focus);
        cx.notify();
    }

    fn open_ventoy_download(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.state.download.open(true);
        window.focus(&self.modal_focus);
        cx.notify();
    }

    /// Show an OS's options (and tick it in multi mode). Windows languages
    /// are fetched only now, once the user has picked Windows.
    fn focus_download_os(&mut self, choice: OsChoice, cx: &mut Context<Self>) {
        if self.state.download.running {
            return;
        }
        if self.state.download.focus(choice) {
            self.fetch_download_languages(cx);
        }
        cx.notify();
    }

    fn choose_download_dir(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Save downloaded ISOs in".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(dir) = paths.into_iter().next() {
                    this.update(cx, |view, cx| {
                        if !view.state.download.running {
                            view.state.push_log(format!("Downloads will be saved in {}", dir.display()));
                            view.state.download.out_dir = dir;
                        }
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Fetch the language list for the selected release/arch, unless it is
    /// already loaded or loading.
    fn fetch_download_languages(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.state.download;
        if self.demo_mode || ui.running || ui.languages_loading || !ui.languages.is_empty() {
            return;
        }
        ui.languages_loading = true;
        ui.error = None;
        let (release, arch, generation) = (ui.release, ui.arch, ui.languages_generation);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { dl::list_skus(release, arch, &dl::new_session_id()?) })
                .await;
            this.update(cx, |view, cx| {
                let ui = &mut view.state.download;
                if ui.languages_generation != generation {
                    return;
                }
                match result {
                    Ok(skus) => ui.set_languages(skus),
                    Err(error) => {
                        ui.languages_loading = false;
                        ui.error = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_download_arch(&mut self, arch: DlArch, cx: &mut Context<Self>) {
        self.state.download.set_arch(arch);
        self.fetch_download_languages(cx);
        cx.notify();
    }

    /// Run the queued downloads one after another on a worker thread (curl
    /// blocks) and poll its events, like the privileged writer. One at a time
    /// keeps Microsoft's request screening calm; a failed item does not stop
    /// the rest. Finished files become the selected image, or join the Ventoy
    /// image list when the queue was started from there.
    fn start_download(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.download.can_start() {
            return;
        }
        let jobs = self.state.download.jobs();
        let cancel = self.state.download.start();
        let total = jobs.len();
        enum DlEvent {
            Begin(usize, String),
            Phase(String),
            Progress(usize, f64, String),
            Finished(String, Result<(PathBuf, String), String>),
            AllDone,
        }
        let (sender, receiver) = mpsc::channel::<DlEvent>();
        std::thread::spawn(move || {
            for (index, job) in jobs.into_iter().enumerate() {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let label = job.label();
                let _ = sender.send(DlEvent::Begin(index, label.clone()));
                let progress_sender = sender.clone();
                let mut on_progress = |event: rufix::writer::WriteProgress| {
                    let _ = progress_sender.send(match event {
                        rufix::writer::WriteProgress::Phase(msg) => DlEvent::Phase(msg),
                        rufix::writer::WriteProgress::Progress { fraction, detail } => {
                            DlEvent::Progress(index, fraction, detail)
                        }
                    });
                };
                let result = match &job {
                    DownloadJob::Windows(request) => {
                        dl::download_windows(request, Some(&cancel), &mut on_progress).map(|verified| {
                            let verdict = match &verified.official {
                                Some(entry) => format!("matches official {}", entry.label()),
                                None => "not in database".to_string(),
                            };
                            let note = format!("SHA-256 {} ({verdict})", verified.sha256);
                            (verified.path, note)
                        })
                    }
                    DownloadJob::Linux { distro, edition, out_dir } => {
                        rufix::distros::download_linux(distro, edition, out_dir, Some(&cancel), &mut on_progress).map(
                            |done| {
                                let note = format!(
                                    "{} {} matches the published value",
                                    done.checksum.algorithm(),
                                    done.checksum.hex()
                                );
                                (done.path, note)
                            },
                        )
                    }
                };
                let _ = sender.send(DlEvent::Finished(label, result.map_err(|e| format!("{e:#}"))));
            }
            let _ = sender.send(DlEvent::AllDone);
        });

        self.state.push_log(format!(
            "Downloading {total} ISO{} to {}",
            if total == 1 { "" } else { "s" },
            self.state.download.out_dir.display()
        ));
        cx.spawn(async move |this, cx| {
            let mut failures: Vec<String> = Vec::new();
            let mut saved: Vec<PathBuf> = Vec::new();
            let mut current = String::new();
            loop {
                Timer::after(Duration::from_millis(200)).await;
                let mut events = Vec::new();
                while let Ok(event) = receiver.try_recv() {
                    events.push(event);
                }
                let mut finished = false;
                let updated = this.update(cx, |view, cx| {
                    for event in events {
                        match event {
                            DlEvent::Begin(index, label) => {
                                current = if total > 1 {
                                    format!("{} of {total}: {label}", index + 1)
                                } else {
                                    label.clone()
                                };
                                view.state.download.fraction = index as f32 / total as f32;
                                view.state.download.detail = current.clone();
                                view.state.push_log(format!("Downloading {label}"));
                            }
                            DlEvent::Phase(msg) => {
                                view.state.download.detail = format!("{current} — {msg}");
                                view.state.push_log(msg);
                            }
                            DlEvent::Progress(index, fraction, detail) => {
                                view.state.download.fraction = (index as f32 + fraction as f32) / total as f32;
                                view.state.download.detail = format!("{current} — {detail}");
                                view.state.status_message = format!("Downloading ISO… {current} {detail}");
                            }
                            DlEvent::Finished(label, Ok((path, note))) => {
                                view.state.push_log(format!("{label}: {note}"));
                                view.state.push_log(format!("Saved {}", path.display()));
                                if view.state.download.for_ventoy {
                                    view.state.add_ventoy_images(vec![path.clone()]);
                                }
                                saved.push(path);
                            }
                            DlEvent::Finished(label, Err(message)) => {
                                view.state.push_log(format!("{label} failed: {message}"));
                                failures.push(format!("{label}: {message}"));
                            }
                            DlEvent::AllDone => {
                                finished = true;
                                let error = (!failures.is_empty()).then(|| failures.join("\n"));
                                let for_ventoy = view.state.download.for_ventoy;
                                view.state.download.finish(error.clone());
                                view.state.status_message = match (&error, saved.len()) {
                                    (None, 1) => format!("Downloaded {}", saved[0].display()),
                                    (None, n) => format!("Downloaded {n} ISOs"),
                                    (Some(_), _) => "ISO download failed — see log.".to_string(),
                                };
                                if !view.demo_mode {
                                    match &error {
                                        None => send_notification(
                                            "Rufix — Download Complete",
                                            view.state.status_message.clone(),
                                            Urgency::Normal,
                                        ),
                                        Some(message) => send_notification(
                                            "Rufix — Download Failed",
                                            message.clone(),
                                            Urgency::Critical,
                                        ),
                                    }
                                }
                                if !for_ventoy && saved.len() == 1 {
                                    let path = saved[0].clone();
                                    if view.state.is_running {
                                        view.state.push_log(format!(
                                            "Downloaded {}; select it when the current write finishes.",
                                            path.display()
                                        ));
                                    } else {
                                        view.load_image(path, cx);
                                    }
                                }
                            }
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() || finished {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn choose_uefi_ntfs_img(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select uefi-ntfs.img".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |view, cx| {
                        view.state.status_message = format!("UEFI:NTFS image: {}", path.display());
                        view.state
                            .push_log(format!("UEFI:NTFS image set to {}", path.display()));
                        view.state.set_uefi_ntfs_img(Some(path));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn clear_uefi_ntfs_img(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.set_uefi_ntfs_img(None);
        self.state.status_message = "UEFI:NTFS image cleared.".to_string();
        self.state.push_log("UEFI:NTFS image cleared.".to_string());
        cx.notify();
    }

    fn choose_drivers_dir(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select extra Windows drivers folder ($WinPEDriver$)".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |view, cx| {
                        view.state.status_message = format!("Driver folder: {}", path.display());
                        view.state
                            .push_log(format!("Driver folder set to {}", path.display()));
                        view.state.set_drivers_dir(Some(path));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn choose_custom_unattend(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select your own answer file (autounattend.xml / unattend.xml)".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |view, cx| {
                        view.state.set_custom_unattend(Some(path));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn clear_custom_unattend(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.set_custom_unattend(None);
        cx.notify();
    }

    fn clear_drivers_dir(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.set_drivers_dir(None);
        self.state.status_message = "Driver folder cleared.".to_string();
        self.state.push_log("Driver folder cleared.".to_string());
        cx.notify();
    }

    fn export_xml(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let xml = self.state.preview_unattend_xml();
        let filename = self.state.unattend_filename().to_string();
        let receiver = cx.prompt_for_new_path(&home_dir(), Some(&filename));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(target))) = receiver.await else {
                return;
            };
            let result = std::fs::write(&target, xml.as_bytes());
            this.update(cx, |view, cx| {
                match result {
                    Ok(()) => {
                        view.state.status_message = format!("Exported {}", target.display());
                        view.state
                            .push_log(format!("XML exported to {}", target.display()));
                    }
                    Err(error) => {
                        view.state.status_message = "Could not export XML.".to_string();
                        view.state.push_log(format!("XML export failed: {error}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save_settings(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_new_path(
            &home_dir(),
            Some(&format!("rufix-job.{}", rufix::config_file::CONFIG_EXTENSION)),
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = receiver.await else {
                return;
            };
            this.update(cx, |view, cx| {
                match rufix::config_file::save(&view.state.config, &path) {
                    Ok(()) => {
                        view.state.status_message = format!("Saved settings to {}", path.display());
                        view.state.push_log(format!("Saved settings to {} (drive not included)", path.display()));
                    }
                    Err(error) => {
                        view.state.status_message = "Could not save settings.".to_string();
                        view.state.push_log(format!("Saving settings failed: {error:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_settings(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Load Rufix settings (.rufix.json)".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update(cx, |view, cx| {
                match rufix::config_file::load(&path) {
                    Ok(cfg) => {
                        if let Some(iso) = view.state.apply_loaded_config(cfg, &path) {
                            view.inspect_loaded_image(iso, cx);
                        }
                    }
                    Err(error) => {
                        view.state.status_message = "Could not load settings.".to_string();
                        view.state.push_log(format!("Loading settings failed: {error:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Inspect the image named by loaded settings, keeping the loaded layout.
    fn inspect_loaded_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { inspect_iso(&path, false) })
                .await;
            this.update(cx, |view, cx| {
                match result {
                    Ok(report) => view.state.attach_loaded_iso_report(report),
                    Err(error) => view.state.set_iso_error(format!("{error:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save_drive_image(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.state.selected_device().cloned() else {
            return;
        };
        let default_name = format!("{}.img", device.name);
        let receiver = cx.prompt_for_new_path(&home_dir(), Some(&default_name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(output))) = receiver.await else {
                return;
            };
            this.update(cx, |view, cx| {
                if view.demo_mode {
                    view.state.status_message = "Demo mode — saving is disabled.".to_string();
                    view.state
                        .push_log("Demo mode: save request ignored.".to_string());
                    cx.notify();
                    return;
                }
                let Some(args) = view.state.save_image_command_args(&rufix_bin(), &output) else {
                    view.state
                        .finish_write("Cannot build the save-image command.");
                    cx.notify();
                    return;
                };
                view.state.is_running = true;
                view.state.log_open = true;
                view.state.status_message = format!("Saving {}…", device.path);
                view.state.push_log(format!(
                    "Saving raw image from {} to {}",
                    device.path,
                    output.display()
                ));
                view.spawn_privileged(args, WritePurpose::Save(output), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn request_start(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.demo_mode {
            self.state.status_message = "Demo mode — flashing is disabled.".to_string();
            self.state
                .push_log("Demo mode: flash request ignored.".to_string());
            cx.notify();
            return;
        }
        self.state.begin_start_flow();
        if self.state.wue_modal_open
            || self.state.isohybrid_modal_open
            || self.state.confirm_modal_open
        {
            window.focus(&self.modal_focus);
        }
        cx.notify();
    }

    fn dry_run(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.log_dry_run();
        cx.notify();
    }

    fn confirm_write(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        // Build the command *before* `confirm_write()` sets `is_running`, because
        // `write_command_args()` refuses to build while a job is running.
        let Some(args) = self.state.write_command_args(&rufix_bin()) else {
            self.state.cancel_confirm();
            self.state
                .finish_write("Cannot build the flash command — check the image and target.");
            cx.notify();
            return;
        };
        if !self.state.confirm_write() {
            return;
        }
        self.state.status_message = "Launching privileged flasher…".to_string();
        self.state.log_open = true;
        self.state
            .push_log(format!("Executing: pkexec {}", args.join(" ")));
        self.spawn_privileged(args, WritePurpose::Flash, cx);
        cx.notify();
    }

    /// Spawn `pkexec` and stream its stdout/stderr into the activity log.
    fn spawn_privileged(
        &mut self,
        args: Vec<String>,
        purpose: WritePurpose,
        cx: &mut Context<Self>,
    ) {
        let (sender, receiver) = mpsc::channel::<WriteEvent>();
        let thread_sender = sender;
        std::thread::spawn(move || {
            let mut command = Command::new("pkexec");
            command
                .args(&args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(error) => {
                    let _ = thread_sender.send(WriteEvent::SpawnError(error.to_string()));
                    return;
                }
            };

            let stdout_reader = child.stdout.take().map(|stdout| {
                let sender = thread_sender.clone();
                std::thread::spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        match line {
                            Ok(line) => {
                                if sender.send(WriteEvent::Line(line)).is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                })
            });
            let stderr_reader = child.stderr.take().map(|stderr| {
                let sender = thread_sender.clone();
                std::thread::spawn(move || {
                    for line in BufReader::new(stderr).lines() {
                        match line {
                            Ok(line) => {
                                if sender.send(WriteEvent::Line(format!("! {line}"))).is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                })
            });

            if let Some(handle) = stdout_reader {
                let _ = handle.join();
            }
            if let Some(handle) = stderr_reader {
                let _ = handle.join();
            }

            let event = match child.wait() {
                Ok(status) => WriteEvent::Done(status.code()),
                Err(_) => WriteEvent::Done(None),
            };
            let _ = thread_sender.send(event);
        });

        let started = Instant::now();
        cx.spawn(async move |this, cx| {
            let mut last_second = 0u64;
            loop {
                Timer::after(Duration::from_millis(150)).await;

                let mut lines = Vec::new();
                let mut terminal = None;
                while let Ok(event) = receiver.try_recv() {
                    match event {
                        WriteEvent::Line(line) => lines.push(line),
                        WriteEvent::Done(code) => terminal = Some(Ok(code)),
                        WriteEvent::SpawnError(error) => terminal = Some(Err(error)),
                    }
                }

                let elapsed = started.elapsed().as_secs();
                let finished = terminal.is_some();
                let updated = this.update(cx, |view, cx| {
                    for line in lines {
                        view.state.update_flash_progress_from_line(&line);
                        view.state.push_log(line);
                    }
                    if !finished && elapsed >= 1 && elapsed != last_second {
                        last_second = elapsed;
                        view.state.status_message = match &purpose {
                            WritePurpose::Flash => format!("Flashing… {elapsed}s"),
                            WritePurpose::Save(_) => format!("Saving image… {elapsed}s"),
                        };
                    }
                    if let Some(result) = terminal {
                        let failure = match &purpose {
                            WritePurpose::Flash => "Flash failed",
                            WritePurpose::Save(_) => "Save image failed",
                        };
                        let succeeded = matches!(result, Ok(Some(0)));
                        let message = match result {
                            Ok(Some(0)) => match &purpose {
                                WritePurpose::Flash => "Flash completed.".to_string(),
                                WritePurpose::Save(path) => {
                                    format!("Saved disk image to {}", path.display())
                                }
                            },
                            Ok(Some(code)) => {
                                format!("{failure} — writer exited with code {code} — see log.")
                            }
                            Ok(None) => {
                                format!("{failure} — writer terminated unexpectedly.")
                            }
                            Err(error) => {
                                format!("{failure} — could not launch pkexec: {error}")
                            }
                        };
                        if !view.demo_mode {
                            if succeeded {
                                send_notification(
                                    "Rufix — Completed",
                                    message.clone(),
                                    Urgency::Normal,
                                );
                            } else {
                                send_notification(
                                    "Rufix — Error",
                                    message.clone(),
                                    Urgency::Critical,
                                );
                            }
                        }
                        view.state.finish_write(message);
                        // Refresh drives silently after flashing settles.
                        view.spawn_device_scan_inner(true, cx);
                    }
                    cx.notify();
                });

                if updated.is_err() || finished {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_volume_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(next) = handle_text_key(&self.state.config.volume_label, event) {
            self.state.set_volume_label(&next);
            cx.notify();
        }
    }

    fn on_wue_username_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(next) = handle_text_key(&self.state.config.wue.local_username, event) {
            self.state.set_local_username(&next);
            cx.notify();
        }
    }

    fn on_wue_computer_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.state.config.wue.computer_name.clone().unwrap_or_default();
        if let Some(next) = handle_text_key(&current, event) {
            self.state.set_computer_name(&next);
            cx.notify();
        }
    }

    fn on_wue_setup_cmd_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.state.config.wue.setup_commands.first().cloned().unwrap_or_default();
        if let Some(next) = handle_text_key(&current, event) {
            self.state.set_setup_command(&next);
            cx.notify();
        }
    }

    fn on_wue_logon_cmd_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.state.config.wue.first_logon_commands.first().cloned().unwrap_or_default();
        if let Some(next) = handle_text_key(&current, event) {
            self.state.set_first_logon_command(&next);
            cx.notify();
        }
    }

    fn on_wue_timezone_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .state
            .config
            .wue
            .timezone_override
            .as_deref()
            .unwrap_or("");
        if let Some(next) = handle_text_key(current, event) {
            self.state.set_timezone_override(&next);
            cx.notify();
        }
    }

    fn on_wue_locale_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .state
            .config
            .wue
            .locale_override
            .as_deref()
            .unwrap_or("");
        if let Some(next) = handle_text_key(current, event) {
            self.state.set_locale_override(&next);
            cx.notify();
        }
    }

    fn on_wue_keyboard_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .state
            .config
            .wue
            .keyboard_override
            .as_deref()
            .unwrap_or("");
        if let Some(next) = handle_text_key(current, event) {
            self.state.set_keyboard_override(&next);
            cx.notify();
        }
    }

    fn set_advanced_mode(&mut self, advanced: bool) {
        if self.state.show_advanced_drive != advanced {
            self.state.toggle_advanced_drive_panel();
        }
        if self.state.show_advanced_format != advanced {
            self.state.toggle_advanced_format_panel();
        }
        self.state.reconcile();
    }

    fn close_modals(&mut self) {
        if self.state.wue_modal_open {
            self.state.cancel_wue_modal();
        }
        self.state.checksums_modal_open = false;
        self.state.download.modal_open = false;
        if self.state.isohybrid_modal_open {
            self.state.cancel_isohybrid_modal();
        }
        if self.state.confirm_modal_open {
            self.state.cancel_confirm();
        }
    }

    fn dismiss_modals(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.blur();
        self.close_modals();
        cx.notify();
    }

    fn dismiss_modals_on_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            window.blur();
            self.close_modals();
            cx.notify();
        }
    }

    // -----------------------------------------------------------------
    // Demo mode
    // -----------------------------------------------------------------

    fn seed_demo(&mut self, variant: Option<&str>) {
        self.state.refresh_devices(vec![
            BlockDevice {
                name: "sdb".to_string(),
                path: "/dev/sdb".to_string(),
                size_bytes: 32 * GIB,
                model: "Ultra Fit".to_string(),
                vendor: "SanDisk".to_string(),
                transport: "usb".to_string(),
                removable: true,
                is_usb: true,
                sector_size: 512,
                label: Some("RUFIX_DEMO".to_string()),
                read_only: false,
                has_system_mount: false,
                partitions: Vec::new(),
            },
            BlockDevice {
                name: "nvme0n1".to_string(),
                path: "/dev/nvme0n1".to_string(),
                size_bytes: 1024 * GIB,
                model: "990 PRO 1TB".to_string(),
                vendor: "Samsung".to_string(),
                transport: "nvme".to_string(),
                removable: false,
                is_usb: false,
                sector_size: 512,
                label: None,
                read_only: false,
                has_system_mount: true,
                partitions: Vec::new(),
            },
        ]);
        self.state.select_device("/dev/sdb");

        let report = demo_iso_report(variant);
        let dd = report.is_dd_only;
        self.state.apply_iso_report(report);
        self.state.set_write_mode(if dd {
            WriteMode::DdImage
        } else {
            WriteMode::IsoImage
        });

        if variant == Some("advanced") {
            self.state.show_advanced_drive = true;
            self.state.show_advanced_format = true;
            self.wue_expanded = true;
        }

        if variant == Some("windows-setup") {
            self.wue_expanded = true;
            self.state.set_bypass_tpm_secureboot_ram(true);
            self.state.set_bypass_online_account(true);
            self.state.set_create_local_account(true);
            self.state.set_local_username("Rufix");
            self.state.set_disable_data_collection(true);
            self.state.set_disable_bitlocker(true);
            self.state.set_qol_enhancements(true);
        }

        if variant == Some("update") {
            self.update = Some(rufix::update::Update {
                version: "0.4.0".into(),
                url: format!("{}/tag/v0.4.0", rufix::update::RELEASES_URL),
            });
        }

        if variant == Some("download") {
            self.state.download.open(false);
            self.state.download.focus(OsChoice::Linux("debian"));
            self.state.download.set_edition("debian", "kde");
        }

        if variant == Some("ventoy-download") {
            self.state.show_advanced_drive = true;
            self.state.set_boot_selection(BootSelection::Ventoy);
            self.state.download.open(true);
            for distro in ["fedora", "cachyos", "pikaos"] {
                self.state.download.focus(OsChoice::Linux(distro));
            }
            self.state.download.set_edition("pikaos", "Hyprland");
        }

        self.state
            .push_log("Demo mode: seeded sample drives and image.".to_string());
        self.state
            .push_log("Demo mode: privileged flashing is disabled.".to_string());
        self.state.status_message = "Demo mode — flashing is disabled.".to_string();
    }

    // -----------------------------------------------------------------
    // Render — top bar
    // -----------------------------------------------------------------

    fn render_topbar(
        &self,
        narrow: bool,
        chrome: WindowChrome,
        window_controls: WindowControls,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let advanced = self.state.show_advanced_drive || self.state.show_advanced_format;

        let brand = div()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .child(
                div()
                    .flex_none()
                    .font_family(theme::FONT_MONO)
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(theme::TEXT_TITLE))
                    .line_height(px(16.0))
                    .text_color(theme::text())
                    .child("RUFIX"),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(theme::FONT_SANS)
                    .text_size(px(10.0))
                    .line_height(px(12.0))
                    .text_color(theme::muted())
                    .child(concat!("v", env!("CARGO_PKG_VERSION"))),
            )
            .child(
                div()
                    .id("project-link")
                    .flex_none()
                    .font_family(theme::FONT_SANS)
                    .text_size(px(10.0))
                    .line_height(px(12.0))
                    .text_color(theme::muted())
                    .underline()
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme::text()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.open_url(rufix::update::PROJECT_URL))
                    .child(rufix::update::PROJECT_HOST),
            );
        let brand = match &self.update {
            Some(update) => {
                let url = update.url.clone();
                brand.child(
                    div()
                        .id("update-notice")
                        .flex_none()
                        .px(px(6.0))
                        .py(px(1.0))
                        .bg(theme::text())
                        .font_family(theme::FONT_SANS)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(10.0))
                        .line_height(px(12.0))
                        .text_color(theme::inverse())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::primary_hover()))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .child(format!("Update available: v{} →", update.version)),
                )
            }
            None => brand,
        };

        let mode_controls = div()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(components::segmented(
                "mode-simple",
                "Simple",
                !advanced,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.set_advanced_mode(false);
                    cx.notify();
                }),
            ))
            .child(components::segmented(
                "mode-advanced",
                "Advanced",
                advanced,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.set_advanced_mode(true);
                    cx.notify();
                }),
            ));

        let window_buttons = chrome.show_controls.then(|| {
            let mut group = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(theme::SPACE_1))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if chrome.show_minimize {
                group = group.child(components::window_control_button(
                    "window-minimize",
                    WindowControlKind::Minimize,
                    |_, window, _| window.minimize_window(),
                ));
            }
            group.child(components::window_control_button(
                "window-close",
                WindowControlKind::Close,
                |_, window, _| window.remove_window(),
            ))
        });

        let bar = div()
            .id("topbar")
            .flex_none()
            .min_h(px(theme::TOPBAR_H))
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::line())
            .px(px(theme::GUTTER))
            .py(px(theme::SPACE_2))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, move |event, window, _| {
                if event.click_count == 2 && window_controls.maximize {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
            .on_mouse_down(MouseButton::Right, move |event, window, _| {
                if window_controls.window_menu {
                    window.show_window_menu(event.position);
                }
            })
            .flex()
            .gap(px(theme::SPACE_2));

        if narrow {
            let mut top_row = div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(theme::SPACE_2))
                .child(brand);
            if let Some(buttons) = window_buttons {
                top_row = top_row.child(buttons);
            }
            bar.flex_col()
                .items_start()
                .child(top_row)
                .child(mode_controls)
        } else {
            let mut right = div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(mode_controls);
            if let Some(buttons) = window_buttons {
                right = right
                    .child(div().flex_none().w(px(1.0)).h(px(18.0)).bg(theme::rule()))
                    .child(buttons);
            }
            bar.items_center()
                .justify_between()
                .child(brand)
                .child(right)
        }
    }

    // -----------------------------------------------------------------
    // Render — IMAGE
    // -----------------------------------------------------------------

    fn render_image(&self, cx: &mut Context<Self>) -> Div {
        let cfg = &self.state.config;
        let mut section = section_base("IMAGE");

        let mut boots = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(theme::SPACE_1));
        for boot in self.state.allowed_boot_selections() {
            boots = boots.child(components::segmented(
                SharedString::new(format!("boot-{boot:?}")),
                boot.display_name(),
                cfg.boot_selection == boot,
                cx.listener(move |view: &mut Self, _, _, cx| {
                    view.state.set_boot_selection(boot);
                    cx.notify();
                }),
            ));
        }
        section = section.child(field("Boot selection", boots));

        if cfg.boot_selection == BootSelection::DiskOrIsoImage {
            let has_image = cfg.iso_path.is_some();
            let picker_label = if has_image {
                "Change ISO / IMG…"
            } else {
                "Choose ISO / IMG…"
            };
            let row = div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(components::button(
                    "choose-image",
                    picker_label,
                    ButtonKind::Secondary,
                    !self.state.is_running,
                    cx.listener(Self::choose_iso),
                ))
                .child(components::button(
                    "download-open",
                    "Download…",
                    ButtonKind::Secondary,
                    !self.state.is_running,
                    cx.listener(Self::open_download),
                ))
                .child(components::button(
                    "checksums-open",
                    "#",
                    ButtonKind::Ghost,
                    self.state.can_compute_checksums(),
                    cx.listener(Self::open_checksums),
                ))
                .child(components::status_text(
                    if self
                        .state
                        .iso_report
                        .as_ref()
                        .map(|report| report.is_dd_only)
                        .unwrap_or(false)
                    {
                        "RAW (DD)"
                    } else if has_image {
                        "ISO"
                    } else {
                        "NO IMAGE"
                    },
                    false,
                ));
            section = section.child(row);

            if let Some(path) = cfg.iso_path.as_deref() {
                section = section.child(path_block(path));
            } else {
                section = section.child(components::empty_box("Choose an ISO or IMG image…"));
            }

            if let Some(error) = &self.state.iso_error {
                section = section.child(components::error_line(error.clone()));
                section = section.child(components::muted_line(
                    "If this file is not a bootable ISO it can still be written as a raw image.",
                ));
            }

            if let Some(report) = &self.state.iso_report {
                section = section.child(iso_meta_line(report));
                if report.is_dd_only {
                    section = section.child(components::muted_line(
                        "Raw images are written byte-for-byte in DD mode.",
                    ));
                } else if report.is_isohybrid {
                    section = section.child(components::muted_line(
                        "ISOHybrid image: ISO mode copies files (customizable), DD mode clones sectors.",
                    ));
                }
            }

            if let Some(option) = self.render_image_option(cx) {
                section = section.child(option);
            }

            if let Some(cap_err) = self.state.capacity_error() {
                section = section.child(components::error_line(cap_err));
            }
        } else if cfg.boot_selection == BootSelection::Ventoy {
            let total_bytes = self.state.ventoy_images_total_bytes();
            let count = cfg.ventoy_images.len();
            let summary = if count == 0 {
                "NO IMAGES QUEUED".to_string()
            } else {
                format!("{count} IMAGE{} ({})", if count == 1 { "" } else { "S" }, format_bytes(total_bytes))
            };
            section = section.child(components::muted_line(format!(
                "Flashes the latest official Ventoy release (SHA-256 verified) and copies & verifies your images. Supported formats: {}.",
                supported_extensions_display()
            )));
            let row = div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(components::button(
                    "ventoy-add-images",
                    "Add Images…",
                    ButtonKind::Secondary,
                    !self.state.is_running,
                    cx.listener(Self::choose_ventoy_images),
                ))
                .child(components::button(
                    "ventoy-download-images",
                    "Download ISOs…",
                    ButtonKind::Secondary,
                    !self.state.is_running,
                    cx.listener(Self::open_ventoy_download),
                ))
                .child(components::button(
                    "ventoy-clear-images",
                    "Clear",
                    ButtonKind::Ghost,
                    !self.state.is_running && !cfg.ventoy_images.is_empty(),
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.clear_ventoy_images();
                        cx.notify();
                    }),
                ))
                .child(components::status_text(summary, false));
            section = section.child(row);

            if cfg.ventoy_images.is_empty() {
                section = section.child(components::empty_box(
                    "Optional: add one or more .iso / .wim / .img / .vhd / .vhdx / .efi files, or download Windows and Linux ISOs, to copy & verify right after flashing Ventoy.",
                ));
            } else {
                let mut list = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1));
                for (idx, path) in cfg.ventoy_images.iter().enumerate() {
                    let size_text = std::fs::metadata(path)
                        .map(|m| format_bytes(m.len()))
                        .unwrap_or_else(|_| "missing".to_string());
                    let item = div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(theme::SPACE_2))
                        .px(px(theme::SPACE_2))
                        .py(px(theme::SPACE_1))
                        .bg(theme::white())
                        .border_1()
                        .border_color(theme::rule())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(theme::SPACE_2))
                                .child(clipped_line(
                                    file_name_of(path),
                                    false,
                                    true,
                                    theme::TEXT_BODY,
                                    theme::text(),
                                ))
                                .child(components::status_text(size_text, false)),
                        )
                        .child(components::button(
                            SharedString::new(format!("ventoy-rm-{idx}")),
                            "Remove",
                            ButtonKind::Ghost,
                            !self.state.is_running,
                            cx.listener(move |view: &mut Self, _, _, cx| {
                                view.state.remove_ventoy_image(idx);
                                cx.notify();
                            }),
                        ));
                    list = list.child(item);
                }
                section = section.child(list);
            }

            if self.state.ventoy_has_windows_iso() {
                let drivers_label = cfg
                    .drivers_dir
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "None".to_string());
                section = section.child(path_override_row(
                    "drivers-ventoy",
                    "Windows drivers ($WinPEDriver$)",
                    drivers_label,
                    cfg.drivers_dir.is_some(),
                    cx.listener(Self::choose_drivers_dir),
                    cx.listener(Self::clear_drivers_dir),
                ));
                for note in self.state.ventoy_own_answer_notes() {
                    section = section.child(components::muted_line(format!("Note: {note}")));
                }
            }

            if let Some(err) = &self.state.ventoy_image_error {
                section = section.child(components::error_line(err.clone()));
            }
            if let Some(cap_err) = self.state.capacity_error() {
                section = section.child(components::error_line(cap_err));
            }
        } else if cfg.boot_selection == BootSelection::UefiNtfs && cfg.uefi_ntfs_img.is_none() {
            section = section.child(components::error_line(
                "UEFI:NTFS requires a uefi-ntfs.img — choose one under Advanced drive properties.",
            ));
        }

        section
    }

    fn render_image_option(&self, cx: &mut Context<Self>) -> Option<Div> {
        let cfg = &self.state.config;
        if cfg.boot_selection != BootSelection::DiskOrIsoImage {
            return None;
        }
        let report = self.state.iso_report.as_ref()?;

        if report.is_windows_iso || report.has_wintogo {
            let w2g = cfg.image_option == ImageOption::WindowsToGo;
            let row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_1))
                .child(components::segmented(
                    "image-option-standard",
                    "Standard Windows installation",
                    !w2g,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state
                            .set_image_option(ImageOption::StandardWindowsInstallation);
                        cx.notify();
                    }),
                ))
                .child(components::segmented(
                    "image-option-w2g",
                    "Windows To Go",
                    w2g,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.set_image_option(ImageOption::WindowsToGo);
                        cx.notify();
                    }),
                ));
            return Some(field("Image option", row));
        }

        if report.has_persistence {
            let current_mb = cfg.image_option.persistence_mb();
            let sizes = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_1))
                .child(components::segmented(
                    "persist-0",
                    "No persistence",
                    current_mb == 0,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.set_persistence_mb(0);
                        cx.notify();
                    }),
                ))
                .child(components::segmented(
                    "persist-1024",
                    "1 GB",
                    current_mb == 1024,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.set_persistence_mb(1024);
                        cx.notify();
                    }),
                ))
                .child(components::segmented(
                    "persist-2048",
                    "2 GB",
                    current_mb == 2048,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.set_persistence_mb(2048);
                        cx.notify();
                    }),
                ))
                .child(components::segmented(
                    "persist-4096",
                    "4 GB",
                    current_mb == 4096,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.set_persistence_mb(4096);
                        cx.notify();
                    }),
                ));
            let adjust = div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(components::button(
                    "persist-dec",
                    "-256 MB",
                    ButtonKind::Ghost,
                    current_mb > 0,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.adjust_persistence_mb(-256);
                        cx.notify();
                    }),
                ))
                .child(components::status_text(
                    cfg.image_option.display_name(),
                    false,
                ))
                .child(components::button(
                    "persist-inc",
                    "+256 MB",
                    ButtonKind::Ghost,
                    true,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.adjust_persistence_mb(256);
                        cx.notify();
                    }),
                ));
            return Some(field(
                "Persistent partition size",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .child(sizes)
                    .child(adjust),
            ));
        }

        None
    }

    // -----------------------------------------------------------------
    // Render — TARGET
    // -----------------------------------------------------------------

    fn render_target(&self, cx: &mut Context<Self>) -> Div {
        let mut section = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_3))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(components::section_header("TARGET")),
                    )
                    .child(components::status_text(
                        format!(
                            "{} drive{}",
                            self.state.devices.len(),
                            if self.state.devices.len() == 1 {
                                ""
                            } else {
                                "s"
                            }
                        ),
                        false,
                    ))
                    .child(components::button(
                        "refresh-devices",
                        "Refresh",
                        ButtonKind::Ghost,
                        !self.demo_mode && !self.state.is_running,
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.spawn_device_scan(cx);
                        }),
                    )),
            );

        if self.state.devices.is_empty() {
            section = section.child(components::empty_box(
                "No removable drives detected. Plug in a USB drive — it will appear automatically.",
            ));
        } else {
            let mut list = div()
                .id("device-list-scroll")
                .w_full()
                .min_w_0()
                .max_h(px(144.0))
                .overflow_y_scroll()
                .flex()
                .flex_col();
            for device in &self.state.devices {
                let path = device.path.clone();
                let selected = device.path == self.state.config.device_path;
                list = list.child(components::device_row(
                    device,
                    selected,
                    cx.listener(move |view: &mut Self, _, _, cx| {
                        view.state.select_device(&path);
                        cx.notify();
                    }),
                ));
            }
            section = section.child(components::list_frame(list));
        }

        section = section.child(flag_row(
            "list-usb-hard-drives",
            "List USB hard drives",
            None,
            self.state.config.advanced_drive.list_usb_hard_drives,
            !self.state.is_running,
            cx.listener(|view: &mut Self, _, _, cx| {
                let next = !view.state.config.advanced_drive.list_usb_hard_drives;
                view.state.set_list_usb_hard_drives(next);
                view.spawn_device_scan(cx);
                cx.notify();
            }),
        ));

        if self.state.can_save_image() {
            section = section.child(div().flex().justify_end().child(components::button(
                "save-image",
                "Save Image…",
                ButtonKind::Ghost,
                self.state.can_save_image() && !self.demo_mode,
                cx.listener(Self::save_drive_image),
            )));
        }

        if self.state.show_advanced_drive && !self.state.is_ventoy() {
            section = section.child(self.render_advanced_drive(cx));
        }

        section
    }

    fn render_advanced_drive(&self, cx: &mut Context<Self>) -> Div {
        let advanced = &self.state.config.advanced_drive;
        let uefi_label = self
            .state
            .config
            .uefi_ntfs_img
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "None (uses GPT ESP or built-in)".to_string());
        let drivers_label = self
            .state
            .config
            .drivers_dir
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "None".to_string());

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .child(field_label("Advanced drive properties"))
            .child(flag_row(
                "adv-old-bios",
                "Add fixes for old BIOSes (extra partition, align, etc.)",
                None,
                advanced.add_old_bios_fixes,
                self.state.can_enable_old_bios_fixes(),
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.advanced_drive.add_old_bios_fixes;
                    view.state.set_old_bios_fixes(next);
                    cx.notify();
                }),
            ))
            .child(flag_row(
                "adv-uefi-validation",
                "Use Rufus MBR with BIOS ID / Enable UEFI media validation",
                None,
                advanced.enable_uefi_media_validation,
                self.state.can_enable_uefi_validation(),
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view
                        .state
                        .config
                        .advanced_drive
                        .enable_uefi_media_validation;
                    view.state.set_uefi_media_validation(next);
                    cx.notify();
                }),
            ))
            .child(flag_row(
                "adv-dual-uefi-bios",
                "Allow dual UEFI/BIOS partition layout (Alt-E)",
                None,
                advanced.allow_dual_uefi_bios,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.advanced_drive.allow_dual_uefi_bios;
                    view.state.set_allow_dual_uefi_bios(next);
                    cx.notify();
                }),
            ))
            .child(flag_row(
                "adv-expert",
                "Expert mode (unlocks S-Mode restriction in Windows setup)",
                None,
                advanced.expert_mode,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.advanced_drive.expert_mode;
                    view.state.set_expert_mode(next);
                    cx.notify();
                }),
            ))
            .child(path_override_row(
                "uefi-adv",
                "UEFI:NTFS image (.img)",
                uefi_label,
                self.state.config.uefi_ntfs_img.is_some(),
                cx.listener(Self::choose_uefi_ntfs_img),
                cx.listener(Self::clear_uefi_ntfs_img),
            ))
            .child(path_override_row(
                "drivers-adv",
                "Inject drivers ($WinPEDriver$)",
                drivers_label,
                self.state.config.drivers_dir.is_some(),
                cx.listener(Self::choose_drivers_dir),
                cx.listener(Self::clear_drivers_dir),
            ))
    }

    // -----------------------------------------------------------------
    // Render — OPTIONS
    // -----------------------------------------------------------------

    fn render_options(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let cfg = &self.state.config;
        let disk_size = self.state.disk_size();
        let mut section = section_base("OPTIONS");

        let max_label = cfg.file_system.max_label_len();
        let volume_focused = self.volume_focus.is_focused(window);
        section = section.child(field(
            &format!("Volume label (max {max_label} chars)"),
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(text_input(
                    "volume-label-input",
                    &self.volume_focus,
                    volume_focused,
                    &cfg.volume_label,
                    "RUFIX",
                    false,
                    cx.listener(Self::on_volume_key),
                ))
                .child(components::button(
                    "reset-label",
                    "Reset",
                    ButtonKind::Ghost,
                    cfg.user_edited_label,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.reset_volume_label();
                        cx.notify();
                    }),
                )),
        ));

        let mut schemes = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(theme::SPACE_1));
        for scheme in self.state.allowed_partition_schemes() {
            schemes = schemes.child(components::segmented(
                SharedString::new(format!("scheme-{scheme:?}")),
                scheme.display_name(),
                cfg.partition_scheme == scheme,
                cx.listener(move |view: &mut Self, _, _, cx| {
                    view.state.set_partition_scheme(scheme);
                    cx.notify();
                }),
            ));
        }
        section = section.child(field("Partition scheme", schemes));

        let mut targets = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(theme::SPACE_1));
        for target in self.state.allowed_target_systems() {
            targets = targets.child(components::segmented(
                SharedString::new(format!("target-{target:?}")),
                target.display_name(),
                cfg.target_system == target,
                cx.listener(move |view: &mut Self, _, _, cx| {
                    view.state.set_target_system(target);
                    cx.notify();
                }),
            ));
        }
        section = section.child(field("Target system", targets));

        let mut filesystems = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(theme::SPACE_1));
        for filesystem in self.state.allowed_filesystems() {
            filesystems = filesystems.child(components::segmented(
                SharedString::new(format!("fs-{filesystem:?}")),
                filesystem.display_name(disk_size),
                cfg.file_system == filesystem,
                cx.listener(move |view: &mut Self, _, _, cx| {
                    view.state.set_file_system(filesystem);
                    cx.notify();
                }),
            ));
        }
        section = section.child(field("File system", filesystems));

        if self.state.is_ventoy() {
            section = section.child(flag_row(
                "ventoy-secure-boot",
                "Enable Secure Boot support (Ventoy2Disk -s)",
                Some("Recommended for modern UEFI systems with Secure Boot enabled."),
                cfg.ventoy_secure_boot,
                !self.state.is_running,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.ventoy_secure_boot;
                    view.state.set_ventoy_secure_boot(next);
                    cx.notify();
                }),
            ));
            section = section.child(flag_row(
                "ventoy-theme",
                "Rufix boot menu theme",
                Some("Gives Ventoy's boot menu the Rufix look (grey canvas, black selection bar). Off keeps Ventoy's own theme."),
                cfg.ventoy_theme,
                !self.state.is_running,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.ventoy_theme;
                    view.state.set_ventoy_theme(next);
                    cx.notify();
                }),
            ));
            return section;
        }

        let (clusters, _) = self.state.allowed_cluster_sizes();
        let mut cluster_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(theme::SPACE_1));
        for cluster in clusters {
            let key = match cluster {
                ClusterSize::Default => "default".to_string(),
                ClusterSize::Bytes(bytes) => bytes.to_string(),
            };
            cluster_row = cluster_row.child(components::segmented(
                SharedString::new(format!("cluster-{key}")),
                cluster.display_name(),
                cfg.cluster_size == cluster,
                cx.listener(move |view: &mut Self, _, _, cx| {
                    view.state.set_cluster_size(cluster);
                    cx.notify();
                }),
            ));
        }
        section = section.child(field("Cluster size", cluster_row));

        section = section
            .child(components::check_row(
                "format-quick",
                "Quick format",
                cfg.advanced_format.quick_format,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.advanced_format.quick_format;
                    view.state.set_quick_format(next);
                    cx.notify();
                }),
            ))
            .child(components::check_row(
                "format-extended-label",
                "Create extended label and icon files",
                cfg.advanced_format.create_extended_label_and_icon,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view
                        .state
                        .config
                        .advanced_format
                        .create_extended_label_and_icon;
                    view.state.set_extended_label_and_icon(next);
                    cx.notify();
                }),
            ))
            .child(components::check_row(
                "format-bad-blocks",
                "Check device for bad blocks",
                cfg.advanced_format.check_bad_blocks,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.advanced_format.check_bad_blocks;
                    view.state.set_check_bad_blocks(next);
                    cx.notify();
                }),
            ));

        if cfg.advanced_format.check_bad_blocks {
            let mut passes = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_1));
            for pass in [
                BadBlocksPasses::OnePass,
                BadBlocksPasses::TwoPasses,
                BadBlocksPasses::FourPassesSlc,
                BadBlocksPasses::FourPassesMlc,
                BadBlocksPasses::FourPassesTlc,
            ] {
                passes = passes.child(components::segmented(
                    SharedString::new(format!("passes-{pass:?}")),
                    pass.display_name(),
                    cfg.advanced_format.bad_blocks_passes == pass,
                    cx.listener(move |view: &mut Self, _, _, cx| {
                        view.state.set_bad_blocks_passes(pass);
                        cx.notify();
                    }),
                ));
            }
            section = section.child(field("Bad blocks passes", passes));
        }

        let raw_image = self
            .state
            .iso_report
            .as_ref()
            .map(|report| report.is_dd_only)
            .unwrap_or(false);
        if raw_image {
            section = section.child(field(
                "Write mode",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .child(components::status_text("DD IMAGE MODE", false))
                    .child(components::muted_line(
                        "Raw disk images are streamed byte-for-byte.",
                    )),
            ));
        } else {
            let mut write_modes = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_1));
            for (id, label, mode) in [
                ("write-iso", "ISO Image", WriteMode::IsoImage),
                ("write-dd", "DD Image", WriteMode::DdImage),
            ] {
                write_modes = write_modes.child(components::segmented(
                    id,
                    label,
                    cfg.write_mode == mode,
                    cx.listener(move |view: &mut Self, _, _, cx| {
                        view.state.set_write_mode(mode);
                        cx.notify();
                    }),
                ));
            }
            section = section.child(field(
                "Write mode",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .child(write_modes)
                    .child(components::muted_line(cfg.write_mode.display_name())),
            ));
        }

        if self.needs_uefi_ntfs() {
            let uefi_label = self
                .state
                .config
                .uefi_ntfs_img
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "None selected".to_string());
            section = section.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .p(px(theme::SPACE_3))
                    .border_1()
                    .border_color(theme::danger())
                    .child(components::error_line(
                        "UEFI:NTFS is required: the image contains a file larger than 4 GiB and FAT32 cannot store it.",
                    ))
                    .child(path_override_row(
                        "uefi-required",
                        "UEFI:NTFS image (.img)",
                        uefi_label,
                        self.state.config.uefi_ntfs_img.is_some(),
                        cx.listener(Self::choose_uefi_ntfs_img),
                        cx.listener(Self::clear_uefi_ntfs_img),
                    )),
            );
        }

        section
    }

    fn needs_uefi_ntfs(&self) -> bool {
        let cfg = &self.state.config;
        cfg.boot_selection == BootSelection::DiskOrIsoImage
            && cfg.write_mode == WriteMode::IsoImage
            && cfg.file_system == FileSystem::Fat32
            && self
                .state
                .iso_report
                .as_ref()
                .is_some_and(|report| report.has_4gb_file && !report.is_dd_only)
    }

    // -----------------------------------------------------------------
    // Render — WINDOWS SETUP
    // -----------------------------------------------------------------

    fn render_windows_setup(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let mut section = section_base("WINDOWS SETUP");
        let active = self.state.wue_active_count();

        section = section.child(components::check_row(
            "wue-expand",
            "Customize Windows setup (autounattend.xml)",
            self.wue_expanded,
            cx.listener(|view: &mut Self, _, _, cx| {
                view.wue_expanded = !view.wue_expanded;
                cx.notify();
            }),
        ));

        if self.state.ventoy_has_windows_iso() {
            section = section.child(components::muted_line(format!(
                "Ventoy: applies to {}. At boot, Ventoy offers these options or \"Boot without auto installation template\".",
                self.state.ventoy_windows_names().join(", ")
            )));
        }

        if self.state.wue_modal_open {
            return section.child(components::muted_line(
                "Windows User Experience options are open in the editor dialog.",
            ));
        }

        if !self.wue_expanded {
            let note = if active == 0 {
                "Standard ISO flash — no autounattend.xml.".to_string()
            } else {
                format!("{active} Windows option(s) active — expand to review.")
            };
            return section.child(components::muted_line(note));
        }

        section = section.child(self.render_wue_controls("wue-inline", window, cx));

        let mut actions = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(theme::SPACE_2));
        if self.state.config.wue.any_active() && self.state.wue_valid() {
            actions = actions.child(components::button(
                "wue-inline-export",
                "Export XML…",
                ButtonKind::Secondary,
                true,
                cx.listener(Self::export_xml),
            ));
        }
        actions = actions.child(components::button(
            "wue-open-editor",
            "Open full editor…",
            ButtonKind::Ghost,
            true,
            cx.listener(|view: &mut Self, _, window, cx| {
                view.state.open_wue_modal();
                window.focus(&view.modal_focus);
                cx.notify();
            }),
        ));
        section.child(actions)
    }

    fn render_wue_controls(&self, prefix: &str, window: &Window, cx: &mut Context<Self>) -> Div {
        let wue = &self.state.config.wue;
        let ventoy = self.state.is_ventoy();
        let expert = self.state.config.advanced_drive.expert_mode;
        let mut body = div().w_full().flex().flex_col().gap(px(theme::SPACE_2));

        let custom_label = wue
            .custom_unattend
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "None (use the options below)".to_string());
        body = body.child(path_override_row(
            &format!("{prefix}-custom-xml"),
            "Use my own answer file",
            custom_label,
            wue.custom_unattend.is_some(),
            cx.listener(Self::choose_custom_unattend),
            cx.listener(Self::clear_custom_unattend),
        ));
        if wue.custom_unattend.is_some() {
            body = body.child(components::muted_line(
                "Your file replaces the options below; turn them off. With a windowsPE pass it goes in as autounattend.xml, otherwise in $OEM$\\Panther.",
            ));
        }

        body = body.child(flag_row(
            SharedString::new(format!("{prefix}-tpm")),
            "Remove requirement for 4GB+ RAM, Secure Boot and TPM 2.0",
            Some("LabConfig registry bypasses in windowsPE"),
            wue.bypass_tpm_secureboot_ram,
            true,
            cx.listener(|view: &mut Self, _, _, cx| {
                let next = !view.state.config.wue.bypass_tpm_secureboot_ram;
                view.state.set_bypass_tpm_secureboot_ram(next);
                cx.notify();
            }),
        ));

        body = body.child(flag_row(
            SharedString::new(format!("{prefix}-nro")),
            "Remove requirement for an online Microsoft account",
            wue.force_s_mode
                .then_some("Blocked while 'Restrict Windows to S-Mode' is checked"),
            wue.bypass_online_account,
            !wue.force_s_mode,
            cx.listener(|view: &mut Self, _, _, cx| {
                let next = !view.state.config.wue.bypass_online_account;
                view.state.set_bypass_online_account(next);
                cx.notify();
            }),
        ));

        body = body.child(flag_row(
            SharedString::new(format!("{prefix}-local-account")),
            "Create a local account with username:",
            None,
            wue.create_local_account,
            true,
            cx.listener(|view: &mut Self, _, _, cx| {
                let next = !view.state.config.wue.create_local_account;
                view.state.set_create_local_account(next);
                cx.notify();
            }),
        ));
        if wue.create_local_account {
            let error = self.state.username_error();
            body = body.child(
                div()
                    .pl(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .child(text_input(
                        SharedString::new(format!("{prefix}-username")),
                        &self.wue_username_focus,
                        self.wue_username_focus.is_focused(window),
                        &wue.local_username,
                        "Enter local username (not Administrator)",
                        error.is_some(),
                        cx.listener(Self::on_wue_username_key),
                    ))
                    .when_some(error, |this, message| {
                        this.child(components::error_line(message))
                    }),
            );
        }

        let computer_error = self.state.computer_name_error();
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_1))
                .child(components::muted_line("Computer name (optional):"))
                .child(text_input(
                    SharedString::new(format!("{prefix}-computer-name")),
                    &self.wue_computer_focus,
                    self.wue_computer_focus.is_focused(window),
                    wue.computer_name.as_deref().unwrap_or(""),
                    "Let Windows choose (max 15: letters, digits, hyphens)",
                    computer_error.is_some(),
                    cx.listener(Self::on_wue_computer_key),
                ))
                .when_some(computer_error, |this, message| {
                    this.child(components::error_line(message))
                }),
        );
        // Several commands can only come from a settings file; list those
        // read-only so typing can't drop any.
        if wue.setup_commands.len() > 1 {
            for cmd in &wue.setup_commands {
                body = body.child(components::muted_line(format!("Runs during setup: {cmd}")));
            }
        } else {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .child(components::muted_line("Command to run during setup (optional):"))
                    .child(text_input(
                        SharedString::new(format!("{prefix}-setup-command")),
                        &self.wue_setup_cmd_focus,
                        self.wue_setup_cmd_focus.is_focused(window),
                        wue.setup_commands.first().map_or("", String::as_str),
                        "Runs as SYSTEM",
                        false,
                        cx.listener(Self::on_wue_setup_cmd_key),
                    )),
            );
        }
        if wue.first_logon_commands.len() > 1 {
            for cmd in &wue.first_logon_commands {
                body = body.child(components::muted_line(format!("Runs at first sign-in: {cmd}")));
            }
        } else {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_1))
                    .child(components::muted_line("Command to run at first sign-in (optional):"))
                    .child(text_input(
                        SharedString::new(format!("{prefix}-logon-command")),
                        &self.wue_logon_cmd_focus,
                        self.wue_logon_cmd_focus.is_focused(window),
                        wue.first_logon_commands.first().map_or("", String::as_str),
                        "Runs as the new user",
                        false,
                        cx.listener(Self::on_wue_logon_cmd_key),
                    )),
            );
        }

        body = body.child(flag_row(
            SharedString::new(format!("{prefix}-regional")),
            "Set regional options to the same values as this user's",
            Some("Duplicates host locale, keyboard and timezone (with optional overrides)"),
            wue.duplicate_regional_options,
            true,
            cx.listener(|view: &mut Self, _, _, cx| {
                let next = !view.state.config.wue.duplicate_regional_options;
                view.state.set_duplicate_regional_options(next);
                cx.notify();
            }),
        ));
        if wue.duplicate_regional_options {
            body = body.child(
                div()
                    .pl(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .child(text_input(
                        SharedString::new(format!("{prefix}-timezone")),
                        &self.wue_timezone_focus,
                        self.wue_timezone_focus.is_focused(window),
                        wue.timezone_override.as_deref().unwrap_or(""),
                        "Optional TimeZone override (e.g. W. Europe Standard Time)",
                        false,
                        cx.listener(Self::on_wue_timezone_key),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(theme::SPACE_2))
                            .child(text_input(
                                SharedString::new(format!("{prefix}-locale")),
                                &self.wue_locale_focus,
                                self.wue_locale_focus.is_focused(window),
                                wue.locale_override.as_deref().unwrap_or(""),
                                "Locale override (e.g. en-US)",
                                false,
                                cx.listener(Self::on_wue_locale_key),
                            ))
                            .child(text_input(
                                SharedString::new(format!("{prefix}-keyboard")),
                                &self.wue_keyboard_focus,
                                self.wue_keyboard_focus.is_focused(window),
                                wue.keyboard_override.as_deref().unwrap_or(""),
                                "Keyboard override (e.g. 0409:00000409)",
                                false,
                                cx.listener(Self::on_wue_keyboard_key),
                            )),
                    ),
            );
        }

        body = body
            .child(flag_row(
                SharedString::new(format!("{prefix}-privacy")),
                "Disable data collection (Skip privacy questions)",
                Some("Sets ProtectYourPC=3 and disables OOBE privacy prompts"),
                wue.disable_data_collection,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.wue.disable_data_collection;
                    view.state.set_disable_data_collection(next);
                    cx.notify();
                }),
            ))
            .child(flag_row(
                SharedString::new(format!("{prefix}-bitlocker")),
                "Disable BitLocker automatic device encryption",
                None,
                wue.disable_bitlocker,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.wue.disable_bitlocker;
                    view.state.set_disable_bitlocker(next);
                    cx.notify();
                }),
            ));

        body = body.child(flag_row(
            SharedString::new(format!("{prefix}-silent")),
            "SILENTLY erase disk and install Windows",
            Some(if ventoy {
                "Not available in Ventoy mode (it would rename the drive's VTOYEFI partition)"
            } else {
                "Unattended GPT wipe of Disk 0 during Windows Setup"
            }),
            wue.silent_install,
            !ventoy || wue.silent_install,
            cx.listener(|view: &mut Self, _, _, cx| {
                let next = !view.state.config.wue.silent_install;
                view.state.set_silent_install(next);
                cx.notify();
            }),
        ));

        if wue.silent_install {
            let mut warning = div()
                .ml(px(10.0))
                .p(px(theme::SPACE_3))
                .bg(theme::white())
                .border_1()
                .border_color(theme::danger())
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(theme::SPACE_2))
                        .child(div().flex_1().min_w_0().child(clipped_line(
                            format!("Install Image Edition Index: {}", wue.silent_edition_index),
                            true,
                            true,
                            theme::TEXT_LABEL,
                            theme::danger(),
                        )))
                        .child(
                            div()
                                .flex()
                                .gap(px(theme::SPACE_1))
                                .child(components::button(
                                    "edition-index-dec",
                                    "-",
                                    ButtonKind::Ghost,
                                    wue.silent_edition_index > 1,
                                    cx.listener(|view: &mut Self, _, _, cx| {
                                        view.state.adjust_silent_edition_index(-1);
                                        cx.notify();
                                    }),
                                ))
                                .child(components::button(
                                    "edition-index-inc",
                                    "+",
                                    ButtonKind::Ghost,
                                    true,
                                    cx.listener(|view: &mut Self, _, _, cx| {
                                        view.state.adjust_silent_edition_index(1);
                                        cx.notify();
                                    }),
                                )),
                        ),
                );
            for (index, label) in SILENT_ACK_LABELS.iter().enumerate() {
                let checked = self.state.silent_ack[index];
                warning = warning.child(flag_row(
                    SharedString::new(format!("{prefix}-ack-{index}")),
                    *label,
                    None,
                    checked,
                    true,
                    cx.listener(move |view: &mut Self, _, _, cx| {
                        view.state.toggle_silent_ack(index);
                        cx.notify();
                    }),
                ));
            }
            body = body.child(warning);
        }

        body = body
            .child(flag_row(
                SharedString::new(format!("{prefix}-qol")),
                "Apply Windows Quality of Life enhancements",
                Some("Disables Copilot button, OneDrive auto-setup, Fast Startup, etc."),
                wue.qol_enhancements,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.wue.qol_enhancements;
                    view.state.set_qol_enhancements(next);
                    cx.notify();
                }),
            ))
            .child(flag_row(
                SharedString::new(format!("{prefix}-ms2023")),
                "Use 'Windows CA 2023' signed bootloaders (needs compatible PC)",
                ventoy.then_some(
                    "Not available in Ventoy mode (Ventoy boots the ISO unmodified)",
                ),
                wue.use_ms2023_bootloaders,
                !ventoy || wue.use_ms2023_bootloaders,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.wue.use_ms2023_bootloaders;
                    view.state.set_use_ms2023_bootloaders(next);
                    cx.notify();
                }),
            ))
            .child(flag_row(
                SharedString::new(format!("{prefix}-skusipolicy")),
                "Apply SkuSiPolicy.p7b policy on installation (KB5042562)",
                None,
                wue.apply_skusipolicy,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.wue.apply_skusipolicy;
                    view.state.set_apply_skusipolicy(next);
                    cx.notify();
                }),
            ))
            .child(flag_row(
                SharedString::new(format!("{prefix}-offline-internal")),
                "Prevent Windows To Go from accessing internal disks",
                None,
                wue.offline_internal_drives,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.wue.offline_internal_drives;
                    view.state.set_offline_internal_drives(next);
                    cx.notify();
                }),
            ))
            .child(flag_row(
                SharedString::new(format!("{prefix}-s-mode")),
                "Restrict Windows to S-Mode",
                Some(if expert {
                    "Expert option: disables Online Account Bypass (#2)"
                } else {
                    "Enable 'Expert mode' under Advanced drive properties to unlock"
                }),
                wue.force_s_mode,
                expert,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.wue.force_s_mode;
                    view.state.set_force_s_mode(next);
                    cx.notify();
                }),
            ));

        let mut architectures = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(theme::SPACE_1));
        for arch in [Architecture::Amd64, Architecture::Arm64, Architecture::X86] {
            architectures = architectures.child(components::segmented(
                SharedString::new(format!("{prefix}-arch-{arch:?}")),
                arch.xml_name(),
                self.state.xml_arch == arch,
                cx.listener(move |view: &mut Self, _, _, cx| {
                    view.state.xml_arch = arch;
                    cx.notify();
                }),
            ));
        }

        body = body
            .child(div().w_full().h(px(1.0)).bg(theme::rule()))
            .child(field("XML target architecture", architectures))
            .child(components::check_row(
                SharedString::new(format!("{prefix}-xml-toggle")),
                "Inspect generated XML",
                self.state.show_xml_preview,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.show_xml_preview = !view.state.show_xml_preview;
                    cx.notify();
                }),
            ));

        if self.state.show_xml_preview {
            body = body.child(
                div()
                    .id(SharedString::new(format!("{prefix}-xml-code")))
                    .w_full()
                    .max_h(px(200.0))
                    .overflow_y_scroll()
                    .p(px(theme::SPACE_3))
                    .bg(theme::white())
                    .border_1()
                    .border_color(theme::rule())
                    .font_family(theme::FONT_MONO)
                    .text_size(px(10.0))
                    .line_height(px(12.0))
                    .text_color(theme::muted())
                    .child(self.state.preview_unattend_xml()),
            );
        }

        body
    }

    // -----------------------------------------------------------------
    // Render — DETAILS
    // -----------------------------------------------------------------

    fn render_details(&self, cx: &mut Context<Self>) -> Div {
        let mut section = section_base("DETAILS");

        section = section.child(field_label("Summary"));
        for bullet in self.state.review_bullets() {
            if let Some(rest) = bullet.strip_prefix("Target: ") {
                section = section.child(components::kv_row("TARGET", rest.to_string(), false));
            } else if let Some(rest) = bullet.strip_prefix("Layout: ") {
                section = section.child(components::kv_row("LAYOUT", rest.to_string(), false));
            } else if let Some(rest) = bullet.strip_prefix("Source (") {
                if let Some((mode, rest)) = rest.rsplit_once("): ") {
                    section = section.child(components::kv_row("SOURCE", rest.to_string(), false));
                    section = section.child(components::kv_row("MODE", mode.to_string(), false));
                } else {
                    section = section.child(components::kv_row("SOURCE", rest.to_string(), false));
                }
            } else if let Some(rest) = bullet.strip_prefix("WUE: ") {
                section = section.child(components::kv_row("WUE", rest.to_string(), false));
            } else if let Some(rest) = bullet.strip_prefix("Boot selection: ") {
                section = section.child(components::kv_row("BOOT", rest.to_string(), false));
            } else if let Some(rest) = bullet.strip_prefix("Bad blocks check: ") {
                section = section.child(components::kv_row("CHECK", rest.to_string(), false));
            } else {
                section = section.child(body_line(bullet));
            }
        }

        let steps = self.state.plan_steps();
        section = section.child(components::check_row(
            "plan-toggle",
            format!(
                "Flash plan ({} step{})",
                steps.len(),
                if steps.len() == 1 { "" } else { "s" }
            ),
            self.show_plan,
            cx.listener(|view: &mut Self, _, _, cx| {
                view.show_plan = !view.show_plan;
                cx.notify();
            }),
        ));

        if self.show_plan {
            if steps.is_empty() {
                let hint = self.state.start_block_reason().unwrap_or_else(|| {
                    "Select a target drive and image to preview the plan.".to_string()
                });
                section = section.child(components::muted_line(hint));
            } else {
                let mut plan = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .py(px(theme::SPACE_2));
                for (index, step) in steps.iter().enumerate() {
                    plan = plan.child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(theme::SPACE_2))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(24.0))
                                    .font_family(theme::FONT_MONO)
                                    .text_size(px(theme::TEXT_LABEL))
                                    .line_height(px(14.0))
                                    .text_color(theme::muted())
                                    .child(format!("{}.", index + 1)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(theme::SPACE_1))
                                    .child(clipped_line(
                                        step.title.clone(),
                                        false,
                                        true,
                                        theme::TEXT_BODY,
                                        theme::text(),
                                    ))
                                    .child(clipped_line(
                                        step.detail.clone(),
                                        true,
                                        false,
                                        theme::TEXT_LABEL,
                                        theme::muted(),
                                    )),
                            ),
                    );
                }
                section = section.child(plan);
            }
        }

        section = section.child(components::check_row(
            "log-toggle",
            format!(
                "Activity log ({} line{})",
                self.state.logs.len(),
                if self.state.logs.len() == 1 { "" } else { "s" }
            ),
            self.state.log_open,
            cx.listener(|view: &mut Self, _, _, cx| {
                view.state.log_open = !view.state.log_open;
                cx.notify();
            }),
        ));

        if self.state.log_open {
            let mut log = div()
                .id("log-scroll")
                .w_full()
                .min_w_0()
                .max_h(px(160.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_1))
                .py(px(theme::SPACE_2));
            for line in self.state.logs.iter().rev() {
                log = log.child(clipped_line(
                    line.clone(),
                    true,
                    false,
                    10.0,
                    theme::muted(),
                ));
            }
            let copy = components::button(
                "copy-log",
                "Copy log",
                ButtonKind::Ghost,
                !self.state.logs.is_empty(),
                cx.listener(|view: &mut Self, _, _, cx| {
                    let home = std::env::var("HOME").ok();
                    let text = view.state.log_text(home.as_deref());
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    view.state.status_message = "Log copied.".to_string();
                    cx.notify();
                }),
            );
            let clear = components::button(
                "clear-log",
                "Clear Log",
                ButtonKind::Ghost,
                !self.state.logs.is_empty(),
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.clear_logs();
                    cx.notify();
                }),
            );
            section = section.child(log).child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(theme::SPACE_2))
                    .child(copy)
                    .child(clear),
            );
        }

        // Always visible, so it can be found without opening the log.
        section = section.child(div().flex().justify_end().child(components::button(
            "report-bug",
            "Report a bug",
            ButtonKind::Ghost,
            true,
            |_, _, cx| {
                let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
                let system = system_summary(
                    &os_release,
                    std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
                    std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
                );
                cx.open_url(&bug_report_url(env!("CARGO_PKG_VERSION"), &system));
            },
        )));

        section
    }

    // -----------------------------------------------------------------
    // Render — footer
    // -----------------------------------------------------------------

    fn render_footer(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let can_start = self.state.can_start() && !self.demo_mode;
        let status = div()
            .min_w_0()
            .when(narrow, |this| this.w_full())
            .when(!narrow, |this| this.flex_1())
            .child(clipped_line(
                self.state.status_message.clone(),
                false,
                false,
                theme::TEXT_LABEL,
                theme::muted(),
            ));

        let load = components::button(
            "load-settings",
            "Load settings",
            ButtonKind::Ghost,
            !self.state.is_running,
            cx.listener(Self::load_settings),
        );
        let save = components::button(
            "save-settings",
            "Save settings",
            ButtonKind::Ghost,
            true,
            cx.listener(Self::save_settings),
        );
        let center_control: Div = if self.state.is_running {
            let fraction = self.state.flash_progress.unwrap_or(0.0).clamp(0.0, 1.0);
            let pct_display = format!("{:3.0}%", fraction * 100.0);
            let bar = div()
                .relative()
                .h(px(theme::CONTROL_H))
                .when(narrow, |this| this.flex_1())
                .when(!narrow, |this| this.w(px(260.0)))
                .bg(theme::white())
                .border_1()
                .border_color(theme::dark())
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(relative(fraction))
                        .bg(theme::dark()),
                );
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .when(narrow, |this| this.w_full())
                .child(bar)
                .child(
                    div()
                        .flex_none()
                        .min_w(px(38.0))
                        .font_family(theme::FONT_MONO)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(theme::TEXT_BODY))
                        .text_color(theme::text())
                        .child(pct_display),
                )
        } else {
            let flash = components::button(
                "flash",
                "Flash",
                ButtonKind::Primary,
                can_start,
                cx.listener(Self::request_start),
            );
            div()
                .flex()
                .items_center()
                .justify_center()
                .when(narrow, |this| this.w_full())
                .child(if narrow {
                    flash.w_full()
                } else {
                    flash.w(px(260.0))
                })
        };
        let preview = components::button(
            "preview",
            "Preview",
            ButtonKind::Secondary,
            true,
            cx.listener(Self::dry_run),
        );
        let right = div()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .when(narrow, |this| this.flex_col().w_full())
            .when(!narrow, |this| this.flex_1().justify_end())
            .child(if narrow { load.w_full() } else { load })
            .child(if narrow { save.w_full() } else { save })
            .child(if narrow { preview.w_full() } else { preview });

        let mut footer = div()
            .flex_none()
            .min_h(px(theme::FOOTER_H))
            .bg(theme::panel())
            .border_t_1()
            .border_color(theme::line())
            .px(px(theme::GUTTER))
            .py(px(theme::SPACE_2))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(theme::SPACE_3));
        if narrow {
            footer = footer.flex_col();
        }
        footer.child(status).child(center_control).child(right)
    }

    // -----------------------------------------------------------------
    // Modals
    // -----------------------------------------------------------------

    fn render_wue_modal(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .id("wue-modal-scroll")
            .w_full()
            .max_h(px(480.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .pr(px(theme::SPACE_1))
            .child(self.render_wue_controls("wue-modal", window, cx));

        let ok_label = if self.state.wue_origin == WueOpenOrigin::StartWorkflow {
            "OK & Continue"
        } else {
            "OK"
        };
        let footer = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(theme::SPACE_2))
            .child(components::button(
                "wue-export",
                "Export XML…",
                ButtonKind::Ghost,
                self.state.config.wue.any_active() && self.state.wue_valid(),
                cx.listener(Self::export_xml),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .child(components::button(
                        "wue-cancel",
                        "Cancel",
                        ButtonKind::Secondary,
                        true,
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.cancel_wue_modal();
                            cx.notify();
                        }),
                    ))
                    .child(components::button(
                        "wue-ok",
                        ok_label,
                        ButtonKind::Primary,
                        self.state.wue_valid(),
                        cx.listener(|view: &mut Self, _, window, cx| {
                            view.state.confirm_wue_modal();
                            window.focus(&view.modal_focus);
                            cx.notify();
                        }),
                    )),
            );

        modal_shell(
            660.0,
            false,
            "Windows User Experience",
            "Customize unattended Windows installation options",
            body,
            footer,
            &self.modal_focus,
            cx.listener(Self::dismiss_modals),
            cx.listener(Self::dismiss_modals_on_key),
        )
    }

    fn render_checksums_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().w_full().flex().flex_col().gap(px(theme::SPACE_2));
        if self.state.checksums_loading {
            body = body.child(components::muted_line(
                "Computing MD5, SHA-1, SHA-256 and SHA-512 in a single streaming pass…",
            ));
        } else if let Some(error) = &self.state.checksums_error {
            body = body.child(components::error_line(error.clone()));
        } else if let Some(sums) = &self.state.checksums {
            for (label, value) in [
                (
                    "Size",
                    format!(
                        "{} bytes ({})",
                        sums.size_bytes,
                        format_bytes(sums.size_bytes)
                    ),
                ),
                ("MD5", sums.md5.clone()),
                ("SHA-1", sums.sha1.clone()),
                ("SHA-256", sums.sha256.clone()),
                ("SHA-512", sums.sha512.clone()),
                ("Official ISO", rufix::isodb::describe(&sums.sha256)),
            ] {
                body = body.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(theme::SPACE_1))
                        .p(px(theme::SPACE_2))
                        .bg(theme::white())
                        .border_1()
                        .border_color(theme::rule())
                        .child(components::status_text(label, false))
                        .child(
                            div()
                                .w_full()
                                .font_family(theme::FONT_MONO)
                                .text_size(px(10.0))
                                .line_height(px(12.0))
                                .text_color(theme::text())
                                .child(value),
                        ),
                );
            }
        }

        let footer = div().flex().justify_end().child(components::button(
            "checksums-close",
            "Close",
            ButtonKind::Primary,
            true,
            cx.listener(|view: &mut Self, _, _, cx| {
                view.state.checksums_modal_open = false;
                cx.notify();
            }),
        ));

        modal_shell(
            600.0,
            false,
            "Image Checksums",
            "Single-pass MD5 / SHA-1 / SHA-256 / SHA-512 verification",
            body,
            footer,
            &self.modal_focus,
            cx.listener(Self::dismiss_modals),
            cx.listener(Self::dismiss_modals_on_key),
        )
    }

    fn render_download_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = &self.state.download;
        let locked = ui.running;

        // Left: every OS, Windows first. Nothing is fetched until one is picked.
        let mut list = div().w_full().flex().flex_col();
        for (index, choice) in DownloadUi::all_choices().into_iter().enumerate() {
            match (index, choice) {
                (0, _) => list = list.child(components::list_group("Windows")),
                (_, OsChoice::Linux(_)) if index == 2 => list = list.child(components::list_group("Linux")),
                _ => {}
            }
            let note = match choice {
                OsChoice::Windows(_) => "Official ISO from Microsoft".to_string(),
                OsChoice::Linux(id) => {
                    let d = rufix::distros::find(id);
                    let blurb = d.map_or("", |d| d.blurb).to_string();
                    match d {
                        Some(d) if d.editions.len() > 1 && ui.is_picked(choice) => {
                            let ed = ui.edition_for(id);
                            let ed = d.editions.iter().find(|e| e.id == ed).map_or(ed, |e| e.name);
                            format!("{blurb} · {ed}")
                        }
                        _ => blurb,
                    }
                }
            };
            list = list.child(components::os_row(
                SharedString::new(format!("dl-os-{index}")),
                choice.name(),
                note,
                ui.focused == Some(choice),
                ui.multi.then(|| ui.is_picked(choice)),
                cx.listener(move |view: &mut Self, _, _, cx| view.focus_download_os(choice, cx)),
            ));
        }
        let list = components::list_frame(div().id("dl-os-list").h(px(330.0)).overflow_y_scroll().child(list))
            .w(px(260.0))
            .flex_none();

        // Right: the picked OS's options.
        let mut options = div().flex_1().min_w_0().flex().flex_col().gap(px(theme::SPACE_3));
        match ui.focused {
            None => {
                options = options.child(components::empty_box(if ui.multi {
                    "Tick one or more operating systems on the left. Each one is downloaded in turn and added to the Ventoy drive's images."
                } else {
                    "Pick an operating system on the left to see its options. Nothing is looked up until you do."
                }));
            }
            Some(OsChoice::Windows(release)) => {
                let mut arches = div().flex().flex_wrap().gap(px(theme::SPACE_1));
                for (id, label, arch) in [("dl-arch-x64", "x64", DlArch::X64), ("dl-arch-arm64", "Arm64", DlArch::Arm64)] {
                    if release == Release::Win10 && arch == DlArch::Arm64 {
                        continue;
                    }
                    arches = arches.child(components::segmented(
                        id,
                        label,
                        ui.arch == arch,
                        cx.listener(move |view: &mut Self, _, _, cx| {
                            if !view.state.download.running {
                                view.set_download_arch(arch, cx);
                            }
                        }),
                    ));
                }
                options = options.child(field("Architecture", arches));
                if ui.languages_loading {
                    options = options.child(components::muted_line("Asking Microsoft for the language list…"));
                } else if !ui.languages.is_empty() {
                    let mut langs = div().flex().flex_wrap().gap(px(theme::SPACE_1));
                    for sku in &ui.languages {
                        let language = sku.language.clone();
                        langs = langs.child(components::segmented(
                            SharedString::new(format!("dl-lang-{}", sku.id)),
                            sku.localized_language.clone(),
                            ui.language.as_deref() == Some(sku.language.as_str()),
                            cx.listener(move |view: &mut Self, _, _, cx| {
                                if !view.state.download.running {
                                    view.state.download.language = Some(language.clone());
                                    cx.notify();
                                }
                            }),
                        ));
                    }
                    options = options.child(field(
                        "Language",
                        div().id("dl-langs").max_h(px(200.0)).overflow_y_scroll().child(langs),
                    ));
                }
                options = options.child(components::muted_line(
                    "Checked against the official SHA-256 table bundled with Rufix. Microsoft sometimes refuses automated requests; then download from its page in a browser and select the file.",
                ));
            }
            Some(OsChoice::Linux(id)) => {
                if let Some(d) = rufix::distros::find(id) {
                    if d.editions.len() > 1 {
                        let mut eds = div().flex().flex_wrap().gap(px(theme::SPACE_1));
                        let current = ui.edition_for(id);
                        for (i, e) in d.editions.iter().enumerate() {
                            let edition = e.id;
                            let distro = d.id;
                            eds = eds.child(components::segmented(
                                SharedString::new(format!("dl-ed-{id}-{i}")),
                                e.name,
                                current == e.id,
                                cx.listener(move |view: &mut Self, _, _, cx| {
                                    if !view.state.download.running {
                                        view.state.download.set_edition(distro, edition);
                                        cx.notify();
                                    }
                                }),
                            ));
                        }
                        options = options.child(field("Edition", eds));
                    }
                    let check = if d.id == "pikaos" {
                        "PikaOS only publishes MD5 checksums, so the file is checked with MD5."
                    } else {
                        "The file is checked against the SHA-256 the project publishes."
                    };
                    options = options
                        .child(components::kv_row("Release", d.blurb, false))
                        .child(components::kv_row("Project", d.homepage, true))
                        .child(components::muted_line(format!(
                            "Rufix looks up the newest {} ISO when the download starts. {check}",
                            d.name
                        )));
                }
            }
        }

        let mut body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_3))
            .child(div().w_full().flex().gap(px(theme::SPACE_3)).child(list).child(options));

        if ui.multi {
            let picked: Vec<String> = ui.jobs().iter().map(|j| j.label()).collect();
            body = body.child(components::kv_row(
                &format!("Selected ({})", ui.picked.len()),
                if ui.picked.is_empty() { "nothing yet".to_string() } else { picked.join(", ") },
                false,
            ));
        }
        body = body.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(div().flex_1().min_w_0().child(components::kv_row(
                    "Save to",
                    ui.out_dir.display().to_string(),
                    true,
                )))
                .child(components::button(
                    "dl-dir",
                    "Change…",
                    ButtonKind::Secondary,
                    !locked,
                    cx.listener(Self::choose_download_dir),
                )),
        );

        if ui.running || ui.fraction > 0.0 {
            body = body.child(
                div()
                    .w_full()
                    .h(px(10.0))
                    .bg(theme::white())
                    .border_1()
                    .border_color(theme::rule())
                    .child(div().h_full().w(gpui::relative(ui.fraction.clamp(0.0, 1.0))).bg(theme::selected_bg())),
            );
            body = body.child(components::muted_line(ui.detail.clone()));
        }
        if let Some(error) = &ui.error {
            for line in error.lines() {
                body = body.child(components::error_line(line.to_string()));
            }
        }

        let mut footer = div().flex().justify_end().gap(px(theme::SPACE_2));
        let windows_focused = matches!(ui.focused, Some(OsChoice::Windows(_)));
        if locked {
            footer = footer.child(components::button(
                "dl-cancel",
                "Cancel download",
                ButtonKind::Secondary,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.download.request_cancel();
                    cx.notify();
                }),
            ));
        } else if windows_focused && ui.error.is_some() && ui.languages.is_empty() {
            footer = footer.child(components::button(
                "dl-retry",
                "Retry",
                ButtonKind::Secondary,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.fetch_download_languages(cx);
                    cx.notify();
                }),
            ));
        }
        let count = ui.selection().len();
        let start_label = if ui.multi && count > 1 { format!("Download {count}") } else { "Download".to_string() };
        footer = footer
            .child(components::button(
                "dl-close",
                if locked { "Hide" } else { "Close" },
                ButtonKind::Ghost,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.download.modal_open = false;
                    cx.notify();
                }),
            ))
            .child(components::button(
                "dl-start",
                start_label,
                ButtonKind::Primary,
                ui.can_start(),
                cx.listener(Self::start_download),
            ));

        let (title, subtitle) = if ui.multi {
            ("Download ISOs for Ventoy", "Pick several; each is verified and added to the Ventoy images")
        } else {
            ("Download ISO", "Windows from Microsoft or Linux from each project, verified after download")
        };
        modal_shell(
            820.0,
            false,
            title,
            subtitle,
            body,
            footer,
            &self.modal_focus,
            cx.listener(Self::dismiss_modals),
            cx.listener(Self::dismiss_modals_on_key),
        )
    }

    fn render_isohybrid_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.state.config.write_mode;
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .child(components::muted_line(
                "The image you selected is an ISOHybrid image. ISO mode copies files into a formatted filesystem (allowing Windows setup customization), while DD mode clones the image sector-for-sector.",
            ))
            .child(flag_row(
                "isohybrid-iso",
                "ISO Image mode (recommended)",
                Some("Recommended for Windows customization and browsing files"),
                mode == WriteMode::IsoImage,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.set_write_mode(WriteMode::IsoImage);
                    cx.notify();
                }),
            ))
            .child(flag_row(
                "isohybrid-dd",
                "DD Image mode",
                Some("Raw image write; all target contents will be overwritten"),
                mode == WriteMode::DdImage,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.set_write_mode(WriteMode::DdImage);
                    cx.notify();
                }),
            ));

        let footer = div()
            .flex()
            .justify_end()
            .gap(px(theme::SPACE_2))
            .child(components::button(
                "isohybrid-cancel",
                "Cancel",
                ButtonKind::Secondary,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.cancel_isohybrid_modal();
                    cx.notify();
                }),
            ))
            .child(components::button(
                "isohybrid-ok",
                "OK",
                ButtonKind::Primary,
                true,
                cx.listener(|view: &mut Self, _, window, cx| {
                    view.state.confirm_isohybrid_modal();
                    window.focus(&view.modal_focus);
                    cx.notify();
                }),
            ));

        modal_shell(
            520.0,
            false,
            "ISOHybrid Image Detected",
            "Select the write mode to use",
            body,
            footer,
            &self.modal_focus,
            cx.listener(Self::dismiss_modals),
            cx.listener(Self::dismiss_modals_on_key),
        )
    }

    fn render_confirm_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let device = self.state.selected_device();
        let path = device
            .map(|device| device.path.clone())
            .unwrap_or_else(|| "no drive selected".to_string());
        let capacity = device
            .map(|device| format_bytes(device.size_bytes))
            .unwrap_or_else(|| "unknown capacity".to_string());
        let model = device
            .map(|device| {
                format!("{} {}", device.vendor, device.model)
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();

        let mut body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .child(
                div()
                    .w_full()
                    .font_family(theme::FONT_SANS)
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(theme::TEXT_BODY))
                    .line_height(px(16.0))
                    .text_color(theme::danger())
                    .child(format!(
                        "ALL DATA on {path} ({capacity}) WILL BE DESTROYED."
                    )),
            )
            .child(components::muted_line(
                "This operation requires administrator authorization (pkexec) and cannot be undone.",
            ));
        if let Some(iso) = self.state.config.iso_path.as_deref() {
            body = body.child(components::kv_row("IMAGE", file_name_of(iso), false));
        }
        if !model.is_empty() {
            body = body.child(components::kv_row("DEVICE", model, false));
        }

        let footer = div()
            .flex()
            .justify_end()
            .gap(px(theme::SPACE_2))
            .child(components::button(
                "confirm-cancel",
                "Cancel",
                ButtonKind::Secondary,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.cancel_confirm();
                    cx.notify();
                }),
            ))
            .child(components::button(
                "confirm-erase",
                "Confirm erase & flash",
                ButtonKind::Danger,
                true,
                cx.listener(Self::confirm_write),
            ));

        modal_shell(
            480.0,
            true,
            "Confirm Erase & Flash",
            "Final check before writing to USB hardware",
            body,
            footer,
            &self.modal_focus,
            cx.listener(Self::dismiss_modals),
            cx.listener(Self::dismiss_modals_on_key),
        )
    }
    fn render_scrollbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.body_scroll.bounds();
        let viewport_h: f32 = bounds.size.height.into();
        let max_y: f32 = self.body_scroll.max_offset().height.into();
        let offset_y: f32 = self.body_scroll.offset().y.into();
        let scrolled = (-offset_y).clamp(0.0, max_y.max(0.0));
        let track_top: f32 = bounds.top().into();

        let scrollable = max_y > 0.5 && viewport_h > 0.0;
        let thumb_h = if scrollable {
            let content_h = viewport_h + max_y;
            ((viewport_h / content_h) * viewport_h).clamp(28.0, viewport_h)
        } else {
            0.0
        };
        let thumb_travel = (viewport_h - thumb_h).max(0.0);
        let thumb_top = if scrollable && thumb_travel > 0.0 {
            (scrolled / max_y) * thumb_travel
        } else {
            0.0
        };

        let mut track = div()
            .id("body-scrollbar-track")
            .relative()
            .flex_none()
            .w(px(14.0))
            .h_full()
            .bg(theme::panel())
            .border_l_1()
            .border_color(theme::rule())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view: &mut Self, event: &MouseDownEvent, _, cx| {
                    if !scrollable || thumb_travel <= 0.0 {
                        return;
                    }
                    let click_y: f32 = event.position.y.into();
                    let local_y = click_y - track_top;
                    let ratio = ((local_y - thumb_h * 0.5) / thumb_travel).clamp(0.0, 1.0);
                    view.body_scroll
                        .set_offset(point(px(0.0), px(-ratio * max_y)));
                    cx.notify();
                }),
            );

        if scrollable {
            let thumb_bg = if self.scrollbar_drag.is_some() {
                theme::pressed()
            } else {
                theme::canvas()
            };
            let thumb = div()
                .id("body-scrollbar-thumb")
                .absolute()
                .left(px(1.0))
                .right(px(1.0))
                .top(px(thumb_top))
                .h(px(thumb_h))
                .bg(thumb_bg)
                .border_1()
                .border_color(theme::line())
                .hover(|style| style.bg(theme::hover()))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view: &mut Self, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let start_y: f32 = event.position.y.into();
                        let cur_offset_y: f32 = view.body_scroll.offset().y.into();
                        view.scrollbar_drag = Some((start_y, (-cur_offset_y).max(0.0)));
                        cx.notify();
                    }),
                );
            track = track.child(thumb);
        }

        track
    }
}

impl Render for RufixApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = window.viewport_size().width < px(560.0);
        let window_controls = window.window_controls();
        let chrome = resolve_window_chrome(window.window_decorations(), window_controls);

        let mut body = div()
            .w_full()
            .max_w(px(theme::CONTENT_MAX_W))
            .px(px(theme::GUTTER))
            .py(px(theme::SPACE_5))
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_5))
            .child(components::group_box(self.render_image(cx)))
            .child(components::group_box(self.render_target(cx)))
            .child(components::group_box(self.render_options(window, cx)));
        if self.state.wue_applies() && self.state.show_wue_button() {
            body = body.child(components::group_box(self.render_windows_setup(window, cx)));
        }
        body = body.child(components::group_box(self.render_details(cx)));

        let scroll_area = div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_row()
            .child(
                div()
                    .id("body-scroll")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.body_scroll)
                    .child(div().w_full().flex().justify_center().child(body)),
            )
            .child(self.render_scrollbar(cx));

        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::canvas())
            .text_color(theme::text())
            .font_family(theme::FONT_SANS)
            .on_mouse_move(cx.listener(|view: &mut Self, event: &MouseMoveEvent, _, cx| {
                let Some((start_y, start_scrolled)) = view.scrollbar_drag else {
                    return;
                };
                let bounds = view.body_scroll.bounds();
                let viewport_h: f32 = bounds.size.height.into();
                let max_y: f32 = view.body_scroll.max_offset().height.into();
                if max_y <= 0.5 || viewport_h <= 0.0 {
                    return;
                }
                let content_h = viewport_h + max_y;
                let thumb_h = ((viewport_h / content_h) * viewport_h).clamp(28.0, viewport_h);
                let thumb_travel = (viewport_h - thumb_h).max(1.0);
                let cur_y: f32 = event.position.y.into();
                let delta_scroll = ((cur_y - start_y) / thumb_travel) * max_y;
                let next = (start_scrolled + delta_scroll).clamp(0.0, max_y);
                view.body_scroll.set_offset(point(px(0.0), px(-next)));
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view: &mut Self, _: &MouseUpEvent, _, cx| {
                    if view.scrollbar_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(self.render_topbar(narrow, chrome, window_controls, cx))
            .child(scroll_area)
            .child(self.render_footer(narrow, cx));

        if let Some(tiling) = chrome.client_tiling {
            if !window.is_maximized() && !window.is_fullscreen() {
                root = root
                    .border_color(theme::line())
                    .when(!tiling.top, |el| el.border_t_1())
                    .when(!tiling.bottom, |el| el.border_b_1())
                    .when(!tiling.left, |el| el.border_l_1())
                    .when(!tiling.right, |el| el.border_r_1())
                    .children(render_resize_handles(tiling));
            }
        }

        if self.state.wue_modal_open {
            root = root.child(self.render_wue_modal(window, cx));
        }
        if self.state.checksums_modal_open {
            root = root.child(self.render_checksums_modal(cx));
        }
        if self.state.download.modal_open {
            root = root.child(self.render_download_modal(cx));
        }
        if self.state.isohybrid_modal_open {
            root = root.child(self.render_isohybrid_modal(cx));
        }
        if self.state.confirm_modal_open {
            root = root.child(self.render_confirm_modal(cx));
        }
        root
    }
}

impl gpui::Focusable for RufixApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.volume_focus.clone()
    }
}

// ---------------------------------------------------------------------
// Small presentational helpers
// ---------------------------------------------------------------------

fn section_base(title: &str) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_3))
        .child(components::section_header(title))
}

fn field_label(label: &str) -> Div {
    let label = tr(label.to_string());
    div()
        .font_family(theme::FONT_SANS)
        .text_size(px(theme::TEXT_LABEL))
        .line_height(px(14.0))
        .text_color(theme::muted())
        .child(label.to_uppercase())
}

fn field(label: &str, control: impl IntoElement) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .child(field_label(label))
        .child(control)
}

/// A single truncated line.
///
/// GPUI collapses `truncate()` text that sits directly in a flex column to an
/// ellipsis (its measured width becomes zero). Wrapping the text in a flex row
/// with a `flex_1` child gives it a definite width, which truncates correctly.
fn clipped_line(
    text: impl Into<SharedString>,
    mono: bool,
    bold: bool,
    size: f32,
    color: Hsla,
) -> Div {
    let text = tr(text);
    div().w_full().flex().child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .font_family(if mono {
                theme::FONT_MONO
            } else {
                theme::FONT_SANS
            })
            .when(bold, |this| this.font_weight(FontWeight::BOLD))
            .text_size(px(size))
            .line_height(px(size + 4.0))
            .text_color(color)
            .child(text),
    )
}

fn body_line(text: impl Into<SharedString>) -> Div {
    let text = tr(text);
    clipped_line(text, false, false, theme::TEXT_BODY, theme::text())
}

fn iso_meta_line(report: &IsoReport) -> Div {
    let kind = if report.is_dd_only {
        "RAW IMAGE (DD)"
    } else if report.is_windows_iso {
        "WINDOWS ISO"
    } else {
        "BOOTABLE ISO"
    };
    let boot = match (report.has_efi_boot, report.has_bios_boot) {
        (true, true) => "UEFI + BIOS",
        (true, false) => "UEFI",
        (false, true) => "BIOS",
        (false, false) => "boot unknown",
    };
    let mut detail = format!(
        "{} · {boot} · {}",
        format_bytes(report.size_bytes),
        report.detected_arch.xml_name()
    );
    if report.is_isohybrid {
        detail.push_str(" · ISOHybrid");
    }
    if report.has_4gb_file {
        detail.push_str(" · >4 GiB file");
    }

    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .flex_none()
                .font_family(theme::FONT_MONO)
                .font_weight(FontWeight::BOLD)
                .text_size(px(10.0))
                .line_height(px(12.0))
                .text_color(if report.is_windows_iso {
                    theme::text()
                } else {
                    theme::muted()
                })
                .child(kind),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(theme::FONT_MONO)
                .text_size(px(10.0))
                .line_height(px(12.0))
                .text_color(theme::muted())
                .child(detail),
        )
}

fn path_block(path: &Path) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1))
        .child(clipped_line(
            file_name_of(path),
            false,
            true,
            theme::TEXT_BODY,
            theme::text(),
        ))
        .child(clipped_line(
            path.parent()
                .map(|dir| dir.to_string_lossy().into_owned())
                .unwrap_or_default(),
            false,
            false,
            theme::TEXT_LABEL,
            theme::muted(),
        ))
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

#[allow(clippy::too_many_arguments)]
fn text_input(
    id: impl Into<ElementId>,
    focus: &FocusHandle,
    focused: bool,
    value: &str,
    placeholder: &str,
    error: bool,
    on_key: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let placeholder = tr(placeholder.to_string());
    let display = if value.is_empty() && !focused {
        placeholder.to_string()
    } else if focused {
        format!("{value}▏")
    } else {
        value.to_string()
    };
    let text_color = if value.is_empty() && !focused {
        theme::muted()
    } else {
        theme::text()
    };
    let handle = focus.clone();
    let id = id.into();

    components::input_shell(id.clone(), focused)
        .id(id)
        .track_focus(focus)
        .key_context("RufixTextInput")
        .on_key_down(on_key)
        .on_click(move |_, window, _| window.focus(&handle))
        .cursor(CursorStyle::IBeam)
        .w_full()
        .max_w(px(360.0))
        .when(error, |this| this.border_color(theme::danger()))
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .text_size(px(theme::TEXT_BODY))
                .line_height(px(16.0))
                .text_color(text_color)
                .child(display),
        )
}

fn flag_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    note: Option<&str>,
    checked: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let label = tr(label);
    let note = note.map(|n| tr(n.to_string()));
    let mut row = div().w_full().flex().flex_col();
    if enabled {
        row = row.child(components::check_row(id, label, checked, on_click));
    } else {
        row = row.opacity(0.55).child(components::check_row(
            id,
            label,
            checked,
            |_: &ClickEvent, _: &mut Window, _: &mut App| {},
        ));
    }
    if let Some(note) = note {
        row = row.child(
            div()
                .pl(px(10.0))
                .pb(px(theme::SPACE_1))
                .child(components::muted_line(note.to_string())),
        );
    }
    row
}

fn path_override_row(
    prefix: &str,
    label: &str,
    value: String,
    has_value: bool,
    on_choose: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let label = tr(label.to_string());
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .p(px(theme::SPACE_2))
        .bg(theme::white())
        .border_1()
        .border_color(theme::rule())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_1))
                .child(clipped_line(
                    label.to_string(),
                    false,
                    true,
                    theme::TEXT_BODY,
                    theme::text(),
                ))
                .child(clipped_line(value, true, false, 10.0, theme::muted())),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1))
                .child(components::button(
                    SharedString::new(format!("{prefix}-choose")),
                    "Browse…",
                    ButtonKind::Ghost,
                    true,
                    on_choose,
                ))
                .when(has_value, |this| {
                    this.child(components::button(
                        SharedString::new(format!("{prefix}-clear")),
                        "Clear",
                        ButtonKind::Ghost,
                        true,
                        on_clear,
                    ))
                }),
        )
}

#[allow(clippy::too_many_arguments)]
fn modal_shell(
    width: f32,
    danger: bool,
    title: &str,
    subtitle: &str,
    body: impl IntoElement,
    footer: impl IntoElement,
    focus: &FocusHandle,
    on_overlay: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_key: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let strip_color = if danger {
        theme::danger()
    } else {
        theme::rule()
    };
    let title_color = if danger {
        theme::danger()
    } else {
        theme::text()
    };

    let card = div()
        .w_full()
        .flex()
        .flex_col()
        .bg(theme::panel())
        .id(SharedString::new(format!("{title}-card")))
        .track_focus(focus)
        .key_context("RufixModal")
        .on_key_down(on_key)
        .on_click(|_: &ClickEvent, _: &mut Window, cx: &mut App| cx.stop_propagation())
        .child(div().w_full().h(px(2.0)).bg(strip_color))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_3))
                .p(px(theme::SPACE_4))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(theme::SPACE_1))
                        .child(clipped_line(
                            title.to_string(),
                            true,
                            true,
                            theme::TEXT_TITLE,
                            title_color,
                        ))
                        .child(components::muted_line(subtitle.to_string())),
                )
                .child(body)
                .child(footer),
        );

    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::faded(gpui::black(), 0.5))
        .id(SharedString::new(format!("{title}-overlay")))
        .occlude()
        .on_click(on_overlay)
        .child(
            div()
                .w_full()
                .px(px(theme::SPACE_4))
                .flex()
                .justify_center()
                .child(
                    components::modal_frame(card)
                        .w_full()
                        .max_w(px(width + 4.0)),
                ),
        )
        .into_any_element()
}

fn handle_text_key(current: &str, event: &KeyDownEvent) -> Option<String> {
    let modifiers = &event.keystroke.modifiers;
    if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
        return None;
    }
    let mut next = current.to_string();
    match event.keystroke.key.as_str() {
        "backspace" => {
            next.pop();
            Some(next)
        }
        "delete" => {
            next.clear();
            Some(next)
        }
        _ => {
            let character = event.keystroke.key_char.as_deref()?;
            next.push_str(character);
            Some(next)
        }
    }
}

// ---------------------------------------------------------------------
// Demo mode
// ---------------------------------------------------------------------

fn demo_variant() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("RUFIX_GUI_DEMO")
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty() && value != "0")
}

fn demo_iso_report(variant: Option<&str>) -> IsoReport {
    match variant {
        Some("raw") => IsoReport {
            path: "/demo/ubuntu-24.04.img".into(),
            size_bytes: 3_400_000_000,
            is_isohybrid: false,
            is_dd_only: true,
            is_windows_iso: false,
            has_efi_boot: false,
            has_bios_boot: false,
            has_panther_unattend: false,
            has_root_autounattend: false,
            has_wintogo: false,
            has_persistence: false,
            uses_casper: false,
            detected_arch: Architecture::Amd64,
            volume_label: None,
            install_image_path: None,
            install_image_size: None,
            has_4gb_file: false,
            largest_file_path: None,
            largest_file_size: 0,
            recommended_scheme: PartitionScheme::Mbr,
            recommended_target: TargetSystem::BiosOrUefiCsm,
            recommended_fs: FileSystem::Fat32,
            needs_uefi_ntfs: false,
            checksums: None,
        },
        Some("iso") | Some("linux") => IsoReport {
            path: "/demo/ubuntu-24.04.iso".into(),
            size_bytes: 3_100_000_000,
            is_isohybrid: true,
            is_dd_only: false,
            is_windows_iso: false,
            has_efi_boot: true,
            has_bios_boot: true,
            has_panther_unattend: false,
            has_root_autounattend: false,
            has_wintogo: false,
            has_persistence: true,
            uses_casper: true,
            detected_arch: Architecture::Amd64,
            volume_label: Some("UBUNTU_24_04".into()),
            install_image_path: None,
            install_image_size: None,
            has_4gb_file: false,
            largest_file_path: Some("casper/filesystem.squashfs".into()),
            largest_file_size: 2_800_000_000,
            recommended_scheme: PartitionScheme::Mbr,
            recommended_target: TargetSystem::BiosOrUefiCsm,
            recommended_fs: FileSystem::Fat32,
            needs_uefi_ntfs: false,
            checksums: None,
        },
        _ => IsoReport {
            path: "/demo/Win11_24H2.iso".into(),
            size_bytes: 6_100_000_000,
            is_isohybrid: true,
            is_dd_only: false,
            is_windows_iso: true,
            has_efi_boot: true,
            has_bios_boot: true,
            has_panther_unattend: false,
            has_root_autounattend: false,
            has_wintogo: true,
            has_persistence: false,
            uses_casper: false,
            detected_arch: Architecture::Amd64,
            volume_label: Some("WIN11_DEMO".into()),
            install_image_path: Some("sources/install.wim".into()),
            install_image_size: Some(5_400_000_000),
            has_4gb_file: true,
            largest_file_path: Some("sources/install.wim".into()),
            largest_file_size: 5_400_000_000,
            recommended_scheme: PartitionScheme::Gpt,
            recommended_target: TargetSystem::UefiNonCsm,
            recommended_fs: FileSystem::Ntfs,
            needs_uefi_ntfs: true,
            checksums: None,
        },
    }
}

// ---------------------------------------------------------------------
// CLI helpers
// ---------------------------------------------------------------------

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

fn resolve_rufix_bin(env_override: Option<&str>, current_exe: Option<&std::path::Path>) -> String {
    if let Some(override_path) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        return override_path.to_string();
    }
    current_exe
        .map(|exe| exe.with_file_name("rufix").to_string_lossy().into_owned())
        .unwrap_or_else(|| "rufix".to_string())
}

fn rufix_bin() -> String {
    // Only honor RUFIX_CLI_BIN inside an AppImage (where AppRun stages a
    // root-traversable CLI copy), avoiding arbitrary binary redirection under pkexec.
    let env_override = std::env::var_os("APPDIR")
        .filter(|v| !v.is_empty())
        .and_then(|_| std::env::var("RUFIX_CLI_BIN").ok());
    let current_exe = std::env::current_exe().ok();
    resolve_rufix_bin(env_override.as_deref(), current_exe.as_deref())
}

/// Resolved client-side chrome behaviour for the current window configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowChrome {
    /// Whether the app renders its own minimize/close caption buttons.
    show_controls: bool,
    /// Whether the minimize button is shown (requires compositor support).
    show_minimize: bool,
    /// Active edge tiling when rendering client-side decorations.
    client_tiling: Option<Tiling>,
}

fn resolve_window_chrome(decorations: Decorations, controls: WindowControls) -> WindowChrome {
    match decorations {
        Decorations::Server => WindowChrome {
            show_controls: false,
            show_minimize: false,
            client_tiling: None,
        },
        Decorations::Client { tiling } => WindowChrome {
            show_controls: true,
            show_minimize: controls.minimize,
            client_tiling: Some(tiling),
        },
    }
}

/// Active resize edges for a client-decorated window, ordered edges first and
/// corners last so corner hitboxes sit above edge hitboxes.
fn resize_edges_for_tiling(tiling: Tiling) -> Vec<ResizeEdge> {
    let mut edges = Vec::with_capacity(8);
    if !tiling.top {
        edges.push(ResizeEdge::Top);
    }
    if !tiling.bottom {
        edges.push(ResizeEdge::Bottom);
    }
    if !tiling.left {
        edges.push(ResizeEdge::Left);
    }
    if !tiling.right {
        edges.push(ResizeEdge::Right);
    }
    if !tiling.top && !tiling.left {
        edges.push(ResizeEdge::TopLeft);
    }
    if !tiling.top && !tiling.right {
        edges.push(ResizeEdge::TopRight);
    }
    if !tiling.bottom && !tiling.left {
        edges.push(ResizeEdge::BottomLeft);
    }
    if !tiling.bottom && !tiling.right {
        edges.push(ResizeEdge::BottomRight);
    }
    edges
}

/// Invisible hit strips along untiled window edges and corners so floating
/// client-decorated windows (e.g. GNOME Wayland) can be resized with the mouse.
fn render_resize_handles(tiling: Tiling) -> Vec<Div> {
    const EDGE: f32 = 4.0;
    const CORNER: f32 = 8.0;

    let top_inset = if tiling.top { 0.0 } else { CORNER };
    let bottom_inset = if tiling.bottom { 0.0 } else { CORNER };
    let left_inset = if tiling.left { 0.0 } else { CORNER };
    let right_inset = if tiling.right { 0.0 } else { CORNER };

    resize_edges_for_tiling(tiling)
        .into_iter()
        .map(|edge| {
            let (strip, cursor) = match edge {
                ResizeEdge::Top => (
                    div()
                        .absolute()
                        .top_0()
                        .left(px(left_inset))
                        .right(px(right_inset))
                        .h(px(EDGE)),
                    CursorStyle::ResizeUpDown,
                ),
                ResizeEdge::Bottom => (
                    div()
                        .absolute()
                        .bottom_0()
                        .left(px(left_inset))
                        .right(px(right_inset))
                        .h(px(EDGE)),
                    CursorStyle::ResizeUpDown,
                ),
                ResizeEdge::Left => (
                    div()
                        .absolute()
                        .left_0()
                        .top(px(top_inset))
                        .bottom(px(bottom_inset))
                        .w(px(EDGE)),
                    CursorStyle::ResizeLeftRight,
                ),
                ResizeEdge::Right => (
                    div()
                        .absolute()
                        .right_0()
                        .top(px(top_inset))
                        .bottom(px(bottom_inset))
                        .w(px(EDGE)),
                    CursorStyle::ResizeLeftRight,
                ),
                ResizeEdge::TopLeft => (
                    div().absolute().top_0().left_0().size(px(CORNER)),
                    CursorStyle::ResizeUpLeftDownRight,
                ),
                ResizeEdge::TopRight => (
                    div().absolute().top_0().right_0().size(px(CORNER)),
                    CursorStyle::ResizeUpRightDownLeft,
                ),
                ResizeEdge::BottomLeft => (
                    div().absolute().bottom_0().left_0().size(px(CORNER)),
                    CursorStyle::ResizeUpRightDownLeft,
                ),
                ResizeEdge::BottomRight => (
                    div().absolute().bottom_0().right_0().size(px(CORNER)),
                    CursorStyle::ResizeUpLeftDownRight,
                ),
            };
            strip
                .cursor(cursor)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(edge);
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{resize_edges_for_tiling, resolve_rufix_bin, resolve_window_chrome, WindowChrome};
    use gpui::{Decorations, ResizeEdge, Tiling, WindowControls};
    use std::path::Path;

    #[test]
    fn resolve_rufix_bin_prefers_env_override_for_appimage() {
        assert_eq!(
            resolve_rufix_bin(
                Some("/tmp/rufix-cli.12345"),
                Some(Path::new("/tmp/.mount_Rufix/usr/bin/rufix-gui")),
            ),
            "/tmp/rufix-cli.12345"
        );
        assert_eq!(
            resolve_rufix_bin(Some("   "), Some(Path::new("/usr/local/bin/rufix-gui"))),
            "/usr/local/bin/rufix"
        );
        assert_eq!(resolve_rufix_bin(None, None), "rufix");
    }

    #[test]
    fn window_chrome_shows_controls_only_for_client_decorations() {
        let full_controls = WindowControls::default();
        assert_eq!(
            resolve_window_chrome(Decorations::Server, full_controls),
            WindowChrome {
                show_controls: false,
                show_minimize: false,
                client_tiling: None,
            }
        );

        let floating = Tiling::default();
        assert_eq!(
            resolve_window_chrome(Decorations::Client { tiling: floating }, full_controls),
            WindowChrome {
                show_controls: true,
                show_minimize: true,
                client_tiling: Some(floating),
            }
        );

        let no_minimize = WindowControls {
            minimize: false,
            ..full_controls
        };
        assert_eq!(
            resolve_window_chrome(Decorations::Client { tiling: floating }, no_minimize),
            WindowChrome {
                show_controls: true,
                show_minimize: false,
                client_tiling: Some(floating),
            }
        );
    }

    #[test]
    fn resize_edges_omit_tiled_sides_and_place_corners_after_edges() {
        let floating = resize_edges_for_tiling(Tiling::default());
        assert_eq!(
            floating,
            vec![
                ResizeEdge::Top,
                ResizeEdge::Bottom,
                ResizeEdge::Left,
                ResizeEdge::Right,
                ResizeEdge::TopLeft,
                ResizeEdge::TopRight,
                ResizeEdge::BottomLeft,
                ResizeEdge::BottomRight,
            ]
        );

        assert!(resize_edges_for_tiling(Tiling::tiled()).is_empty());

        let left_snapped = resize_edges_for_tiling(Tiling {
            top: true,
            bottom: true,
            left: true,
            right: false,
        });
        assert_eq!(left_snapped, vec![ResizeEdge::Right]);
    }
}

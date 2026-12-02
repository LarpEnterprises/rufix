//! GPUI view, layout and event wiring for the Rufix desktop app.
//!
//! Clean minimal dark-neutral layout implementing Rufus 4.17 option parity
//! with zero synthetic presets.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use gpui::{
    actions, div, prelude::*, px, size, App, Application, Bounds, ClickEvent, Context, CursorStyle,
    ElementId, FocusHandle, Hsla, KeyDownEvent, PathPromptOptions, Render, SharedString, Window,
    WindowBounds, WindowOptions,
};
use rufix::devices::{format_bytes, list_devices, BlockDevice};
use rufix::hash::compute_all_checksums;
use rufix::iso::{inspect_iso, IsoReport};
use rufix::options::{
    Architecture, BadBlocksPasses, BootSelection, ClusterSize, ImageOption, WriteMode,
};

use crate::state::{GuiState, WueOpenOrigin, SILENT_ACK_LABELS};
use crate::theme;

actions!(rufix_gui, [Quit]);

pub struct RufixApp {
    state: GuiState,
    volume_focus: FocusHandle,
    wue_username_focus: FocusHandle,
    wue_timezone_focus: FocusHandle,
    wue_locale_focus: FocusHandle,
    wue_keyboard_focus: FocusHandle,
}

impl RufixApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut app = Self {
            state: GuiState::new(),
            volume_focus: cx.focus_handle(),
            wue_username_focus: cx.focus_handle(),
            wue_timezone_focus: cx.focus_handle(),
            wue_locale_focus: cx.focus_handle(),
            wue_keyboard_focus: cx.focus_handle(),
        };
        app.spawn_device_scan(cx);
        app
    }

    pub fn run() {
        Application::new().run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1160.0), px(820.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| cx.new(Self::new),
            )
            .expect("failed to open the Rufix window");
            cx.activate(true);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([gpui::KeyBinding::new("cmd-q", Quit, None)]);
        });
    }

    // -----------------------------------------------------------------
    // Async actions & event handlers
    // -----------------------------------------------------------------

    fn spawn_device_scan(&mut self, cx: &mut Context<Self>) {
        let include_usb_hdd = self.state.config.advanced_drive.list_usb_hard_drives;
        self.state.status_message = "Scanning drives…".to_string();
        cx.spawn(async move |this, cx| {
            let devices = cx
                .background_spawn(async move { list_devices(include_usb_hdd, false) })
                .await;
            this.update(cx, |view, cx| {
                match devices {
                    Ok(devices) => view.state.refresh_devices(devices),
                    Err(error) => {
                        view.state.status_message = "Could not scan block devices.".to_string();
                        view.state.push_log(format!("lsblk error: {error:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh_devices(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.spawn_device_scan(cx);
        cx.notify();
    }

    fn choose_iso(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select Disk or ISO image".into()),
        });
        cx.spawn(async move |this, cx| match receiver.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let report = cx
                        .background_spawn(async move { inspect_iso(&path, false) })
                        .await;
                    this.update(cx, |view, cx| {
                        match report {
                            Ok(report) => view.state.apply_iso_report(report),
                            Err(error) => view.state.set_iso_error(format!("{error:#}")),
                        }
                        cx.notify();
                    })
                    .ok();
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(err)) => {
                this.update(cx, |view, cx| {
                    view.state.push_log(format!("Image picker error: {err}"));
                    view.state.status_message = "File picker failed.".to_string();
                    cx.notify();
                })
                .ok();
            }
            Err(err) => {
                this.update(cx, |view, cx| {
                    view.state
                        .push_log(format!("File picker canceled/unavailable: {err}"));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn open_checksums(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(iso_path) = self.state.config.iso_path.clone() else {
            return;
        };
        self.state.checksums_modal_open = true;
        if self.state.checksums.is_some() || self.state.checksums_loading {
            cx.notify();
            return;
        }
        self.state.checksums_loading = true;
        self.state.checksums_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move { compute_all_checksums(&iso_path) })
                .await;
            this.update(cx, |view, cx| {
                view.state.checksums_loading = false;
                match res {
                    Ok(sums) => {
                        view.state.push_log(format!(
                            "SHA-256 ({}): {}",
                            sums.size_bytes, sums.sha256
                        ));
                        view.state.checksums = Some(sums);
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        view.state
                            .push_log(format!("Checksum computation failed: {msg}"));
                        view.state.checksums_error = Some(msg);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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
                        view.state.set_uefi_ntfs_img(Some(path));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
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
                        view.state.set_drivers_dir(Some(path));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn save_drive_image(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(dev) = self.state.selected_device().cloned() else {
            return;
        };
        let default_name = format!("{}.img", dev.name);
        let receiver = cx.prompt_for_new_path(&home_dir(), Some(&default_name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(output))) = receiver.await else {
                return;
            };
            let args = this
                .update(cx, |view, cx| {
                    view.state.status_message = format!("Saving {} to image…", dev.path);
                    view.state.is_running = true;
                    view.state.push_log(format!(
                        "Saving raw image from {} to {}",
                        dev.path,
                        output.display()
                    ));
                    cx.notify();
                    view.state.save_image_command_args(&rufix_bin(), &output)
                })
                .ok()
                .flatten();
            let Some(args) = args else {
                return;
            };
            let res = cx
                .background_spawn(async move {
                    Command::new("pkexec")
                        .args(&args)
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .output()
                })
                .await;
            this.update(cx, |view, cx| {
                match res {
                    Ok(out) if out.status.success() => {
                        view.state.finish_write(format!(
                            "Saved disk image to {}",
                            output.display()
                        ));
                    }
                    Ok(out) => {
                        let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        view.state.finish_write(if detail.is_empty() {
                            format!("Save image exited with {}", out.status)
                        } else {
                            format!("Save image failed: {detail}")
                        });
                    }
                    Err(err) => {
                        view.state
                            .finish_write(format!("Could not launch pkexec: {err}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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

    fn request_start(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.begin_start_flow();
        cx.notify();
    }

    fn confirm_write(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.confirm_write() {
            return;
        }
        let Some(args) = self.state.write_command_args(&rufix_bin()) else {
            self.state
                .finish_write("Cannot build CLI command — check source and target.");
            cx.notify();
            return;
        };
        self.state.status_message = "Running privileged operation…".to_string();
        self.state.log_open = true;
        self.state
            .push_log(format!("Executing: pkexec {}", args.join(" ")));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    Command::new("pkexec")
                        .args(&args)
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .output()
                })
                .await;
            this.update(cx, |view, cx| {
                match result {
                    Ok(output) => {
                        let stdout = String::from_utf8_lossy(&output.stdout);
                        for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
                            view.state.push_log(line.to_string());
                        }
                        if output.status.success() {
                            view.state
                                .finish_write("Operation completed successfully.");
                        } else {
                            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
                            view.state.finish_write(if detail.is_empty() {
                                format!("Process exited with {}", output.status)
                            } else {
                                format!("Failed: {detail}")
                            });
                        }
                    }
                    Err(error) => {
                        view.state
                            .finish_write(format!("Could not launch pkexec: {error}"));
                    }
                }
                cx.notify();
            })
            .ok();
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

    fn on_wue_timezone_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = self
            .state
            .config
            .wue
            .timezone_override
            .as_deref()
            .unwrap_or("");
        if let Some(next) = handle_text_key(cur, event) {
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
        let cur = self
            .state
            .config
            .wue
            .locale_override
            .as_deref()
            .unwrap_or("");
        if let Some(next) = handle_text_key(cur, event) {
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
        let cur = self
            .state
            .config
            .wue
            .keyboard_override
            .as_deref()
            .unwrap_or("");
        if let Some(next) = handle_text_key(cur, event) {
            self.state.set_keyboard_override(&next);
            cx.notify();
        }
    }

    // -----------------------------------------------------------------
    // Render sections
    // -----------------------------------------------------------------

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let wue_count = self.state.wue_active_count();
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .px_6()
            .py_4()
            .bg(theme::surface())
            .border_b_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme::text())
                                    .child("Rufix"),
                            )
                            .child(meta_pill(
                                "version-pill",
                                SharedString::new_static(concat!("v", env!("CARGO_PKG_VERSION"))),
                                theme::accent(),
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .child("Bootable USB creator & Windows User Experience studio"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(action_button(
                        "header-wue",
                        if wue_count > 0 {
                            SharedString::new(format!("WUE Options ({wue_count})"))
                        } else {
                            SharedString::new_static("WUE Options")
                        },
                        ButtonKind::Secondary,
                        true,
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.open_wue_modal();
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "header-log",
                        if self.state.log_open {
                            SharedString::new_static("Hide Log")
                        } else {
                            SharedString::new(format!("Log ({})", self.state.logs.len()))
                        },
                        ButtonKind::Ghost,
                        true,
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.log_open = !view.state.log_open;
                            cx.notify();
                        }),
                    )),
            )
    }

    fn render_drive_properties(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cfg = &self.state.config;
        let boot_options = self.state.allowed_boot_selections();
        let schemes = self.state.allowed_partition_schemes();
        let targets = self.state.allowed_target_systems();
        let adv = &cfg.advanced_drive;

        let mut card = section_card("Drive Properties", "Target device, boot image and layout")
            // Device header + actions
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme::muted())
                            .child("Device"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(action_button(
                                "save-image-btn",
                                "Save Image…",
                                ButtonKind::Ghost,
                                self.state.can_save_image(),
                                cx.listener(Self::save_drive_image),
                            ))
                            .child(action_button(
                                "refresh-devices-btn",
                                "Refresh",
                                ButtonKind::Secondary,
                                !self.state.is_running,
                                cx.listener(Self::refresh_devices),
                            )),
                    ),
            )
            // Device list
            .child(self.render_device_list(cx))
            // Boot selection
            .child(labeled("Boot selection", {
                let mut row = chip_row();
                for boot in boot_options {
                    let active = cfg.boot_selection == boot;
                    row = row.child(chip(
                        SharedString::new(format!("boot-{boot:?}")),
                        boot.display_name(),
                        active,
                        true,
                        theme::accent(),
                        cx.listener(move |view: &mut Self, _, _, cx| {
                            view.state.set_boot_selection(boot);
                            cx.notify();
                        }),
                    ));
                }
                row
            }));

        // ISO picker + `#` Checksums button when Disk or ISO image selected
        if cfg.boot_selection == BootSelection::DiskOrIsoImage {
            let iso_label = cfg
                .iso_path
                .as_ref()
                .map(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| p.display().to_string())
                })
                .unwrap_or_else(|| "No image selected".to_string());
            let has_iso = cfg.iso_path.is_some();

            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .bg(theme::surface_secondary())
                    .border_1()
                    .border_color(if self.state.iso_error.is_some() {
                        theme::destructive()
                    } else {
                        theme::border()
                    })
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(if has_iso {
                                theme::text()
                            } else {
                                theme::muted()
                            })
                            .child(iso_label),
                    )
                    .child(action_button(
                        "checksums-btn",
                        "#",
                        ButtonKind::Ghost,
                        self.state.can_compute_checksums(),
                        cx.listener(Self::open_checksums),
                    ))
                    .child(action_button(
                        "select-iso-btn",
                        "SELECT",
                        ButtonKind::Primary,
                        !self.state.is_running,
                        cx.listener(Self::choose_iso),
                    )),
            );

            if let Some(err) = &self.state.iso_error {
                card = card.child(div().text_xs().text_color(theme::destructive()).child(err.clone()));
            }
        }

        // Contextual Image option (Windows installation vs Windows To Go / Linux persistence)
        if cfg.boot_selection == BootSelection::DiskOrIsoImage {
            if let Some(report) = &self.state.iso_report {
                if report.is_windows_iso || report.has_wintogo {
                    let is_w2g = cfg.image_option == ImageOption::WindowsToGo;
                    card = card.child(labeled(
                        "Image option",
                        chip_row()
                            .child(chip(
                                "img-opt-std",
                                "Standard Windows installation",
                                !is_w2g,
                                true,
                                theme::accent(),
                                cx.listener(|view: &mut Self, _, _, cx| {
                                    view.state
                                        .set_image_option(ImageOption::StandardWindowsInstallation);
                                    cx.notify();
                                }),
                            ))
                            .child(chip(
                                "img-opt-w2g",
                                "Windows To Go",
                                is_w2g,
                                true,
                                theme::accent(),
                                cx.listener(|view: &mut Self, _, _, cx| {
                                    view.state.set_image_option(ImageOption::WindowsToGo);
                                    cx.notify();
                                }),
                            )),
                    ));
                } else if report.has_persistence {
                    let cur_mb = cfg.image_option.persistence_mb();
                    card = card.child(labeled(
                        "Persistent partition size",
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                chip_row()
                                    .child(chip(
                                        "persist-0",
                                        "No persistence",
                                        cur_mb == 0,
                                        true,
                                        theme::accent(),
                                        cx.listener(|view: &mut Self, _, _, cx| {
                                            view.state.set_persistence_mb(0);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(chip(
                                        "persist-1024",
                                        "1 GB",
                                        cur_mb == 1024,
                                        true,
                                        theme::accent(),
                                        cx.listener(|view: &mut Self, _, _, cx| {
                                            view.state.set_persistence_mb(1024);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(chip(
                                        "persist-2048",
                                        "2 GB",
                                        cur_mb == 2048,
                                        true,
                                        theme::accent(),
                                        cx.listener(|view: &mut Self, _, _, cx| {
                                            view.state.set_persistence_mb(2048);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(chip(
                                        "persist-4096",
                                        "4 GB",
                                        cur_mb == 4096,
                                        true,
                                        theme::accent(),
                                        cx.listener(|view: &mut Self, _, _, cx| {
                                            view.state.set_persistence_mb(4096);
                                            cx.notify();
                                        }),
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(action_button(
                                        "persist-dec",
                                        "-256 MB",
                                        ButtonKind::Ghost,
                                        cur_mb > 0,
                                        cx.listener(|view: &mut Self, _, _, cx| {
                                            view.state.adjust_persistence_mb(-256);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text())
                                            .child(cfg.image_option.display_name()),
                                    )
                                    .child(action_button(
                                        "persist-inc",
                                        "+256 MB",
                                        ButtonKind::Ghost,
                                        true,
                                        cx.listener(|view: &mut Self, _, _, cx| {
                                            view.state.adjust_persistence_mb(256);
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    ));
                }
            }
        }

        // Partition scheme & Target system side by side
        card = card.child(
            div()
                .flex()
                .gap_3()
                .child(div().flex_1().child(labeled("Partition scheme", {
                    let mut row = chip_row();
                    for scheme in schemes {
                        let active = cfg.partition_scheme == scheme;
                        row = row.child(chip(
                            SharedString::new(format!("scheme-{scheme:?}")),
                            scheme.display_name(),
                            active,
                            true,
                            theme::accent(),
                            cx.listener(move |view: &mut Self, _, _, cx| {
                                view.state.set_partition_scheme(scheme);
                                cx.notify();
                            }),
                        ));
                    }
                    row
                })))
                .child(div().flex_1().child(labeled("Target system", {
                    let mut row = chip_row();
                    for target in targets {
                        let active = cfg.target_system == target;
                        row = row.child(chip(
                            SharedString::new(format!("target-{target:?}")),
                            target.display_name(),
                            active,
                            true,
                            theme::accent(),
                            cx.listener(move |view: &mut Self, _, _, cx| {
                                view.state.set_target_system(target);
                                cx.notify();
                            }),
                        ));
                    }
                    row
                }))),
        );

        // Show advanced drive properties expander
        card = card.child(expander_row(
            "toggle-adv-drive",
            "Show advanced drive properties",
            self.state.show_advanced_drive,
            cx.listener(|view: &mut Self, _, _, cx| {
                view.state.toggle_advanced_drive_panel();
                cx.notify();
            }),
        ));

        if self.state.show_advanced_drive {
            let can_bios = self.state.can_enable_old_bios_fixes();
            let can_uefi = self.state.can_enable_uefi_validation();
            let uefi_img_label = cfg
                .uefi_ntfs_img
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "None (uses GPT ESP or built-in)".into());
            let drivers_label = cfg
                .drivers_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "None".into());

            card = card
                .child(checkbox_row(
                    "adv-usb-hdd",
                    "List USB Hard Drives",
                    None,
                    adv.list_usb_hard_drives,
                    true,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let next = !view.state.config.advanced_drive.list_usb_hard_drives;
                        view.state.set_list_usb_hard_drives(next);
                        view.spawn_device_scan(cx);
                        cx.notify();
                    }),
                ))
                .child(checkbox_row(
                    "adv-old-bios",
                    "Add fixes for old BIOSes (extra partition, align, etc.)",
                    None,
                    adv.add_old_bios_fixes,
                    can_bios,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let next = !view.state.config.advanced_drive.add_old_bios_fixes;
                        view.state.set_old_bios_fixes(next);
                        cx.notify();
                    }),
                ))
                .child(checkbox_row(
                    "adv-uefi-val",
                    "Use Rufus MBR with BIOS ID / Enable UEFI media validation",
                    None,
                    adv.enable_uefi_media_validation,
                    can_uefi,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let next = !view.state.config.advanced_drive.enable_uefi_media_validation;
                        view.state.set_uefi_media_validation(next);
                        cx.notify();
                    }),
                ))
                .child(checkbox_row(
                    "adv-dual-uefi-bios",
                    "Allow dual UEFI/BIOS partition layout (Alt-E)",
                    None,
                    adv.allow_dual_uefi_bios,
                    true,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let next = !view.state.config.advanced_drive.allow_dual_uefi_bios;
                        view.state.set_allow_dual_uefi_bios(next);
                        cx.notify();
                    }),
                ))
                .child(checkbox_row(
                    "adv-expert",
                    "Expert mode (unlocks S-Mode restriction in WUE)",
                    None,
                    adv.expert_mode,
                    true,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let next = !view.state.config.advanced_drive.expert_mode;
                        view.state.set_expert_mode(next);
                        cx.notify();
                    }),
                ))
                .child(path_override_row(
                    "uefi-ntfs",
                    "UEFI:NTFS image (.img)",
                    uefi_img_label,
                    cfg.uefi_ntfs_img.is_some(),
                    cx.listener(Self::choose_uefi_ntfs_img),
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.set_uefi_ntfs_img(None);
                        cx.notify();
                    }),
                ))
                .child(path_override_row(
                    "drivers-dir",
                    "Inject drivers ($WinPEDriver$)",
                    drivers_label,
                    cfg.drivers_dir.is_some(),
                    cx.listener(Self::choose_drivers_dir),
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.set_drivers_dir(None);
                        cx.notify();
                    }),
                ));
        }

        card
    }

    fn render_device_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut container = div().flex().flex_col().gap_2();
        if self.state.devices.is_empty() {
            return container.child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(theme::surface_secondary())
                    .border_1()
                    .border_color(theme::border())
                    .text_xs()
                    .text_color(theme::muted())
                    .child("No removable drives detected. Connect a USB flash drive and click Refresh."),
            );
        }
        for dev in &self.state.devices {
            let selected = dev.path == self.state.config.device_path;
            let path = dev.path.clone();
            container = container.child(device_card(
                dev,
                selected,
                cx.listener(move |view: &mut Self, _, _, cx| {
                    view.state.select_device(&path);
                    cx.notify();
                }),
            ));
        }
        container
    }

    fn render_format_options(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cfg = &self.state.config;
        let disk_size = self.state.disk_size();
        let filesystems = self.state.allowed_filesystems();
        let (cluster_sizes, _) = self.state.allowed_cluster_sizes();
        let fmt = &cfg.advanced_format;
        let max_len = cfg.file_system.max_label_len();

        let volume_fh = self.volume_focus.clone();
        let mut card = section_card("Format Options", "Volume label, filesystem and cluster size")
            .child(labeled(
                &format!("Volume label (max {max_len} chars)"),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(text_input_box(
                        "volume-label-input",
                        &volume_fh,
                        window,
                        &cfg.volume_label,
                        "RUFIX",
                        false,
                        cx.listener(Self::on_volume_key),
                    ))
                    .child(action_button(
                        "reset-label",
                        "Reset",
                        ButtonKind::Ghost,
                        cfg.user_edited_label,
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.reset_volume_label();
                            cx.notify();
                        }),
                    )),
            ))
            .child(labeled("File system", {
                let mut row = chip_row();
                for fs in filesystems {
                    let active = cfg.file_system == fs;
                    row = row.child(chip(
                        SharedString::new(format!("fs-{fs:?}")),
                        fs.display_name(disk_size),
                        active,
                        true,
                        theme::accent(),
                        cx.listener(move |view: &mut Self, _, _, cx| {
                            view.state.set_file_system(fs);
                            cx.notify();
                        }),
                    ));
                }
                row
            }))
            .child(labeled("Cluster size", {
                let mut row = chip_row();
                for cs in cluster_sizes {
                    let active = cfg.cluster_size == cs;
                    let key = match cs {
                        ClusterSize::Default => "default".to_string(),
                        ClusterSize::Bytes(b) => b.to_string(),
                    };
                    row = row.child(chip(
                        SharedString::new(format!("cs-{key}")),
                        cs.display_name(),
                        active,
                        true,
                        theme::accent(),
                        cx.listener(move |view: &mut Self, _, _, cx| {
                            view.state.set_cluster_size(cs);
                            cx.notify();
                        }),
                    ));
                }
                row
            }))
            .child(expander_row(
                "toggle-adv-format",
                "Show advanced format options",
                self.state.show_advanced_format,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.toggle_advanced_format_panel();
                    cx.notify();
                }),
            ));

        if self.state.show_advanced_format {
            card = card
                .child(checkbox_row(
                    "fmt-quick",
                    "Quick format",
                    None,
                    fmt.quick_format,
                    true,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let next = !view.state.config.advanced_format.quick_format;
                        view.state.set_quick_format(next);
                        cx.notify();
                    }),
                ))
                .child(checkbox_row(
                    "fmt-extended-label",
                    "Create extended label and icon files",
                    None,
                    fmt.create_extended_label_and_icon,
                    true,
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
                .child(checkbox_row(
                    "fmt-bad-blocks",
                    "Check device for bad blocks",
                    Some("Destructive write/read pattern check via badblocks"),
                    fmt.check_bad_blocks,
                    true,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let next = !view.state.config.advanced_format.check_bad_blocks;
                        view.state.set_check_bad_blocks(next);
                        cx.notify();
                    }),
                ));

            if fmt.check_bad_blocks {
                let passes_all = [
                    BadBlocksPasses::OnePass,
                    BadBlocksPasses::TwoPasses,
                    BadBlocksPasses::FourPassesSlc,
                    BadBlocksPasses::FourPassesMlc,
                    BadBlocksPasses::FourPassesTlc,
                ];
                let mut row = chip_row();
                for pass in passes_all {
                    let active = fmt.bad_blocks_passes == pass;
                    row = row.child(chip(
                        SharedString::new(format!("passes-{pass:?}")),
                        pass.display_name(),
                        active,
                        true,
                        theme::warning(),
                        cx.listener(move |view: &mut Self, _, _, cx| {
                            view.state.set_bad_blocks_passes(pass);
                            cx.notify();
                        }),
                    ));
                }
                card = card.child(labeled("Bad blocks passes", row));
            }
        }

        card
    }

    fn render_summary_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut card = section_card("Summary", "Active configuration and image advisories");
        if let Some(report) = self.state.iso_for_rules() {
            let mut pills_row = chip_row();
            for pill in iso_report_pills(report) {
                pills_row = pills_row.child(pill);
            }
            card = card.child(pills_row);
            if report.has_4gb_file
                && self.state.config.file_system == rufix::options::FileSystem::Fat32
            {
                card = card.child(
                    div()
                        .p_2()
                        .rounded_md()
                        .bg(theme::faded(theme::warning(), 0.12))
                        .border_1()
                        .border_color(theme::warning())
                        .text_xs()
                        .text_color(theme::warning())
                        .child("ISO contains a >4 GiB file (exceeds FAT32 file limit). Prefer NTFS + UEFI:NTFS or split install.wim."),
                );
            }
        }

        if self.state.show_wue_button() {
            let count = self.state.wue_active_count();
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_2()
                    .rounded_md()
                    .bg(theme::surface_secondary())
                    .border_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text())
                            .child(if count == 0 {
                                "Windows User Experience: default (no XML)".to_string()
                            } else {
                                format!(
                                    "Windows User Experience: {count} active ({})",
                                    self.state.unattend_filename()
                                )
                            }),
                    )
                    .child(action_button(
                        "summary-wue-btn",
                        "Customize…",
                        ButtonKind::Secondary,
                        true,
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.open_wue_modal();
                            cx.notify();
                        }),
                    )),
            );
        }

        for bullet in self.state.review_bullets() {
            card = card.child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme::text())
                    .child(div().flex_none().text_color(theme::accent()).child("•"))
                    .child(div().flex_1().child(bullet)),
            );
        }
        card
    }

    fn render_plan_card(&self) -> impl IntoElement {
        let mut card = section_card("Execution Plan", "Steps that will run on Start");
        let steps = self.state.plan_steps();
        if steps.is_empty() {
            let hint = self
                .state
                .start_block_reason()
                .unwrap_or_else(|| "Select a target drive and boot image to preview steps.".into());
            card = card.child(div().text_xs().text_color(theme::muted()).child(hint));
        } else {
            for (idx, step) in steps.iter().enumerate() {
                card = card.child(
                    div()
                        .flex()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .flex_none()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme::accent())
                                .child(format!("{}.", idx + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_color(theme::text())
                                .child(format!("{} — {}", step.title, step.detail)),
                        ),
                );
            }
        }
        card
    }

    fn render_log_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("rufix-log-scroll")
            .max_h(px(200.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(theme::canvas())
            .border_1()
            .border_color(theme::border())
            .font_family("DejaVu Sans Mono");
        for line in &self.state.logs {
            list = list.child(div().text_xs().text_color(theme::muted()).child(line.clone()));
        }

        section_card("Log", "Dry-run plans, hashes and privileged writer output")
            .child(list)
            .child(
                div().flex().justify_end().child(action_button(
                    "clear-log-btn",
                    "Clear Log",
                    ButtonKind::Ghost,
                    !self.state.logs.is_empty(),
                    cx.listener(|view: &mut Self, _, _, cx| {
                        view.state.clear_logs();
                        cx.notify();
                    }),
                )),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let block_reason = self.state.start_block_reason();
        let can_start = block_reason.is_none();
        let footer_text = block_reason.unwrap_or_else(|| self.state.status_message.clone());

        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_4()
            .border_t_1()
            .border_color(theme::border())
            .child(
                div()
                    .text_xs()
                    .text_color(if can_start {
                        theme::muted()
                    } else {
                        theme::warning()
                    })
                    .child(footer_text),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(action_button(
                        "dry-run-btn",
                        "Dry-Run",
                        ButtonKind::Secondary,
                        !self.state.is_running,
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.log_dry_run();
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "start-btn",
                        if self.state.is_running {
                            "Working…"
                        } else {
                            "START"
                        },
                        ButtonKind::Primary,
                        can_start,
                        cx.listener(Self::request_start),
                    )),
            )
    }

    // -----------------------------------------------------------------
    // Modals (WUE 12 flags, Checksums `#`, ISOHybrid, Confirm Erase)
    // -----------------------------------------------------------------

    fn render_wue_modal(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wue = &self.state.config.wue;
        let expert = self.state.config.advanced_drive.expert_mode;
        let user_fh = self.wue_username_focus.clone();
        let tz_fh = self.wue_timezone_focus.clone();
        let loc_fh = self.wue_locale_focus.clone();
        let kbd_fh = self.wue_keyboard_focus.clone();

        let mut body = div()
            .id("wue-modal-scroll")
            .flex_1()
            .max_h(px(480.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .pr_1();

        // 1
        body = body.child(checkbox_row(
            "wue-1-tpm",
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

        // 2
        body = body.child(checkbox_row(
            "wue-2-nro",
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

        // 3
        body = body.child(checkbox_row(
            "wue-3-local-user",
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
            let err = self.state.username_error();
            body = body.child(
                div()
                    .pl_4()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(text_input_box(
                        "wue-username-input",
                        &user_fh,
                        window,
                        &wue.local_username,
                        "Enter local username (not Administrator)",
                        err.is_some(),
                        cx.listener(Self::on_wue_username_key),
                    ))
                    .when_some(err, |d, msg| {
                        d.child(div().text_xs().text_color(theme::destructive()).child(msg))
                    }),
            );
        }

        // 4
        body = body.child(checkbox_row(
            "wue-4-regional",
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
                    .pl_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(text_input_box(
                        "wue-tz-input",
                        &tz_fh,
                        window,
                        wue.timezone_override.as_deref().unwrap_or(""),
                        "Optional Windows TimeZone override (e.g. W. Europe Standard Time)",
                        false,
                        cx.listener(Self::on_wue_timezone_key),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(text_input_box(
                                "wue-locale-input",
                                &loc_fh,
                                window,
                                wue.locale_override.as_deref().unwrap_or(""),
                                "Locale override (e.g. en-US)",
                                false,
                                cx.listener(Self::on_wue_locale_key),
                            ))
                            .child(text_input_box(
                                "wue-kbd-input",
                                &kbd_fh,
                                window,
                                wue.keyboard_override.as_deref().unwrap_or(""),
                                "Keyboard override (e.g. 0409:00000409)",
                                false,
                                cx.listener(Self::on_wue_keyboard_key),
                            )),
                    ),
            );
        }

        // 5 & 6
        body = body
            .child(checkbox_row(
                "wue-5-privacy",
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
            .child(checkbox_row(
                "wue-6-bitlocker",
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

        // 7
        body = body.child(checkbox_row(
            "wue-7-silent",
            "⚠ SILENTLY erase disk and install Windows",
            Some("Unattended GPT wipe of Disk 0 during Windows Setup"),
            wue.silent_install,
            true,
            cx.listener(|view: &mut Self, _, _, cx| {
                let next = !view.state.config.wue.silent_install;
                view.state.set_silent_install(next);
                cx.notify();
            }),
        ));
        if wue.silent_install {
            let mut warn_box = div()
                .ml_4()
                .p_3()
                .rounded_md()
                .bg(theme::faded(theme::destructive(), 0.08))
                .border_1()
                .border_color(theme::destructive())
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme::destructive())
                                .child(format!(
                                    "Install Image Edition Index: {}",
                                    wue.silent_edition_index
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .child(action_button(
                                    "idx-dec",
                                    "-",
                                    ButtonKind::Ghost,
                                    wue.silent_edition_index > 1,
                                    cx.listener(|view: &mut Self, _, _, cx| {
                                        view.state.adjust_silent_edition_index(-1);
                                        cx.notify();
                                    }),
                                ))
                                .child(action_button(
                                    "idx-inc",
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
            for (idx, label) in SILENT_ACK_LABELS.iter().enumerate() {
                let checked = self.state.silent_ack[idx];
                warn_box = warn_box.child(checkbox_row(
                    SharedString::new(format!("silent-ack-{idx}")),
                    *label,
                    None,
                    checked,
                    true,
                    cx.listener(move |view: &mut Self, _, _, cx| {
                        view.state.toggle_silent_ack(idx);
                        cx.notify();
                    }),
                ));
            }
            body = body.child(warn_box);
        }

        // 8, 9, 10, 11, 12
        body = body
            .child(checkbox_row(
                "wue-8-qol",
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
            .child(checkbox_row(
                "wue-9-ms2023",
                "Use 'Windows CA 2023' signed bootloaders (needs compatible PC)",
                None,
                wue.use_ms2023_bootloaders,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    let next = !view.state.config.wue.use_ms2023_bootloaders;
                    view.state.set_use_ms2023_bootloaders(next);
                    cx.notify();
                }),
            ))
            .child(checkbox_row(
                "wue-10-skusipolicy",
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
            .child(checkbox_row(
                "wue-11-offline-internal",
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
            .child(checkbox_row(
                "wue-12-s-mode",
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

        // Architecture + XML Preview section inside modal
        let mut arch_row = chip_row();
        for arch in [Architecture::Amd64, Architecture::Arm64, Architecture::X86] {
            let active = self.state.xml_arch == arch;
            arch_row = arch_row.child(chip(
                SharedString::new(format!("wue-arch-{arch:?}")),
                arch.xml_name(),
                active,
                true,
                theme::accent(),
                cx.listener(move |view: &mut Self, _, _, cx| {
                    view.state.xml_arch = arch;
                    cx.notify();
                }),
            ));
        }

        body = body
            .child(div().h(px(1.0)).bg(theme::border()))
            .child(labeled("XML target architecture", arch_row))
            .child(checkbox_row(
                "wue-xml-preview-toggle",
                "Inspect generated XML",
                Some(self.state.unattend_filename()),
                self.state.show_xml_preview,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.show_xml_preview = !view.state.show_xml_preview;
                    cx.notify();
                }),
            ));
        if self.state.show_xml_preview {
            body = body.child(
                div()
                    .id("wue-xml-code")
                    .max_h(px(200.0))
                    .overflow_y_scroll()
                    .p_3()
                    .rounded_md()
                    .bg(theme::canvas())
                    .border_1()
                    .border_color(theme::border())
                    .font_family("DejaVu Sans Mono")
                    .text_xs()
                    .text_color(theme::muted())
                    .child(self.state.preview_unattend_xml()),
            );
        }

        let ok_label = if self.state.wue_origin == WueOpenOrigin::StartWorkflow {
            "OK & Continue"
        } else {
            "OK"
        };
        let footer = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(action_button(
                "wue-export-xml",
                "Export XML…",
                ButtonKind::Ghost,
                wue.any_active() && self.state.wue_valid(),
                cx.listener(Self::export_xml),
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(action_button(
                        "wue-cancel",
                        "Cancel",
                        ButtonKind::Secondary,
                        true,
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.cancel_wue_modal();
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "wue-ok",
                        ok_label,
                        ButtonKind::Primary,
                        self.state.wue_valid(),
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.confirm_wue_modal();
                            cx.notify();
                        }),
                    )),
            );

        modal_shell(
            "wue-modal",
            px(660.0),
            theme::border(),
            "Windows User Experience",
            "Customize unattended Windows installation options (zero presets)",
            body,
            footer,
        )
    }

    fn render_checksums_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_2();
        if self.state.checksums_loading {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("Computing MD5, SHA-1, SHA-256 and SHA-512 in a single streaming pass…"),
            );
        } else if let Some(err) = &self.state.checksums_error {
            body = body.child(div().text_xs().text_color(theme::destructive()).child(err.clone()));
        } else if let Some(sums) = &self.state.checksums {
            for (alg, val) in [
                ("Size", format!("{} bytes ({})", sums.size_bytes, format_bytes(sums.size_bytes))),
                ("MD5", sums.md5.clone()),
                ("SHA-1", sums.sha1.clone()),
                ("SHA-256", sums.sha256.clone()),
                ("SHA-512", sums.sha512.clone()),
            ] {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded_md()
                        .bg(theme::canvas())
                        .border_1()
                        .border_color(theme::border())
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme::accent())
                                .child(alg),
                        )
                        .child(
                            div()
                                .font_family("DejaVu Sans Mono")
                                .text_xs()
                                .text_color(theme::text())
                                .child(val),
                        ),
                );
            }
        }

        let footer = div().flex().justify_end().child(action_button(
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
            "checksums-modal",
            px(600.0),
            theme::border(),
            "Image Checksums",
            "Single-pass MD5 / SHA-1 / SHA-256 / SHA-512 verification",
            body,
            footer,
        )
    }

    fn render_isohybrid_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.state.config.write_mode;
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text())
                    .child("The image you selected is an ISOHybrid image. You can write it either in ISO Image mode (copies files into a formatted filesystem, allowing WUE/persistence customization) or raw DD Image mode (sector-for-sector clone)."),
            )
            .child(checkbox_row(
                "mode-iso",
                WriteMode::IsoImage.display_name(),
                Some("Recommended for Windows customization and browsing files"),
                mode == WriteMode::IsoImage,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.set_write_mode(WriteMode::IsoImage);
                    cx.notify();
                }),
            ))
            .child(checkbox_row(
                "mode-dd",
                WriteMode::DdImage.display_name(),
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
            .gap_2()
            .child(action_button(
                "isohybrid-cancel",
                "Cancel",
                ButtonKind::Secondary,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.cancel_isohybrid_modal();
                    cx.notify();
                }),
            ))
            .child(action_button(
                "isohybrid-ok",
                "OK",
                ButtonKind::Primary,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.confirm_isohybrid_modal();
                    cx.notify();
                }),
            ));

        modal_shell(
            "isohybrid-modal",
            px(520.0),
            theme::border(),
            "ISOHybrid Image Detected",
            "Select the write mode to use",
            body,
            footer,
        )
    }

    fn render_confirm_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let dev = self.state.selected_device();
        let path = dev.map(|d| d.path.clone()).unwrap_or_default();
        let capacity = dev
            .map(|d| format_bytes(d.size_bytes))
            .unwrap_or_else(|| "unknown size".to_string());
        let model = dev
            .map(|d| format!("{} {}", d.vendor, d.model).trim().to_string())
            .unwrap_or_default();

        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_sm().text_color(theme::text()).child(format!(
                "ALL DATA on {} ({} {}) WILL BE DESTROYED.",
                path, capacity, model
            )))
            .child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(theme::canvas())
                    .border_1()
                    .border_color(theme::destructive())
                    .text_xs()
                    .text_color(theme::warning())
                    .child("This operation requires administrator authorization (pkexec) and cannot be undone."),
            );

        let footer = div()
            .flex()
            .justify_end()
            .gap_2()
            .child(action_button(
                "confirm-cancel",
                "Cancel",
                ButtonKind::Secondary,
                true,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.cancel_confirm();
                    cx.notify();
                }),
            ))
            .child(action_button(
                "confirm-erase",
                "Confirm Erase & Write",
                ButtonKind::Danger,
                true,
                cx.listener(Self::confirm_write),
            ));

        modal_shell(
            "confirm-modal",
            px(480.0),
            theme::destructive(),
            "Confirm Erase & Write",
            "Final check before writing to USB hardware",
            body,
            footer,
        )
    }
}

impl Render for RufixApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::canvas())
            .text_color(theme::text())
            .font_family("Inter")
            .child(self.render_header(cx))
            .child(
                div()
                    .id("rufix-main-scroll")
                    .flex_1()
                    .flex()
                    .gap_5()
                    .p_6()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(self.render_drive_properties(cx))
                            .child(self.render_format_options(window, cx)),
                    )
                    .child({
                        let mut right = div()
                            .w(px(390.0))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(self.render_summary_card(cx))
                            .child(self.render_plan_card());
                        if self.state.log_open {
                            right = right.child(self.render_log_card(cx));
                        }
                        right.child(self.render_footer(cx))
                    }),
            );

        if self.state.wue_modal_open {
            root = root.child(self.render_wue_modal(window, cx));
        }
        if self.state.checksums_modal_open {
            root = root.child(self.render_checksums_modal(cx));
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
// Reusable UI helpers
// ---------------------------------------------------------------------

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
            let ch = event.keystroke.key_char.as_deref()?;
            next.push_str(ch);
            Some(next)
        }
    }
}

fn text_input_box(
    id: impl Into<ElementId>,
    focus: &FocusHandle,
    window: &mut Window,
    value: &str,
    placeholder: &str,
    error: bool,
    on_key: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let focused = focus.is_focused(window);
    let fh = focus.clone();
    let display = if value.is_empty() && !focused {
        placeholder.to_string()
    } else if focused {
        format!("{value}▏")
    } else {
        value.to_string()
    };

    div()
        .id(id)
        .track_focus(focus)
        .on_key_down(on_key)
        .on_click(move |_, window, _| window.focus(&fh))
        .flex_1()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(theme::canvas())
        .border_1()
        .border_color(if error {
            theme::destructive()
        } else if focused {
            theme::accent()
        } else {
            theme::border()
        })
        .cursor(CursorStyle::IBeam)
        .text_xs()
        .text_color(if value.is_empty() && !focused {
            theme::muted()
        } else {
            theme::text()
        })
        .child(display)
}

#[derive(Clone, Copy)]
enum ButtonKind {
    Primary,
    Secondary,
    Danger,
    Ghost,
}

fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (bg, fg, border): (Hsla, Hsla, Hsla) = match kind {
        ButtonKind::Primary => (theme::accent(), theme::text(), theme::accent()),
        ButtonKind::Secondary => (theme::surface_secondary(), theme::text(), theme::border()),
        ButtonKind::Danger => (theme::destructive(), theme::text(), theme::destructive()),
        ButtonKind::Ghost => (theme::canvas(), theme::muted(), theme::border()),
    };
    let element = div()
        .id(id)
        .flex_none()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(border)
        .bg(if enabled {
            bg
        } else {
            theme::surface_secondary()
        })
        .text_xs()
        .text_color(if enabled { fg } else { theme::muted() })
        .child(label.into());
    if enabled {
        element
            .on_click(on_click)
            .cursor_pointer()
            .hover(|style| style.bg(bg.opacity(0.84)))
            .active(|style| style.opacity(0.8))
    } else {
        element
    }
}

fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    enabled: bool,
    color: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let base = div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(if active && enabled {
            color
        } else {
            theme::border()
        })
        .bg(if active && enabled {
            theme::faded(color, 0.16)
        } else {
            theme::surface_secondary()
        })
        .text_color(if !enabled {
            theme::muted()
        } else if active {
            color
        } else {
            theme::text()
        })
        .text_xs()
        .child(label.into());
    if enabled {
        base.cursor_pointer().on_click(on_click)
    } else {
        base.opacity(0.55)
    }
}

fn chip_row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn expander_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    expanded: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let prefix = if expanded { "▾ " } else { "▸ " };
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(theme::canvas())
        .border_1()
        .border_color(theme::border())
        .text_xs()
        .text_color(theme::muted())
        .cursor_pointer()
        .on_click(on_click)
        .child(format!("{prefix}{}", label.into()))
}

fn checkbox_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    sublabel: Option<&str>,
    checked: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let badge_color = if checked {
        theme::success()
    } else {
        theme::muted()
    };
    let mut row = div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(theme::surface_secondary())
        .border_1()
        .border_color(if checked && enabled {
            theme::faded(theme::accent(), 0.6)
        } else {
            theme::border()
        })
        .child({
            let mut col = div().flex_1().flex().flex_col().gap_1().child(
                div()
                    .text_xs()
                    .text_color(if enabled { theme::text() } else { theme::muted() })
                    .child(label.into()),
            );
            if let Some(sub) = sublabel {
                col = col.child(div().text_xs().text_color(theme::muted()).child(sub.to_string()));
            }
            col
        })
        .child(
            div()
                .flex_none()
                .px_2()
                .py_0p5()
                .rounded_md()
                .bg(theme::faded(badge_color, 0.16))
                .text_xs()
                .text_color(badge_color)
                .child(if checked { "✓" } else { " " }),
        );
    if enabled {
        row = row.cursor_pointer().on_click(on_click);
    } else {
        row = row.opacity(0.5);
    }
    row
}

fn path_override_row(
    id_prefix: &str,
    label: &str,
    value: String,
    has_value: bool,
    on_choose: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(theme::surface_secondary())
        .border_1()
        .border_color(theme::border())
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .child(div().text_xs().text_color(theme::text()).child(label.to_string()))
                .child(div().text_xs().text_color(theme::muted()).child(value)),
        )
        .child(
            div()
                .flex()
                .gap_1()
                .child(action_button(
                    SharedString::new(format!("{id_prefix}-choose")),
                    "Browse…",
                    ButtonKind::Ghost,
                    true,
                    on_choose,
                ))
                .when(has_value, |d| {
                    d.child(action_button(
                        SharedString::new(format!("{id_prefix}-clear")),
                        "Clear",
                        ButtonKind::Ghost,
                        true,
                        on_clear,
                    ))
                }),
        )
}

fn labeled(label: &str, control: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(theme::muted())
                .child(label.to_string()),
        )
        .child(control)
}

fn section_card(title: &str, subtitle: &str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded_lg()
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border())
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme::text())
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(subtitle.to_string()),
                ),
        )
}

fn modal_shell(
    id: impl Into<ElementId>,
    width: gpui::Pixels,
    border_color: Hsla,
    title: &str,
    subtitle: &str,
    body: impl IntoElement,
    footer: impl IntoElement,
) -> impl IntoElement {
    div()
        .id(id)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(theme::faded(gpui::black(), 0.72)),
        )
        .child(
            div()
                .w(width)
                .max_h(px(760.0))
                .p_6()
                .rounded_lg()
                .bg(theme::surface())
                .border_1()
                .border_color(border_color)
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme::text())
                                .child(title.to_string()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::muted())
                                .child(subtitle.to_string()),
                        ),
                )
                .child(body)
                .child(footer),
        )
}

fn iso_report_pills(report: &IsoReport) -> Vec<impl IntoElement> {
    let mut pills = vec![meta_pill(
        "iso-kind",
        SharedString::new_static(if report.is_windows_iso {
            "Windows ISO"
        } else if report.is_dd_only {
            "Raw DD Image"
        } else {
            "Bootable ISO"
        }),
        if report.is_windows_iso {
            theme::success()
        } else {
            theme::accent()
        },
    )];
    let boot = match (report.has_efi_boot, report.has_bios_boot) {
        (true, true) => "UEFI + BIOS",
        (true, false) => "UEFI",
        (false, true) => "BIOS",
        (false, false) => "Unclassified boot",
    };
    pills.push(meta_pill("iso-boot", SharedString::new_static(boot), theme::accent()));
    pills.push(meta_pill(
        "iso-arch",
        SharedString::new_static(report.detected_arch.xml_name()),
        theme::muted(),
    ));
    if report.is_isohybrid {
        pills.push(meta_pill(
            "iso-hybrid",
            SharedString::new_static("ISOHybrid"),
            theme::accent(),
        ));
    }
    if report.has_4gb_file {
        pills.push(meta_pill(
            "iso-4gb",
            SharedString::new_static(">4 GiB file"),
            theme::warning(),
        ));
    }
    pills.push(meta_pill(
        "iso-size",
        SharedString::new(format_bytes(report.size_bytes)),
        theme::muted(),
    ));
    pills
}

fn meta_pill(id: &'static str, label: SharedString, color: Hsla) -> impl IntoElement {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .bg(theme::faded(color, 0.12))
        .text_xs()
        .text_color(color)
        .child(label)
}

fn device_card(
    device: &BlockDevice,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let protected = device.has_system_mount || device.read_only;
    let accent = if protected {
        theme::destructive()
    } else if selected {
        theme::accent()
    } else {
        theme::border()
    };
    let model = format!("{} {}", device.vendor, device.model);
    let label_note = device
        .label
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!(" • [{s}]"))
        .unwrap_or_default();

    div()
        .id(SharedString::new(format!("device-{}", device.path)))
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_md()
        .bg(if selected {
            theme::faded(theme::accent(), 0.1)
        } else {
            theme::surface_secondary()
        })
        .border_1()
        .border_color(accent)
        .when(!protected, |this| this.cursor_pointer().on_click(on_click))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(if protected {
                            theme::muted()
                        } else {
                            theme::text()
                        })
                        .child(device.path.clone()),
                )
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .bg(theme::faded(accent, 0.14))
                        .text_xs()
                        .text_color(accent)
                        .child(if protected {
                            "PROTECTED"
                        } else if selected {
                            "SELECTED"
                        } else {
                            "READY"
                        }),
                ),
        )
        .child(
            div().text_xs().text_color(theme::muted()).child(format!(
                "{} • {} • {} ({}B sectors){}",
                if model.trim().is_empty() {
                    device.name.clone()
                } else {
                    model.trim().to_string()
                },
                format_bytes(device.size_bytes),
                device.transport,
                device.sector_size,
                label_note,
            )),
        )
}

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
    let env_override = std::env::var("RUFIX_CLI_BIN").ok();
    let current_exe = std::env::current_exe().ok();
    resolve_rufix_bin(env_override.as_deref(), current_exe.as_deref())
}

#[cfg(test)]
mod tests {
    use super::resolve_rufix_bin;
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
            resolve_rufix_bin(
                Some("   "),
                Some(Path::new("/usr/local/bin/rufix-gui")),
            ),
            "/usr/local/bin/rufix"
        );
        assert_eq!(resolve_rufix_bin(None, None), "rufix");
    }
}

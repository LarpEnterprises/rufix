//! GPUI view, layout and event wiring for the Rufix desktop app.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use gpui::{
    actions, div, prelude::*, px, size, App, Application, Bounds, ClickEvent, Context, CursorStyle,
    ElementId, FocusHandle, Hsla, KeyDownEvent, PathPromptOptions, Render, SharedString, Window,
    WindowBounds, WindowOptions,
};
use rufix::devices::{format_bytes, list_devices, BlockDevice};
use rufix::iso::{PartitionScheme, TargetFilesystem};
use rufix::profile::{DebloatLevel, DiskMode, PrivacyLevel};
use rufix::unattend::generate_unattend_xml;

use crate::state::AppState;
use crate::theme;

actions!(rufix_gui, [Quit]);

/// The single root view. All state transitions live in [`AppState`]; this view
/// only renders them and forwards user events.
pub struct RufixApp {
    state: AppState,
    username_focus: FocusHandle,
    volume_focus: FocusHandle,
}

impl RufixApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: AppState::new(),
            username_focus: cx.focus_handle(),
            volume_focus: cx.focus_handle(),
        }
    }

    /// Programmatic entry point used by `main.rs`.
    pub fn run() {
        Application::new().run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1180.0), px(820.0)), cx);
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
    // Event handlers
    // -----------------------------------------------------------------

    fn choose_iso(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a Windows ISO".into()),
        });
        cx.spawn(async move |this, cx| match receiver.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let report = cx
                        .background_spawn(async move { rufix::iso::inspect_iso(&path, false) })
                        .await;
                    this.update(cx, |view, cx| {
                        match report {
                            Ok(report) => view.state.apply_iso_report(report),
                            Err(error) => {
                                view.state.set_iso_error(format!("{error:#}"));
                            }
                        }
                        cx.notify();
                    })
                    .ok();
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                this.update(cx, |view, cx| {
                    view.state
                        .push_log(format!("ISO inspection picker error: {error}"));
                    view.state.status_message =
                        "File picker error — see log for details.".to_string();
                    cx.notify();
                })
                .ok();
            }
            Err(error) => {
                this.update(cx, |view, cx| {
                    view.state
                        .push_log(format!("File picker unavailable: {error}"));
                    view.state.status_message =
                        "File picker unavailable — see log for details.".to_string();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn refresh_devices(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let include_fixed = self.state.show_fixed_drives;
        self.state.status_message = "Scanning drives…".to_string();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let devices = cx
                .background_spawn(async move { list_devices(include_fixed) })
                .await;
            this.update(cx, |view, cx| {
                match devices {
                    Ok(devices) => view.state.refresh_devices(devices),
                    Err(error) => {
                        view.state.status_message = "Could not list block devices.".to_string();
                        view.state.push_log(format!("lsblk error: {error:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn export_xml(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let xml = generate_unattend_xml(&self.state.profile);
        let filename = self.state.profile.xml_filename().to_string();
        let receiver = cx.prompt_for_new_path(&home_dir(), Some(&filename));
        cx.spawn(async move |this, cx| {
            let target = match receiver.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) | Ok(Err(_)) | Err(_) => home_dir().join(&filename),
            };
            let result = std::fs::write(&target, xml.as_bytes());
            this.update(cx, |view, cx| {
                match result {
                    Ok(()) => {
                        view.state.status_message = format!(
                            "Exported {}",
                            target.file_name().unwrap_or_default().to_string_lossy()
                        );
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

    fn dry_run(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.log_dry_run();
        cx.notify();
    }

    fn request_start(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.state.open_confirm() {
            cx.notify();
        }
    }

    fn cancel_confirm(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.cancel_confirm();
        cx.notify();
    }

    fn confirm_write(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.confirm_write() {
            return;
        }
        let Some(args) = self.state.write_command_args(&rufix_bin()) else {
            self.state
                .finish_write("Cannot build write command — check source and target.");
            cx.notify();
            return;
        };
        self.state.status_message = "Launching privileged writer…".to_string();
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
                    Ok(output) if output.status.success() => {
                        view.state.finish_write("Write completed successfully.");
                    }
                    Ok(output) => {
                        let detail = String::from_utf8_lossy(&output.stderr);
                        let detail = detail.trim();
                        view.state.finish_write(if detail.is_empty() {
                            format!("Writer exited with {}", output.status)
                        } else {
                            format!("Write failed: {detail}")
                        });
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

    fn on_username_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return;
        }
        let mut username = self.state.username().to_string();
        match event.keystroke.key.as_str() {
            "backspace" => {
                username.pop();
            }
            "delete" => username.clear(),
            _ => {
                if let Some(ch) = event.keystroke.key_char.as_deref() {
                    username.push_str(ch);
                } else {
                    return;
                }
            }
        }
        self.state.set_username(&username);
        cx.notify();
    }

    fn on_volume_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return;
        }
        let mut label = self.state.volume_label.clone();
        match event.keystroke.key.as_str() {
            "backspace" => {
                label.pop();
            }
            "delete" => label.clear(),
            _ => {
                if let Some(ch) = event.keystroke.key_char.as_deref() {
                    label.push_str(ch);
                } else {
                    return;
                }
            }
        }
        self.state.set_volume_label(&label);
        cx.notify();
    }

    fn edit_username(&mut self, _: &ClickEvent, window: &mut Window, _cx: &mut Context<Self>) {
        window.focus(&self.username_focus);
    }

    fn cycle_username(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.cycle_username();
        cx.notify();
    }

    fn cycle_volume_label(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.cycle_volume_label();
        cx.notify();
    }

    fn toggle_advanced(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.toggle_advanced_mode();
        cx.notify();
    }

    fn preset_clicked(&mut self, name: &'static str, cx: &mut Context<Self>) {
        self.state.select_preset(name);
        cx.notify();
    }

    // -----------------------------------------------------------------
    // Render
    // -----------------------------------------------------------------

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let advanced = self.state.advanced_mode;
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
                            .text_xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme::text())
                            .child("Rufix"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::muted())
                            .child("Bootable Windows USB, made simple."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(segment(
                        "mode-simple",
                        "Simple",
                        !advanced,
                        theme::accent(),
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.set_advanced_mode(false);
                            cx.notify();
                        }),
                    ))
                    .child(segment(
                        "mode-advanced",
                        "Advanced",
                        advanced,
                        theme::accent(),
                        cx.listener(Self::toggle_advanced),
                    ))
                    .child(action_button(
                        "export-xml",
                        "Export XML",
                        ButtonKind::Secondary,
                        true,
                        cx.listener(Self::export_xml),
                    )),
            )
    }

    fn render_source_step(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut card = section_card("1. Source", "Windows installation image");
        card = card.child(action_button(
            "choose-iso",
            if self.state.iso_path.is_some() {
                "Change ISO…"
            } else {
                "Choose ISO…"
            },
            ButtonKind::Secondary,
            true,
            cx.listener(Self::choose_iso),
        ));

        match &self.state.iso_path {
            Some(path) => {
                card = card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded_md()
                        .bg(theme::canvas())
                        .border_1()
                        .border_color(theme::border())
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme::text())
                                .child(path.to_string_lossy().into_owned()),
                        )
                        .children(report_pills(self.state.iso_report.as_ref())),
                );
                if let Some(error) = &self.state.iso_error {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(theme::destructive())
                            .child(format!("Inspection failed: {error}")),
                    );
                }
            }
            None => {
                card = card.child(div().text_xs().text_color(theme::muted()).child(
                    "Choose a .iso or .img file. Layout defaults are detected automatically.",
                ));
            }
        }
        card
    }

    fn render_target_step(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut card = section_card("2. Target Drive", "Only safe, removable drives by default");
        card = card.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(format!("{} drive(s) found", self.state.devices.len())),
                )
                .child(action_button(
                    "refresh-devices",
                    "Refresh",
                    ButtonKind::Ghost,
                    true,
                    cx.listener(Self::refresh_devices),
                )),
        );

        if self.state.devices.is_empty() {
            card = card.child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(theme::canvas())
                    .border_1()
                    .border_dashed()
                    .border_color(theme::border())
                    .text_xs()
                    .text_color(theme::muted())
                    .child("No removable drives detected. Plug in a USB drive and press Refresh."),
            );
        }

        for device in &self.state.devices {
            card = card.child(device_card(
                device,
                self.state.selected_device_path.as_deref() == Some(device.path.as_str()),
                cx.listener({
                    let path = device.path.clone();
                    move |view: &mut Self, _, _, cx| {
                        view.state.select_device(&path);
                        cx.notify();
                    }
                }),
            ));
        }

        if self.state.advanced_mode {
            card = card
                .child(div().h(px(1.0)).bg(theme::border()))
                .child(labeled("Partition scheme", {
                    let mut row = chip_row();
                    for scheme in [PartitionScheme::Gpt, PartitionScheme::Mbr] {
                        let label = format!("{scheme:?}");
                        let id = SharedString::new(format!("scheme-{label}"));
                        let active = self.state.scheme == scheme;
                        row = row.child(chip(
                            id,
                            label,
                            active,
                            theme::accent(),
                            cx.listener(move |view: &mut Self, _, _, cx| {
                                view.state.set_scheme(scheme);
                                cx.notify();
                            }),
                        ));
                    }
                    row
                }))
                .child(labeled("Filesystem", {
                    let mut row = chip_row();
                    for fs in [
                        TargetFilesystem::Fat32,
                        TargetFilesystem::Ntfs,
                        TargetFilesystem::Exfat,
                        TargetFilesystem::Ext4,
                    ] {
                        let label = format!("{fs:?}");
                        let id = SharedString::new(format!("fs-{label}"));
                        let active = self.state.filesystem == fs;
                        row = row.child(chip(
                            id,
                            label,
                            active,
                            theme::accent(),
                            cx.listener(move |view: &mut Self, _, _, cx| {
                                view.state.set_filesystem(fs);
                                cx.notify();
                            }),
                        ));
                    }
                    row
                }))
                .child(toggle(
                    "uefi-ntfs",
                    "UEFI:NTFS boot partition",
                    self.state.use_uefi_ntfs,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let value = !view.state.use_uefi_ntfs;
                        view.state.set_use_uefi_ntfs(value);
                        cx.notify();
                    }),
                ))
                .child(toggle(
                    "dd-mode",
                    "DD Mode (raw image stream)",
                    self.state.dd_mode,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let value = !view.state.dd_mode;
                        view.state.set_dd_mode(value);
                        cx.notify();
                    }),
                ))
                .child(toggle(
                    "fixed-drives",
                    "Show fixed drives (PROTECTED)",
                    self.state.show_fixed_drives,
                    cx.listener(|view: &mut Self, _, _, cx| {
                        let value = !view.state.show_fixed_drives;
                        view.state.set_show_fixed_drives(value);
                        cx.notify();
                    }),
                ));
        }
        card
    }

    fn render_presets_step(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut card = section_card("3. Make It Yours", "Pick a starting point, then fine-tune");
        let preset_labels = [
            ("just-works", "Just works"),
            ("clean-private", "Clean & private"),
            ("gaming-rig", "Gaming rig"),
            ("virtual-machine", "Virtual machine"),
            ("hands-off", "Hands-off"),
        ];
        let mut row = chip_row();
        for (name, label) in preset_labels {
            let active = self.state.profile.name == name;
            let id = SharedString::new(format!("preset-{name}"));
            row = row.child(chip(
                id,
                label,
                active,
                theme::accent(),
                cx.listener(move |view: &mut Self, _, _, cx| {
                    view.preset_clicked(name, cx);
                }),
            ));
        }
        card = card.child(labeled("Presets", row));

        card = card
            .child(labeled(
                "Cleanliness",
                chip_row()
                    .child(segment(
                        "clean-stock",
                        "Stock",
                        self.state.profile.debloat == DebloatLevel::Stock,
                        theme::accent(),
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.set_cleanliness(DebloatLevel::Stock);
                            cx.notify();
                        }),
                    ))
                    .child(segment(
                        "clean-debloated",
                        "Debloated",
                        self.state.profile.debloat == DebloatLevel::Debloated,
                        theme::accent(),
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.set_cleanliness(DebloatLevel::Debloated);
                            cx.notify();
                        }),
                    ))
                    .child(segment(
                        "clean-minimal",
                        "Minimal",
                        self.state.profile.debloat == DebloatLevel::Minimal,
                        theme::accent(),
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.set_cleanliness(DebloatLevel::Minimal);
                            cx.notify();
                        }),
                    )),
            ))
            .child(labeled(
                "Privacy",
                chip_row()
                    .child(segment(
                        "privacy-default",
                        "Default",
                        self.state.profile.privacy == PrivacyLevel::Default,
                        theme::accent(),
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.set_privacy(PrivacyLevel::Default);
                            cx.notify();
                        }),
                    ))
                    .child(segment(
                        "privacy-strict",
                        "Strict",
                        self.state.profile.privacy == PrivacyLevel::Strict,
                        theme::accent(),
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.set_privacy(PrivacyLevel::Strict);
                            cx.notify();
                        }),
                    )),
            ))
            .child(labeled(
                "Disk mode",
                chip_row()
                    .child(segment(
                        "disk-interactive",
                        "Interactive",
                        self.state.profile.disk_mode == DiskMode::Interactive,
                        theme::accent(),
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.set_disk_mode(DiskMode::Interactive);
                            cx.notify();
                        }),
                    ))
                    .child(segment(
                        "disk-auto-wipe",
                        "Auto-wipe Disk 0",
                        self.state.profile.disk_mode == DiskMode::AutoWipeGpt,
                        theme::destructive(),
                        cx.listener(|view: &mut Self, _, _, cx| {
                            view.state.set_disk_mode(DiskMode::AutoWipeGpt);
                            cx.notify();
                        }),
                    )),
            ));

        let focused = self.username_focus.is_focused(window);
        let volume_focused = self.volume_focus.is_focused(window);
        card = card.child(labeled(
            "Local account",
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("username-input")
                        .track_focus(&self.username_focus)
                        .key_context("UsernameInput")
                        .on_key_down(cx.listener(Self::on_username_key))
                        .on_click(cx.listener(Self::edit_username))
                        .flex_1()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(theme::canvas())
                        .border_1()
                        .border_color(if focused {
                            theme::accent()
                        } else {
                            theme::border()
                        })
                        .cursor(CursorStyle::IBeam)
                        .text_sm()
                        .text_color(theme::text())
                        .child(format!("{}▏", self.state.username())),
                )
                .child(action_button(
                    "cycle-username",
                    "Cycle",
                    ButtonKind::Ghost,
                    true,
                    cx.listener(Self::cycle_username),
                )),
        ));

        card = card.child(labeled(
            "Volume label",
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("volume-label-input")
                        .track_focus(&self.volume_focus)
                        .key_context("VolumeInput")
                        .on_key_down(cx.listener(Self::on_volume_key))
                        .flex_1()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(theme::canvas())
                        .border_1()
                        .border_color(if volume_focused {
                            theme::accent()
                        } else {
                            theme::border()
                        })
                        .cursor(CursorStyle::IBeam)
                        .text_sm()
                        .text_color(theme::text())
                        .child(format!("{}▏", self.state.volume_label)),
                )
                .child(action_button(
                    "cycle-volume",
                    "Cycle",
                    ButtonKind::Ghost,
                    true,
                    cx.listener(Self::cycle_volume_label),
                )),
        ));

        card = card
            .child(toggle(
                "auto-logon",
                "Auto-logon",
                self.state.auto_logon(),
                cx.listener(|view: &mut Self, _, _, cx| {
                    let value = !view.state.auto_logon();
                    view.state.set_auto_logon(value);
                    cx.notify();
                }),
            ))
            .child(toggle(
                "safe-filename",
                "Safe filename (notautounattend.xml)",
                self.state.safe_filename(),
                cx.listener(|view: &mut Self, _, _, cx| {
                    let value = !view.state.safe_filename();
                    view.state.set_safe_filename(value);
                    cx.notify();
                }),
            ));

        if self.state.advanced_mode {
            let bypass_keys: [(&str, &str); 6] = [
                ("tpm", "TPM 2.0"),
                ("secure_boot", "Secure Boot"),
                ("ram", "RAM"),
                ("cpu", "CPU"),
                ("nro", "BypassNRO"),
                ("bitlocker", "Disable BitLocker"),
            ];
            let tweak_keys: [(&str, &str); 3] = [
                ("fast_startup", "Fast Startup off"),
                ("widgets_copilot", "Widgets & Copilot off"),
                ("core_isolation", "Core Isolation off"),
            ];
            card = card
                .child(div().h(px(1.0)).bg(theme::border()))
                .child(subheading("Windows 11 bypasses"));
            for (key, label) in bypass_keys {
                let active = self.state.bypass(key);
                card = card.child(toggle(
                    SharedString::new(format!("bypass-{key}")),
                    label,
                    active,
                    cx.listener(move |view: &mut Self, _, _, cx| {
                        view.state.set_bypass(key, !view.state.bypass(key));
                        cx.notify();
                    }),
                ));
            }
            card = card.child(subheading("System tweaks"));
            for (key, label) in tweak_keys {
                let active = self.state.tweak(key);
                card = card.child(toggle(
                    SharedString::new(format!("tweak-{key}")),
                    label,
                    active,
                    cx.listener(move |view: &mut Self, _, _, cx| {
                        view.state.set_tweak(key, !view.state.tweak(key));
                        cx.notify();
                    }),
                ));
            }
            card = card.child(toggle(
                "xml-preview",
                "Inspect XML",
                self.state.show_xml_preview,
                cx.listener(|view: &mut Self, _, _, cx| {
                    view.state.toggle_show_xml_preview();
                    cx.notify();
                }),
            ));
            if self.state.show_xml_preview {
                card = card.child(
                    div()
                        .id("xml-preview-scroll")
                        .max_h(px(280.0))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded_md()
                        .bg(theme::canvas())
                        .border_1()
                        .border_color(theme::border())
                        .font_family("DejaVu Sans Mono")
                        .text_xs()
                        .text_color(theme::muted())
                        .child(generate_unattend_xml(&self.state.profile)),
                );
            }
        }
        card
    }

    fn render_review_card(&self) -> impl IntoElement {
        let mut card = section_card("Plain-English Review", "What will actually happen");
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
        let mut card = section_card("Disk Write Plan", "Rufus-style ordered steps");
        let steps = self.state.write_steps();
        if steps.is_empty() {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("Choose an ISO and a target drive to see the plan."),
            );
        }
        for (i, step) in steps.iter().enumerate() {
            card = card.child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex_none()
                            .w(px(18.0))
                            .text_color(theme::accent())
                            .child(format!("{}.", i + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme::text())
                                    .child(step.title.clone()),
                            )
                            .child(div().text_color(theme::muted()).child(step.detail.clone())),
                    ),
            );
        }
        card
    }

    fn render_activity_card(&self) -> impl IntoElement {
        let mut card = section_card("Activity / Log", "Live status");
        card = card.child(
            div()
                .p_2()
                .rounded_md()
                .bg(theme::canvas())
                .border_1()
                .border_color(theme::border())
                .text_xs()
                .text_color(if self.state.is_running {
                    theme::warning()
                } else {
                    theme::text()
                })
                .child(self.state.status_message.clone()),
        );
        let mut log = div()
            .id("activity-log-scroll")
            .flex_1()
            .min_h(px(80.0))
            .max_h(px(180.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if self.state.logs.is_empty() {
            log = log.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("Nothing yet — choose an ISO to get started."),
            );
        }
        for line in &self.state.logs {
            log = log.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(line.clone()),
            );
        }
        card.child(log)
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_start = self.state.can_start();
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .pt_4()
            .border_t_1()
            .border_color(theme::border())
            .child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(if can_start {
                        "Ready. Confirmation required before writing."
                    } else {
                        "Choose an ISO and a safe USB drive to enable Start."
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(action_button(
                        "dry-run",
                        "Dry-Run",
                        ButtonKind::Secondary,
                        true,
                        cx.listener(Self::dry_run),
                    ))
                    .child(action_button(
                        "start",
                        if self.state.is_running {
                            "Writing…"
                        } else {
                            "Start"
                        },
                        ButtonKind::Primary,
                        can_start,
                        cx.listener(Self::request_start),
                    )),
            )
    }

    fn render_confirm_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let device = self.state.selected_device();
        let path = device.map(|d| d.path.clone()).unwrap_or_default();
        let capacity = device
            .map(|d| format_bytes(d.size_bytes))
            .unwrap_or_else(|| "unknown capacity".to_string());

        div()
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
                    .w(px(470.0))
                    .p_6()
                    .rounded_lg()
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::destructive())
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme::destructive())
                            .child("Confirm Erase & Write"),
                    )
                    .child(div().text_sm().text_color(theme::text()).child(format!(
                        "This will ERASE everything on {path} ({capacity})."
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
                            .child(
                                "This cannot be undone. Check the drive path before continuing.",
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(action_button(
                                "confirm-cancel",
                                "Cancel",
                                ButtonKind::Secondary,
                                true,
                                cx.listener(Self::cancel_confirm),
                            ))
                            .child(action_button(
                                "confirm-erase",
                                "Confirm Erase & Write",
                                ButtonKind::Danger,
                                true,
                                cx.listener(Self::confirm_write),
                            )),
                    ),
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
                            .child(self.render_source_step(cx))
                            .child(self.render_target_step(cx))
                            .child(self.render_presets_step(window, cx)),
                    )
                    .child(
                        div()
                            .w(px(370.0))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(self.render_review_card())
                            .child(self.render_plan_card())
                            .child(self.render_activity_card())
                            .child(self.render_footer(cx)),
                    ),
            );
        if self.state.confirm_modal_open {
            root = root.child(self.render_confirm_modal(cx));
        }
        root
    }
}

impl gpui::Focusable for RufixApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.username_focus.clone()
    }
}

// ---------------------------------------------------------------------
// Small presentational helpers
// ---------------------------------------------------------------------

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
        .text_sm()
        .text_color(if enabled { fg } else { theme::muted() })
        .child(label.into());
    if enabled {
        element
            .on_click(on_click)
            .cursor_pointer()
            .hover(|style| style.bg(bg.opacity(0.82)))
            .active(|style| style.opacity(0.8))
    } else {
        element
    }
}

fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    color: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(if active { color } else { theme::border() })
        .bg(if active {
            theme::faded(color, 0.16)
        } else {
            theme::surface_secondary()
        })
        .text_color(if active { color } else { theme::muted() })
        .text_xs()
        .cursor_pointer()
        .on_click(on_click)
        .child(label.into())
}

fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    color: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    segment(id, label, active, color, on_click)
}

fn chip_row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn toggle(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let color = if active {
        theme::success()
    } else {
        theme::muted()
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(theme::surface_secondary())
        .border_1()
        .border_color(theme::border())
        .text_xs()
        .cursor_pointer()
        .on_click(on_click)
        .child(div().text_color(theme::text()).child(label.into()))
        .child(
            div()
                .px_2()
                .py_0p5()
                .rounded_md()
                .bg(theme::faded(color, 0.16))
                .text_color(color)
                .child(if active { "On" } else { "Off" }),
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

fn subheading(label: &str) -> impl IntoElement {
    div()
        .mt_1()
        .text_xs()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(theme::accent())
        .child(label.to_string())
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

fn report_pills(report: Option<&rufix::iso::IsoReport>) -> Vec<impl IntoElement> {
    let Some(report) = report else {
        return Vec::new();
    };
    let mut pills = vec![meta_pill(
        "iso-kind",
        SharedString::new_static(if report.is_windows_iso {
            "Windows ISO"
        } else {
            "Not a Windows ISO"
        }),
        if report.is_windows_iso {
            theme::success()
        } else {
            theme::warning()
        },
    )];
    let boot = match (report.has_efi_boot, report.has_bios_boot) {
        (true, true) => "UEFI + BIOS",
        (true, false) => "UEFI",
        (false, true) => "BIOS",
        (false, false) => "boot unknown",
    };
    pills.push(meta_pill(
        "iso-boot",
        SharedString::new_static(boot),
        theme::accent(),
    ));
    if report.has_file_over_4gb {
        pills.push(meta_pill(
            "iso-4gb",
            SharedString::new_static(">4 GiB file"),
            theme::warning(),
        ));
    }
    pills.push(meta_pill(
        "iso-layout",
        SharedString::new(format!(
            "{:?} / {:?}",
            report.recommended_scheme, report.recommended_fs
        )),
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
    let label = format!("{} {}", device.vendor, device.model);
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
                        .py_1()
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
        .child(div().text_xs().text_color(theme::muted()).child(format!(
            "{} • {} • {}",
            if label.trim().is_empty() {
                device.name.clone()
            } else {
                label.trim().to_string()
            },
            format_bytes(device.size_bytes),
            device.transport,
        )))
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

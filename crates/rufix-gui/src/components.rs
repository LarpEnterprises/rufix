//! Reusable Win32-style primitives for the light-grey Rufix UI.
//!
//! Controls are flat surfaces with crisp 1–2px bevels: light on the top/left,
//! dark on the bottom/right. There is no rounding, no colour accent and red is
//! reserved for destructive actions.

use gpui::{
    div, prelude::*, px, transparent_black, App, ClickEvent, Div, ElementId, FontWeight, Hsla,
    MouseButton, SharedString, Window, WindowControlArea,
};
use rufix::devices::{format_bytes, BlockDevice};

use crate::i18n::tr;
use crate::theme;

/// Raised (button) or sunken (well) bevel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Bevel {
    Raised,
    Sunken,
}

/// The four button roles. Primary is the black default button; Danger is the
/// only red surface.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

fn h_edge(color: Hsla, offset: f32, top: bool) -> Div {
    let edge = div()
        .absolute()
        .left(px(offset))
        .right(px(offset))
        .h(px(1.0))
        .bg(color);
    if top {
        edge.top(px(offset))
    } else {
        edge.bottom(px(offset))
    }
}

fn v_edge(color: Hsla, offset: f32, left: bool) -> Div {
    let edge = div()
        .absolute()
        .top(px(offset))
        .bottom(px(offset))
        .w(px(1.0))
        .bg(color);
    if left {
        edge.left(px(offset))
    } else {
        edge.right(px(offset))
    }
}

/// Wrap `inner` in a Win32 bevel. `thickness` is 1 or 2 pixels.
///
/// The bevel is drawn with absolutely positioned lines so it never changes the
/// layout box; the inner element is inset by the same thickness.
pub fn beveled(inner: impl IntoElement, bevel: Bevel, thickness: f32) -> Div {
    let wrapper = div().relative().p(px(thickness)).child(inner);
    apply_bevel(wrapper, bevel, thickness)
}

/// Draw a bevel around an existing element. Absolute lines keep the layout box
/// unchanged, and children added by the caller stay inside the frame.
pub fn apply_bevel(element: Div, bevel: Bevel, thickness: f32) -> Div {
    let (outer_tl, outer_br, inner_tl, inner_br) = match bevel {
        Bevel::Raised => (
            theme::highlight(),
            theme::dark(),
            theme::light(),
            theme::shadow(),
        ),
        Bevel::Sunken => (
            theme::shadow(),
            theme::highlight(),
            theme::dark(),
            theme::light(),
        ),
    };

    let mut element = element.relative();
    element = element
        .child(h_edge(outer_tl, 0.0, true))
        .child(v_edge(outer_tl, 0.0, true))
        .child(h_edge(outer_br, 0.0, false))
        .child(v_edge(outer_br, 0.0, false));

    if thickness >= 2.0 {
        element = element
            .child(h_edge(inner_tl, 1.0, true))
            .child(v_edge(inner_tl, 1.0, true))
            .child(h_edge(inner_br, 1.0, false))
            .child(v_edge(inner_br, 1.0, false));
    }

    element
}

/// A flat 32px button. Primary is the black default button, Secondary is a
/// raised grey button, Ghost has no frame and Danger is red.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let label = tr(label);
    let (bg, fg, hover_bg) = match kind {
        ButtonKind::Primary => (theme::text(), theme::inverse(), theme::primary_hover()),
        ButtonKind::Secondary => (theme::canvas(), theme::text(), theme::hover()),
        ButtonKind::Ghost => (theme::canvas(), theme::muted(), theme::hover()),
        ButtonKind::Danger => (theme::danger(), theme::inverse(), theme::danger_hover()),
    };
    let fg = if enabled { fg } else { theme::muted() };

    let label = div().min_w_0().truncate().child(label);

    let content = div()
        .h_full()
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .font_family(theme::FONT_SANS)
        .text_size(px(theme::TEXT_BODY))
        .line_height(px(16.0))
        .text_color(fg)
        .child(label);

    let base = if kind == ButtonKind::Ghost {
        div()
            .h(px(theme::CONTROL_H))
            .px(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(bg)
            .child(content)
    } else {
        beveled(content, Bevel::Raised, 2.0).h(px(theme::CONTROL_H))
    };

    let element = base.id(id).flex_none();

    if enabled {
        element
            .bg(bg)
            .cursor_pointer()
            .hover(move |style| style.bg(hover_bg))
            .active(|style| style.opacity(0.88))
            .on_click(on_click)
    } else {
        element
            .bg(theme::canvas())
            .text_color(theme::muted())
            .opacity(0.75)
    }
}

/// Caption button role in the client-side top bar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WindowControlKind {
    Minimize,
    Close,
}

/// A square 28px Win32-beveled caption button (minimize or close).
///
/// Stops left-button `MouseDownEvent` propagation so clicks inside the button
/// never trigger the parent top bar's interactive window drag.
pub fn window_control_button(
    id: impl Into<ElementId>,
    kind: WindowControlKind,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let (glyph, area) = match kind {
        WindowControlKind::Minimize => (
            div()
                .w(px(10.0))
                .h(px(10.0))
                .flex()
                .items_end()
                .justify_center()
                .pb(px(1.0))
                .child(div().w(px(9.0)).h(px(2.0)).bg(theme::text())),
            WindowControlArea::Min,
        ),
        WindowControlKind::Close => (
            div()
                .flex()
                .items_center()
                .justify_center()
                .font_family(theme::FONT_SANS)
                .font_weight(FontWeight::BOLD)
                .text_size(px(14.0))
                .line_height(px(14.0))
                .child("×"),
            WindowControlArea::Close,
        ),
    };

    let content = div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(glyph);

    beveled(content, Bevel::Raised, 2.0)
        .size(px(theme::SEGMENT_H))
        .id(id)
        .flex_none()
        .bg(theme::canvas())
        .text_color(theme::text())
        .cursor_pointer()
        .window_control_area(area)
        .hover(|style| style.bg(theme::hover()))
        .active(|style| style.bg(theme::pressed()))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
}

/// An exclusive choice control. Active is a pressed (sunken) button.
pub fn segmented(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = tr(label);
    let content = div()
        .h_full()
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .font_family(theme::FONT_SANS)
        .text_size(px(theme::TEXT_BODY))
        .line_height(px(14.0))
        .text_color(theme::text())
        .child(div().min_w_0().truncate().child(label));

    let element = beveled(
        content,
        if active { Bevel::Sunken } else { Bevel::Raised },
        2.0,
    )
    .h(px(theme::SEGMENT_H))
    .id(id)
    .flex_none()
    .bg(if active {
        theme::pressed()
    } else {
        theme::canvas()
    })
    .cursor_pointer()
    .on_click(on_click);

    if active {
        element
    } else {
        element.hover(|style| style.bg(theme::hover()))
    }
}

/// A full-width toggle row. The whole row is the hit target; the beveled box
/// on the right carries the state.
pub fn check_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = tr(label);
    let mut box_inner = div()
        .size(px(11.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(if checked {
            theme::text()
        } else {
            theme::white()
        })
        .font_family(theme::FONT_MONO)
        .font_weight(FontWeight::BOLD)
        .text_size(px(9.0))
        .line_height(px(9.0))
        .text_color(theme::inverse());
    if checked {
        box_inner = box_inner.child("x");
    }
    let checkbox = beveled(box_inner, Bevel::Sunken, 1.0);

    div()
        .id(id)
        .w_full()
        .h(px(theme::ROW_H))
        .flex()
        .items_center()
        .justify_between()
        .px(px(10.0))
        .border_b_1()
        .border_color(theme::rule())
        .text_size(px(theme::TEXT_BODY))
        .line_height(px(16.0))
        .font_family(theme::FONT_SANS)
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .on_click(on_click)
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(
            div()
                .flex_none()
                .size(px(13.0))
                .flex()
                .items_center()
                .justify_center()
                .child(checkbox),
        )
}

/// A section header followed by a hairline rule.
pub fn section_header(title: &str) -> impl IntoElement {
    let title = tr(title.to_string());
    div()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .flex_none()
                .font_family(theme::FONT_MONO)
                .text_size(px(theme::TEXT_LABEL))
                .line_height(px(14.0))
                .font_weight(FontWeight::BOLD)
                .text_color(theme::muted())
                .child(title.to_uppercase()),
        )
        .child(div().flex_1().h(px(1.0)).bg(theme::rule()))
}

/// A label/value line. The label column is fixed; the value truncates.
pub fn kv_row(label: &str, value: impl Into<SharedString>, mono: bool) -> impl IntoElement {
    let label = tr(label.to_string());
    div()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .py(px(theme::SPACE_1))
        .child(
            div()
                .flex_none()
                .w(px(theme::LABEL_W))
                .font_family(theme::FONT_SANS)
                .text_size(px(theme::TEXT_LABEL))
                .line_height(px(14.0))
                .text_color(theme::muted())
                .child(label.to_uppercase()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::TEXT_BODY))
                .line_height(px(16.0))
                .text_color(theme::text())
                .when(mono, |this| this.font_family(theme::FONT_MONO))
                .child(value.into()),
        )
}

/// One selectable drive. A 2px state bar marks the selection (white on black)
/// or the protection (red); protected rows never react to clicks.
pub fn device_row(
    device: &BlockDevice,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let protected = device.has_system_mount || device.read_only;

    let background = if selected {
        theme::selected_bg()
    } else {
        transparent_black()
    };
    let state_bar = if protected {
        theme::danger()
    } else if selected {
        theme::selected_text()
    } else {
        transparent_black()
    };
    let name_color = if selected {
        theme::selected_text()
    } else if protected {
        theme::danger()
    } else {
        theme::text()
    };
    let meta_color = if selected {
        theme::faded(theme::selected_text(), 0.72)
    } else {
        theme::muted()
    };
    let (status, status_color) = if protected {
        ("IN USE", theme::danger())
    } else if selected {
        ("SELECTED", theme::selected_text())
    } else {
        ("READY", theme::muted())
    };

    let vendor_model = format!("{} {}", device.vendor, device.model);
    let vendor_model = vendor_model.trim();
    let label = if vendor_model.is_empty() {
        device.name.clone()
    } else {
        vendor_model.to_string()
    };
    let meta = format!(
        "{} · {} · {}",
        label,
        format_bytes(device.size_bytes),
        device.transport
    );

    let element = div()
        .id(SharedString::new(format!("device-{}", device.path)))
        .w_full()
        .h(px(theme::DEVICE_ROW_H))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(theme::rule())
        .bg(background)
        .child(div().flex_none().w(px(2.0)).h_full().bg(state_bar))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(10.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div().w_full().flex().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::FONT_MONO)
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(theme::TEXT_BODY))
                            .line_height(px(14.0))
                            .text_color(name_color)
                            .child(device.path.clone()),
                    ),
                )
                .child(
                    div().w_full().flex().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::FONT_SANS)
                            .text_size(px(theme::TEXT_LABEL))
                            .line_height(px(13.0))
                            .text_color(meta_color)
                            .child(meta),
                    ),
                ),
        )
        .child(
            div()
                .flex_none()
                .pr(px(10.0))
                .font_family(theme::FONT_MONO)
                .font_weight(FontWeight::BOLD)
                .text_size(px(10.0))
                .line_height(px(12.0))
                .text_color(status_color)
                .child(status),
        );

    if protected {
        element
    } else if selected {
        element.cursor_pointer().on_click(on_click)
    } else {
        element
            .cursor_pointer()
            .hover(move |style| style.bg(theme::hover()))
            .on_click(on_click)
    }
}

/// The shell of a text input: a sunken white well. The caller owns focus
/// tracking, key handlers, the I-beam cursor and the child content.
pub fn input_shell(id: impl Into<ElementId>, focused: bool) -> Div {
    let shell = div()
        .h(px(theme::CONTROL_H))
        .p(px(2.0))
        .pl(px(10.0))
        .pr(px(10.0))
        .flex()
        .items_center()
        .bg(theme::white())
        .border_1()
        .border_color(if focused {
            theme::text()
        } else {
            transparent_black()
        })
        .font_family(theme::FONT_SANS)
        .text_size(px(theme::TEXT_BODY))
        .line_height(px(16.0))
        .text_color(theme::text());

    let mut element = apply_bevel(shell, Bevel::Sunken, 2.0);

    // `Div::id` would wrap the element in `Stateful`; the input keeps its plain
    // `Div` type and stores the id directly so callers can add key handlers.
    element.interactivity().element_id = Some(id.into());
    element
}

/// An empty-state placeholder: a flat sunken well with muted copy.
pub fn empty_box(text: impl Into<SharedString>) -> impl IntoElement {
    let text = tr(text);
    let inner = div()
        .w_full()
        .flex_1()
        .px(px(12.0))
        .py(px(10.0))
        .bg(theme::white())
        .font_family(theme::FONT_SANS)
        .text_size(px(theme::TEXT_LABEL))
        .line_height(px(14.0))
        .text_color(theme::muted())
        .child(text);
    beveled(inner, Bevel::Sunken, 1.0)
        .w_full()
        .flex()
        .flex_col()
}

/// Small muted helper copy.
pub fn muted_line(text: impl Into<SharedString>) -> impl IntoElement {
    let text = tr(text);
    div()
        .w_full()
        .font_family(theme::FONT_SANS)
        .text_size(px(theme::TEXT_LABEL))
        .line_height(px(14.0))
        .text_color(theme::muted())
        .child(text)
}

/// Small destructive helper copy.
pub fn error_line(text: impl Into<SharedString>) -> impl IntoElement {
    let text = tr(text);
    div()
        .w_full()
        .font_family(theme::FONT_SANS)
        .text_size(px(theme::TEXT_LABEL))
        .line_height(px(14.0))
        .text_color(theme::danger())
        .child(text)
}

/// A 10px uppercase status readout, used for row state and activity.
pub fn status_text(text: impl Into<SharedString>, danger: bool) -> impl IntoElement {
    let text = tr(text);
    let text: SharedString = text;
    div()
        .flex_none()
        .font_family(theme::FONT_MONO)
        .font_weight(FontWeight::BOLD)
        .text_size(px(10.0))
        .line_height(px(12.0))
        .text_color(if danger {
            theme::danger()
        } else {
            theme::muted()
        })
        .child(SharedString::from(text.to_uppercase()))
}

/// A sunken group box around a section.
pub fn group_box(content: impl IntoElement) -> Div {
    let inner = div()
        .w_full()
        .flex_1()
        .p(px(theme::SPACE_2))
        .bg(theme::canvas())
        .flex()
        .flex_col()
        .child(content);
    beveled(inner, Bevel::Sunken, 1.0)
        .w_full()
        .flex()
        .flex_col()
}

/// A sunken white list well.
pub fn list_frame(list: impl IntoElement) -> Div {
    let inner = div()
        .w_full()
        .flex_1()
        .bg(theme::white())
        .flex()
        .flex_col()
        .child(list);
    beveled(inner, Bevel::Sunken, 2.0)
        .w_full()
        .flex()
        .flex_col()
}

/// A raised modal panel.
pub fn modal_frame(content: impl IntoElement) -> Div {
    beveled(content, Bevel::Raised, 2.0)
}

/// One entry of the download modal's OS list: name and a short note. The
/// focused entry carries the selection colours; `check` adds a tick box
/// (multi-select) whose state is `checked`.
pub fn os_row(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    note: impl Into<SharedString>,
    focused: bool,
    check: Option<bool>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let name = tr(name);
    let note = tr(note);
    let (background, name_color, note_color) = if focused {
        (theme::selected_bg(), theme::selected_text(), theme::faded(theme::selected_text(), 0.72))
    } else {
        (transparent_black(), theme::text(), theme::muted())
    };
    let mut row = div()
        .id(id)
        .w_full()
        .h(px(38.0))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(theme::rule())
        .bg(background)
        .cursor_pointer()
        .on_click(on_click)
        .child(div().flex_none().w(px(2.0)).h_full().bg(if focused { theme::selected_text() } else { transparent_black() }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(10.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div().w_full().flex().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::FONT_SANS)
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(theme::TEXT_BODY))
                            .line_height(px(14.0))
                            .text_color(name_color)
                            .child(name),
                    ),
                )
                .child(
                    div().w_full().flex().child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::FONT_SANS)
                            .text_size(px(theme::TEXT_LABEL))
                            .line_height(px(13.0))
                            .text_color(note_color)
                            .child(note),
                    ),
                ),
        );
    if let Some(checked) = check {
        let mut inner = div()
            .size(px(11.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(if checked { theme::text() } else { theme::white() })
            .font_family(theme::FONT_MONO)
            .font_weight(FontWeight::BOLD)
            .text_size(px(9.0))
            .line_height(px(9.0))
            .text_color(theme::inverse());
        if checked {
            inner = inner.child("x");
        }
        row = row.child(div().flex_none().pr(px(10.0)).child(beveled(inner, Bevel::Sunken, 1.0)));
    }
    if focused {
        row
    } else {
        row.hover(|style| style.bg(theme::hover()))
    }
}

/// A small muted group title inside a list well.
pub fn list_group(title: &str) -> impl IntoElement {
    let title = tr(title.to_string());
    div()
        .w_full()
        .px(px(10.0))
        .pt(px(6.0))
        .pb(px(3.0))
        .border_b_1()
        .border_color(theme::rule())
        .bg(theme::canvas())
        .font_family(theme::FONT_MONO)
        .font_weight(FontWeight::BOLD)
        .text_size(px(10.0))
        .line_height(px(12.0))
        .text_color(theme::muted())
        .child(title.to_uppercase())
}

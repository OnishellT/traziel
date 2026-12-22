//! Small themed controls for the workflow settings, at the metrics of the
//! Settings pages. Every control is focusable so the keyboard reaches it.
use crate::{input::Input, theme::*};
use gpui::{AnyElement, Div, Entity, Role, SharedString, Stateful, div, prelude::*, px, rgb};

/// A bordered button, like Settings' secondary button.
pub(super) fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    danger: bool,
) -> Stateful<Div> {
    let label = label.into();
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Button)
        .aria_label(label.clone())
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_color(accent_color()))
        .cursor_pointer()
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .border_color(content(0.1))
        .px(px(10.))
        .py_1()
        .text_size(px(12.))
        .line_height(px(16.))
        .whitespace_nowrap()
        .text_color(if danger {
            rgb(0xf87171).into()
        } else {
            content(0.7)
        })
        .hover(|s| s.bg(content(0.1)))
        .child(label)
}

/// A quiet text action inside a row.
pub(super) fn link(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Button)
        .aria_label(label.clone())
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_color(accent_color()))
        .cursor_pointer()
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .border_color(gpui::transparent_black())
        .px(px(6.))
        .py(px(2.))
        .text_size(px(12.))
        .line_height(px(16.))
        .whitespace_nowrap()
        .text_color(content(0.6))
        .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
        .child(label)
}

/// One choice among several, like a Segmented option on its own.
pub(super) fn chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    let label = label.into();
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::RadioButton)
        .aria_label(label.clone())
        .aria_selected(selected)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_color(accent_color()))
        .cursor_pointer()
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .px(px(10.))
        .py_1()
        .text_size(px(12.))
        .line_height(px(16.))
        .whitespace_nowrap()
        .when(selected, |d| {
            d.border_color(content(0.3))
                .bg(content(0.1))
                .text_color(content(1.))
        })
        .when(!selected, |d| {
            d.border_color(content(0.1))
                .text_color(content(0.55))
                .hover(|s| s.text_color(content(1.)).bg(content(0.05)))
        })
        .child(label)
}

/// The Settings 36x20 switch.
pub(super) fn switch(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Switch)
        .aria_label(label.into())
        .aria_toggled(if on {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_2().border_color(accent_color()))
        .cursor_pointer()
        .relative()
        .h(px(20.))
        .w(px(36.))
        .flex_shrink_0()
        .rounded_full()
        .bg(if on { accent_color() } else { content(0.2) })
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(px(if on { 18. } else { 2. }))
                .size(px(16.))
                .rounded_full()
                .bg(rgb(0xffffff)),
        )
}

/// A square − or + button.
pub(super) fn step(
    id: impl Into<SharedString>,
    label: &'static str,
    glyph: &'static str,
    enabled: bool,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Button)
        .aria_label(label)
        .when(enabled, |d| {
            d.focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_color(accent_color()))
                .cursor_pointer()
                .hover(|s| s.bg(content(0.1)))
        })
        .size(px(26.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .border_1()
        .border_color(content(0.1))
        .opacity(if enabled { 1. } else { 0.35 })
        .child(icon(glyph, 14.).text_color(content(0.7)))
}

/// A bordered one-line text field around an [`Input`].
pub(super) fn field(input: &Entity<Input>) -> Div {
    div()
        .h(px(30.))
        .min_w_0()
        .flex_1()
        .rounded_md()
        .border_1()
        .border_color(content(0.15))
        .bg(content(0.03))
        .px_2()
        .flex()
        .items_center()
        .child(input.clone())
}

/// A detail line: what it sets on the left, its control on the right. The
/// controls wrap under the label on a narrow surface.
pub(super) fn line(
    label: impl Into<SharedString>,
    controls: impl IntoIterator<Item = AnyElement>,
) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x_3()
        .gap_y_1()
        .child(
            div()
                .min_w(px(96.))
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(content(0.65))
                .child(label.into()),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(controls),
        )
}

pub(super) fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.5))
        .line_height(px(16.))
        .text_color(content(0.4))
        .child(text.into())
}

pub(super) fn error(text: impl Into<SharedString>) -> Div {
    div()
        .px_4()
        .py_2()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(rgb(0xf87171))
        .child(text.into())
}

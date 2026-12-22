//! The project's "Engineering workflow" dialog: the shared settings section
//! under a title bar, opened from the project menu.
use super::settings_section::WorkflowSettings;
use crate::theme::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Role, Window, div, prelude::*, px,
};

pub(crate) struct Close;

pub(crate) struct WorkflowDialog {
    label: String,
    settings: Entity<WorkflowSettings>,
    focus: FocusHandle,
}
impl EventEmitter<Close> for WorkflowDialog {}
impl Focusable for WorkflowDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl WorkflowDialog {
    pub(crate) const WIDTH: f32 = 560.;

    pub(crate) fn new(
        label: String,
        settings: Entity<WorkflowSettings>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            label,
            settings,
            focus: cx.focus_handle(),
        }
    }

    /// Fixed for a given window, so opening a row never moves the dialog.
    pub(crate) fn height(viewport_height: f32) -> f32 {
        (viewport_height - 34.).clamp(240., 600.)
    }
}
impl Render for WorkflowDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("workflow-dialog")
            .debug_selector(|| "workflow-dialog".into())
            .role(Role::Dialog)
            .aria_label("Engineering workflow")
            .track_focus(&self.focus)
            .h(px(Self::height(window.viewport_size().height.as_f32())))
            .flex()
            .flex_col()
            .text_color(content(1.))
            // The shell binds Escape to `DismissMenu`, which wins over the key
            // listener below in the real window.
            .on_action(cx.listener(|_, _: &crate::shell::DismissMenu, _, cx| {
                cx.emit(Close);
            }))
            .on_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(Close);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_start()
                    .gap_2()
                    .px_4()
                    .pt_3()
                    .pb_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("Engineering workflow"),
                            )
                            .child(
                                div()
                                    .mt(px(2.))
                                    .truncate()
                                    .text_size(px(12.))
                                    .line_height(px(16.5))
                                    .text_color(content(0.5))
                                    .child(format!(
                                        "{} follows the global settings unless a row says otherwise",
                                        self.label
                                    )),
                            ),
                    )
                    .child(
                        icon_button("close-workflow-settings", "Close engineering workflow", "close")
                            .size(px(28.))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Close))),
                    ),
            )
            .child(
                div()
                    .id("workflow-dialog-body")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .px_4()
                    .pb_4()
                    .child(
                        div()
                            .overflow_hidden()
                            .rounded_xl()
                            .border_1()
                            .border_color(content(0.1))
                            .bg(content(0.03))
                            .child(self.settings.clone()),
                    ),
            )
    }
}

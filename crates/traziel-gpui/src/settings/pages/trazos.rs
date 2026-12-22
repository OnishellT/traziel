use crate::settings::SettingsView;
use crate::{
    settings::{SettingsEvent, management::Target, widgets::icon_action},
    theme::*,
};
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};
impl SettingsView {
    pub(super) fn trazos_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = self.prefs.clone();
        let mut rows=vec![
            self.row(Some("trazos-enabled"),true,"Show trazos",Some("Agents of your own on the project rail. Each works on the projects you give it, remembers what matters and picks up habits it runs on its own. Turn this off to hide them and pause their habits and heartbeats.".into()),vec![self.toggle("trazos-enabled","Show trazos",p.trazos,false,cx,|this,on,cx|this.update(cx,|p|p.trazos=on))]),
            self.row(Some("rail-trazos-pinned"),false,"Pin trazos to the icon rail",Some("When the project rail is collapsed to icons, show each Trazo at the top of the rail, above a divider, instead of inside the project picker.".into()),vec![self.toggle("rail-trazos-pinned","Pin trazos to the icon rail",p.rail_trazos_pinned,!p.trazos,cx,|this,on,cx|this.update(cx,|p|p.rail_trazos_pinned=on))])];
        if cfg!(target_os = "macos") {
            rows.push(self.row(Some("trazo-menu-bar-icon"),false,"Menu bar icon",Some("Chat with a Trazo or open the quick composer from the macOS menu bar. Turn this off to hide the icon.".into()),vec![self.toggle("trazo-menu-bar-icon","Menu bar icon",p.trazo_menu_bar_icon,false,cx,|this,on,cx|this.update(cx,|p|p.trazo_menu_bar_icon=on))]));
        }
        let mut roster = Vec::new();
        for (ix, trazo) in self.ctx.trazos.clone().into_iter().enumerate() {
            let show_id = trazo.id.clone();
            let show = trazo.show;
            let folders = trazo.folders;
            let description = match trazo.projects.split_last() {
                None => "No projects yet".to_owned(),
                Some((last, [])) => format!("Works on {last}"),
                Some((last, others)) => format!("Works on {} and {last}", others.join(", ")),
            };
            let label = div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .debug_selector(|| "settings-trazo-mascot".into())
                        .size(px(16.))
                        .flex_shrink_0()
                        .child(crate::trazos::avatar::avatar(
                            &trazo.mascot,
                            trazo.color,
                            "idle",
                            16.,
                            true,
                        )),
                )
                .child(
                    div()
                        .debug_selector(|| "settings-trazo-name".into())
                        .min_w_0()
                        .truncate()
                        .child(trazo.name.clone()),
                );
            let reset = trazo.clone();
            let controls = vec![
                div()
                    .text_size(px(12.))
                    .line_height(px(20.))
                    .text_color(content(0.5))
                    .child("Show Trazo spawned session on the sidebar")
                    .into_any_element(),
                div()
                    .debug_selector(|| "settings-trazo-sidebar-switch".into())
                    .flex_shrink_0()
                    .child(self.toggle(
                        "trazo-sidebar-show",
                        format!("Show sessions started by {} in sidebar", trazo.name),
                        show,
                        false,
                        cx,
                        move |_, on, cx| {
                            cx.emit(SettingsEvent::TrazoSidebar(show_id.clone(), on, folders))
                        },
                    ))
                    .into_any_element(),
                icon_action(
                    "reset-trazo",
                    format!("Reset {} to defaults", trazo.name),
                    "rotate-ccw",
                    28.,
                    14.,
                    0.4,
                    false,
                )
                .debug_selector(|| "settings-trazo-reset".into())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_management(Target::ResetTrazo(reset.clone()), window, cx)
                }))
                .into_any_element(),
            ];
            roster.push(
                div()
                    .id(SharedString::from(format!("settings-trazo-{}", trazo.id)))
                    .child(self.row(None, ix == 0, label, Some(description.into()), controls))
                    .into_any_element(),
            );
        }
        if roster.is_empty() {
            roster.push(super::super::widgets::note("No trazos yet."));
        }
        vec![self.group(None,true,"Trazos",None,None,rows),self.group(Some("trazo-list"),false,"Your trazos",Some("Show or hide sessions started by each Trazo. Hidden sessions remain available from the Trazo's chat.".into()),None,roster)]
    }
}

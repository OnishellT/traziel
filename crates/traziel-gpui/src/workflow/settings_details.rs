//! The detail panels of the workflow settings rows: what opens under a row.
use super::{
    controls as ui,
    model::*,
    settings_section::{JiraList, Panel, RowSpec, Step, WorkflowSettings},
};
use crate::theme::*;
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};
use traziel_core::{
    provider::Kind,
    workflow::{
        settings::{GridDensity, Key, MAX_AGENTS, Role},
        template,
    },
};

impl WorkflowSettings {
    /// "Turn off" and what it means; shown in the detail of keys that allow it.
    pub(super) fn off_control(
        &self,
        id: &str,
        key: Key,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !key.allows_disabled() {
            return None;
        }
        let disabled = self.data.status(self.scope, key).disabled;
        // Every step needs someone to do it: a role turned off changes nothing
        // about who that is, so turning one off is not offered.
        if !disabled && matches!(key, Key::Role(_)) {
            return None;
        }
        Some(if disabled {
            ui::hint("Turned off here. Choose a value to turn it on again.").into_any_element()
        } else {
            ui::line(
                match self.scope {
                    Scope::Project => "Turn off here instead of inheriting",
                    Scope::Global => "Turn this off",
                },
                [ui::button(
                    SharedString::from(format!("workflow-{id}-off")),
                    "Turn off",
                    false,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change(cx, |d, scope| {
                        let _ = d.turn_off(scope, key);
                    })
                }))
                .into_any_element()],
            )
            .into_any_element()
        })
    }

    pub(super) fn stepper(
        &self,
        Step {
            id,
            label,
            text,
            can_dec,
            can_inc,
        }: Step,
        dec: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        inc: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                ui::step(
                    SharedString::from(format!("workflow-{id}-dec")),
                    label,
                    "minus",
                    can_dec,
                )
                .when(can_dec, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| dec(this, cx)))
                }),
            )
            .child(
                div()
                    .debug_selector(move || format!("workflow-{id}-value"))
                    .min_w(px(28.))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(content(1.))
                    .child(text),
            )
            .child(
                ui::step(
                    SharedString::from(format!("workflow-{id}-inc")),
                    label,
                    "plus",
                    can_inc,
                )
                .when(can_inc, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| inc(this, cx)))
                }),
            )
            .into_any_element()
    }

    pub(super) fn template_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let resolved = self.data.resolved(self.scope);
        let current = resolved.template.value.clone();
        let versions = self.data.library.templates();
        let chosen = current
            .as_deref()
            .and_then(|id| self.data.library.latest(id));
        let preview_open = self.open.contains(&Panel::Preview);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(versions.iter().map(|t| {
                        let id = t.id.clone();
                        ui::chip(
                            SharedString::from(format!("workflow-template-{}", t.id)),
                            t.name.clone(),
                            current.as_deref() == Some(t.id.as_str()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change(cx, |d, scope| d.set_template(scope, &id))
                        }))
                    })),
            )
            .child(ui::hint(
                "Changing the template never alters work already approved.",
            ))
            .when_some(chosen, |d, template| {
                d.child(
                    ui::link(
                        "workflow-template-preview-toggle",
                        if preview_open {
                            "Hide preview"
                        } else {
                            "Show preview"
                        },
                    )
                    .self_start()
                    .ml(px(-6.))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(Panel::Preview, cx))),
                )
                .when(preview_open, |d| {
                    let preview = template::preview(&template);
                    d.child(
                        div()
                            .id("workflow-template-preview")
                            .debug_selector(|| "workflow-template-preview".into())
                            .max_h(px(220.))
                            .overflow_y_scroll()
                            .rounded_md()
                            .border_1()
                            .border_color(content(0.1))
                            .bg(content(0.04))
                            .p_2()
                            .child(
                                div()
                                    .font_family(crate::fonts::mono())
                                    .text_size(px(11.5))
                                    .line_height(px(17.))
                                    .text_color(content(0.8))
                                    .child(preview.rendered.clone()),
                            ),
                    )
                    .child(ui::hint(format!(
                        "Version {} · {}",
                        preview.version,
                        preview.hash.chars().take(19).collect::<String>()
                    )))
                })
            })
            .children(self.off_control("template", Key::Template, cx))
            .into_any_element()
    }

    pub(super) fn role_detail(&self, role: Role, cx: &mut Context<Self>) -> AnyElement {
        let resolved = self.data.resolved(self.scope);
        let assignment = resolved.role(role).value.clone().unwrap_or_default();
        let kind = assignment.kind();
        let mut models: Vec<(Option<String>, String)> = vec![(None, "Your current model".into())];
        if let Some(kind) = kind {
            models.extend(
                self.catalogs
                    .get(kind.id())
                    .into_iter()
                    .flatten()
                    .map(|(id, label)| (Some(id.clone()), label.clone())),
            );
        }
        if let Some(model) = &assignment.model
            && !models.iter().any(|(id, _)| id.as_ref() == Some(model))
        {
            models.push((Some(model.clone()), model.clone()));
        }
        let stem = format!("role-{role:?}").to_lowercase();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(ui::hint("Harness"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(Kind::ALL.into_iter().map(|k| {
                        ui::chip(
                            SharedString::from(format!("workflow-{stem}-harness-{}", k.id())),
                            k.label(),
                            kind == Some(k),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change(cx, |d, scope| {
                                d.edit_role(scope, role, |a| {
                                    if a.harness != k.id() {
                                        a.harness = k.id().into();
                                        a.model = None;
                                    }
                                })
                            })
                        }))
                    })),
            )
            .child(ui::hint("Model"))
            .child(
                div()
                    .id(SharedString::from(format!("workflow-{stem}-models")))
                    .max_h(px(112.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(models.into_iter().enumerate().map(|(ix, (model, label))| {
                        let selected = model == assignment.model;
                        ui::chip(
                            SharedString::from(format!("workflow-{stem}-model-{ix}")),
                            label,
                            selected,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let model = model.clone();
                            this.change(cx, |d, scope| {
                                d.edit_role(scope, role, |a| a.model = model)
                            })
                        }))
                    })),
            )
            .child(ui::hint(
                "Your own model and provider settings are never changed.",
            ))
            .children(self.off_control(&stem, Key::Role(role), cx))
            .into_any_element()
    }

    pub(super) fn roles_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let resolved = self.data.resolved(self.scope);
        let rows = Role::ALL
            .into_iter()
            .map(|role| {
                let effective = resolved.role(role);
                let stem = format!("role-{role:?}").to_lowercase();
                let status = self.data.status(self.scope, Key::Role(role));
                let detail = self.role_detail(role, cx);
                self.row(
                    RowSpec {
                        id: stem,
                        label: role_name(role),
                        status: Some((status, Key::Role(role))),
                        note: None,
                        summary: Some(role_summary(effective)),
                        panel: Some(Panel::Role(role)),
                        control: None,
                        nested: false,
                    },
                    Some(detail),
                    cx,
                )
            })
            .collect::<Vec<_>>();
        div()
            .rounded_md()
            .border_1()
            .border_color(content(0.08))
            .py_1()
            .flex()
            .flex_col()
            .children(rows)
            .into_any_element()
    }

    pub(super) fn limits_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let limits = self
            .data
            .resolved(self.scope)
            .limits
            .value
            .unwrap_or_default();
        let (agents, minutes) = (limits.max_agents, limits.ticket_minutes);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(ui::line(
                "Agents at once",
                [self.stepper(
                    Step {
                        id: "agents",
                        label: "Agents at once",
                        text: agents.to_string(),
                        can_dec: agents > 1,
                        can_inc: agents < MAX_AGENTS,
                    },
                    |this, cx| this.change(cx, |d, s| d.edit_limits(s, |l| l.max_agents -= 1)),
                    |this, cx| this.change(cx, |d, s| d.edit_limits(s, |l| l.max_agents += 1)),
                    cx,
                )],
            ))
            .child(ui::line(
                "Minutes per ticket",
                [self.stepper(
                    Step {
                        id: "minutes",
                        label: "Minutes per ticket",
                        text: minutes.to_string(),
                        can_dec: minutes > 15,
                        can_inc: minutes < 480,
                    },
                    |this, cx| {
                        this.change(cx, |d, s| {
                            d.edit_limits(s, |l| l.ticket_minutes = (l.ticket_minutes - 15).max(15))
                        })
                    },
                    |this, cx| {
                        this.change(cx, |d, s| {
                            d.edit_limits(s, |l| {
                                l.ticket_minutes = (l.ticket_minutes + 15).min(480)
                            })
                        })
                    },
                    cx,
                )],
            ))
            .child(ui::hint(
                "Limits are a safety cap: they can be changed, not turned off.",
            ))
            .into_any_element()
    }

    pub(super) fn retries_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let retries = self
            .data
            .resolved(self.scope)
            .retries
            .value
            .unwrap_or_default();
        // A turned-off value has nothing to step: show how to turn it on.
        if self.data.status(self.scope, Key::Retries).disabled {
            return div()
                .flex()
                .flex_col()
                .gap_2()
                .child(ui::line(
                    "Retries are turned off here",
                    [ui::button("workflow-retries-on", "Set a value", false)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.change(cx, |d, s| {
                                d.set_retries(s, traziel_core::workflow::settings::DEFAULT_RETRIES)
                            })
                        }))
                        .into_any_element()],
                ))
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(ui::line(
                "Retries before a ticket is blocked",
                [self.stepper(
                    Step {
                        id: "retries",
                        label: "Retries",
                        text: retries.to_string(),
                        can_dec: retries > 0,
                        can_inc: retries < 5,
                    },
                    |this, cx| {
                        let n = this
                            .data
                            .resolved(this.scope)
                            .retries
                            .value
                            .unwrap_or_default();
                        this.change(cx, |d, s| d.set_retries(s, n.saturating_sub(1)))
                    },
                    |this, cx| {
                        let n = this
                            .data
                            .resolved(this.scope)
                            .retries
                            .value
                            .unwrap_or_default();
                        this.change(cx, |d, s| d.set_retries(s, (n + 1).min(5)))
                    },
                    cx,
                )],
            ))
            .children(self.off_control("retries", Key::Retries, cx))
            .into_any_element()
    }

    pub(super) fn presentation_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = self
            .data
            .resolved(self.scope)
            .presentation
            .value
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(ui::line(
                "Delegation animation",
                [ui::switch(
                    "workflow-animation",
                    "Delegation animation",
                    value.animate_delegation,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change(cx, |d, s| {
                        d.edit_presentation(s, |p| p.animate_delegation = !p.animate_delegation)
                    })
                }))
                .into_any_element()],
            ))
            .child(ui::line(
                "Test grid",
                [GridDensity::Comfortable, GridDensity::Compact]
                    .into_iter()
                    .map(|density| {
                        ui::chip(
                            SharedString::from(
                                format!("workflow-density-{density:?}").to_lowercase(),
                            ),
                            density_label(density),
                            value.grid_density == density,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change(cx, |d, s| {
                                d.edit_presentation(s, |p| p.grid_density = density)
                            })
                        }))
                        .into_any_element()
                    }),
            ))
            .children(self.off_control("presentation", Key::Presentation, cx))
            .into_any_element()
    }

    pub(super) fn paths_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(ui::hint(
                "Folders tickets may change, relative to the project.",
            ))
            .children(
                self.data
                    .project
                    .paths
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(ix, path)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(crate::fonts::mono())
                                    .text_size(px(12.))
                                    .text_color(content(0.8))
                                    .child(path.clone()),
                            )
                            .child(
                                ui::link(
                                    SharedString::from(format!("workflow-path-remove-{ix}")),
                                    "Remove",
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let path = path.clone();
                                        this.change(cx, |d, _| {
                                            d.project.paths.retain(|p| *p != path)
                                        })
                                    },
                                )),
                            )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ui::field(&self.path_field))
                    .child(
                        ui::button("workflow-path-add", "Add", false)
                            .on_click(cx.listener(|this, _, _, cx| this.add_path(cx))),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn tests_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(ui::hint(
                "Run to check the work; required ones must pass before a ticket closes.",
            ))
            .children(
                self.data
                    .project
                    .test_commands
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(ix, test)| {
                        let (id, mandatory) = (test.id.clone(), test.mandatory);
                        let removed = test.id.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(content(0.9))
                                            .child(test.id.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(crate::fonts::mono())
                                            .text_size(px(11.5))
                                            .text_color(content(0.5))
                                            .child(test.command.clone()),
                                    ),
                            )
                            .child(
                                ui::chip(
                                    SharedString::from(format!("workflow-test-required-{ix}")),
                                    if mandatory { "Required" } else { "Optional" },
                                    mandatory,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let id = id.clone();
                                        this.change(cx, |d, _| {
                                            if let Some(t) = d
                                                .project
                                                .test_commands
                                                .iter_mut()
                                                .find(|t| t.id == id)
                                            {
                                                t.mandatory = !t.mandatory;
                                            }
                                        })
                                    },
                                )),
                            )
                            .child(
                                ui::link(
                                    SharedString::from(format!("workflow-test-remove-{ix}")),
                                    "Remove",
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let id = removed.clone();
                                        this.change(cx, |d, _| {
                                            d.project.test_commands.retain(|t| t.id != id)
                                        })
                                    },
                                )),
                            )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(96.))
                            .flex_shrink_0()
                            .child(ui::field(&self.test_id)),
                    )
                    .child(
                        div()
                            .min_w(px(120.))
                            .flex_1()
                            .flex()
                            .child(ui::field(&self.test_command)),
                    )
                    .child(
                        ui::button("workflow-test-add", "Add", false)
                            .on_click(cx.listener(|this, _, _, cx| this.add_test(cx))),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn jira_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let linked = self.data.project.jira_project.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(ui::hint(
                "Only the project key is saved. Jira stays read only, and its sign-in stays in Inbox settings.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ui::field(&self.jira_key))
                    .child(
                        ui::button("workflow-jira-link", "Link", false)
                            .on_click(cx.listener(|this, _, _, cx| this.link_jira(cx))),
                    )
                    .when(linked.is_some(), |d| {
                        d.child(
                            ui::button("workflow-jira-unlink", "Unlink", false)
                                .on_click(cx.listener(|this, _, _, cx| this.set_jira(None, cx))),
                        )
                    }),
            )
            .child(match &self.jira {
                JiraList::Idle | JiraList::Loading => ui::hint("Loading Jira projects…").into_any_element(),
                JiraList::NotConnected => {
                    ui::hint("Connect Jira in Inbox settings to pick a project from a list.").into_any_element()
                }
                JiraList::Failed(error) => {
                    ui::hint(format!("Could not list Jira projects: {error}")).into_any_element()
                }
                JiraList::Ready(projects) => div()
                    .id("workflow-jira-projects")
                    .max_h(px(112.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(projects.iter().map(|(key, name)| {
                        let pick = key.clone();
                        ui::chip(
                            SharedString::from(format!("workflow-jira-{key}")),
                            format!("{key} · {name}"),
                            linked.as_deref() == Some(key.as_str()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_jira(Some(pick.clone()), cx)
                        }))
                    }))
                    .into_any_element(),
            })
            .into_any_element()
    }
}

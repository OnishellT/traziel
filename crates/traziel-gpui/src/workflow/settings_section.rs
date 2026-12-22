//! The "Engineering workflow" settings: one view for General settings (global
//! level) and the project dialog (project level). Each row shows the
//! effective value and where it comes from; details open on demand.
//!
//! Reads and writes go through `traziel_core::workflow::store` on the
//! background executor. Only `workflow-*` keys are touched: never the user's
//! model or provider settings, and never credentials (Jira is only listed).
use super::{controls as ui, model::*};
use crate::{
    input::{self, Input},
    runtime::{Database, locked},
    theme::*,
};
use gpui::{
    AnyElement, Context, Entity, FontWeight, Render, Role as AriaRole, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use traziel_core::{
    inbox::jira,
    workflow::{
        self,
        settings::{Key, Project, Role, TestCommand},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Panel {
    Template,
    Preview,
    Roles,
    Role(Role),
    Limits,
    Retries,
    Presentation,
    Paths,
    Tests,
    Jira,
}

pub(super) enum Load {
    Loading,
    Ready,
    Failed(String),
}

enum Snapshot {
    Global(workflow::settings::Global),
    Project(String, Project),
}

#[derive(Default)]
struct Writer {
    pending: Option<Snapshot>,
    busy: bool,
}

pub(super) enum JiraList {
    Idle,
    Loading,
    NotConnected,
    Failed(String),
    /// `(key, name)`.
    Ready(Vec<(String, String)>),
}

/// A number with − and + buttons.
pub(super) struct Step {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) text: String,
    pub(super) can_dec: bool,
    pub(super) can_inc: bool,
}

pub(super) struct RowSpec {
    pub(super) id: String,
    pub(super) label: &'static str,
    pub(super) status: Option<(Status, Key)>,
    /// Shown instead of an origin for rows that do not inherit.
    pub(super) note: Option<&'static str>,
    pub(super) summary: Option<String>,
    pub(super) panel: Option<Panel>,
    pub(super) control: Option<AnyElement>,
    pub(super) nested: bool,
}

pub(crate) struct WorkflowSettings {
    pub(super) scope: Scope,
    project: String,
    store: Option<Database>,
    data_dir: Option<PathBuf>,
    pub(super) data: Data,
    load: Load,
    pub(super) open: HashSet<Panel>,
    problem: Option<String>,
    pub(super) catalogs: HashMap<String, Vec<(String, String)>>,
    writer: Writer,
    pub(super) jira: JiraList,
    pub(super) path_field: Entity<Input>,
    pub(super) test_id: Entity<Input>,
    pub(super) test_command: Entity<Input>,
    pub(super) jira_key: Entity<Input>,
    pub(super) _subscriptions: Vec<Subscription>,
}

fn read(store: &Database, project: &str) -> Result<(Data, Option<PathBuf>), String> {
    let db = locked(store)?;
    let project = if project.is_empty() {
        Project::default()
    } else {
        workflow::store::project(&db, Path::new(project))?
    };
    Ok((
        Data {
            global: workflow::store::global(&db)?,
            project,
            library: workflow::store::templates(&db)?,
        },
        db.data_dir().map(Path::to_path_buf),
    ))
}

fn write(store: &Database, snapshot: &Snapshot) -> Result<(), String> {
    let db = locked(store)?;
    match snapshot {
        Snapshot::Global(global) => workflow::store::save_global(&db, global),
        Snapshot::Project(path, project) => {
            workflow::store::save_project(&db, Path::new(path), project)
        }
    }
}

fn field_input(
    label: &'static str,
    placeholder: &'static str,
    cx: &mut Context<WorkflowSettings>,
) -> Entity<Input> {
    cx.new(|cx| {
        let mut input = Input::field(label, placeholder, content(0.35), cx);
        input.set_font_size(12.);
        input
    })
}

impl WorkflowSettings {
    /// `project` is empty for the global level.
    pub(crate) fn new(
        scope: Scope,
        project: String,
        store: Option<Database>,
        cx: &mut Context<Self>,
    ) -> Self {
        let path_field = field_input("Allowed path", "src/", cx);
        let test_id = field_input("Test id", "unit", cx);
        let test_command = field_input("Test command", "cargo test", cx);
        let jira_key = field_input("Jira project key", "APP", cx);
        let subscriptions = vec![
            cx.subscribe(&path_field, |this, _, _: &input::Submitted, cx| {
                this.add_path(cx)
            }),
            cx.subscribe(&test_id, |this, _, _: &input::Submitted, cx| {
                this.add_test(cx)
            }),
            cx.subscribe(&test_command, |this, _, _: &input::Submitted, cx| {
                this.add_test(cx)
            }),
            cx.subscribe(&jira_key, |this, _, _: &input::Submitted, cx| {
                this.link_jira(cx)
            }),
        ];
        let mut this = Self {
            scope,
            project,
            store,
            data_dir: None,
            data: Data::default(),
            load: Load::Loading,
            open: HashSet::new(),
            problem: None,
            catalogs: HashMap::new(),
            writer: Writer::default(),
            jira: JiraList::Idle,
            path_field,
            test_id,
            test_command,
            jira_key,
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    /// Models each harness offers, as `(id, label)`, from open sessions.
    pub(crate) fn set_catalogs(
        &mut self,
        catalogs: HashMap<String, Vec<(String, String)>>,
        cx: &mut Context<Self>,
    ) {
        if self.catalogs != catalogs {
            self.catalogs = catalogs;
            cx.notify();
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        matches!(self.load, Load::Ready)
    }
    #[cfg(test)]
    pub(crate) fn data(&self) -> &Data {
        &self.data
    }
    #[cfg(test)]
    pub(crate) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            self.load = Load::Failed("Workflow settings load with the workspace.".into());
            return;
        };
        self.load = Load::Loading;
        let project = self.project.clone();
        let work = cx
            .background_executor()
            .spawn(async move { read(&store, &project) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((data, dir)) => {
                        this.data = data;
                        this.data_dir = dir;
                        this.load = Load::Ready;
                    }
                    Err(error) => this.load = Load::Failed(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Applies one edit to the level on show. An edit the core would refuse is
    /// reported and dropped; the rest is saved in order, off the UI thread.
    pub(super) fn change(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Data, Scope)) {
        if !self.is_ready() {
            return;
        }
        let mut next = self.data.clone();
        edit(&mut next, self.scope);
        let errors = next.errors(self.scope);
        if !errors.is_empty() {
            self.problem = Some(errors.join("; "));
            cx.notify();
            return;
        }
        if next == self.data {
            return;
        }
        self.problem = None;
        self.data = next;
        self.writer.pending = Some(match self.scope {
            Scope::Global => Snapshot::Global(self.data.global.clone()),
            Scope::Project => Snapshot::Project(self.project.clone(), self.data.project.clone()),
        });
        self.flush(cx);
        cx.notify();
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        if self.writer.busy {
            return;
        }
        let (Some(snapshot), Some(store)) = (self.writer.pending.take(), self.store.clone()) else {
            return;
        };
        self.writer.busy = true;
        let work = cx
            .background_executor()
            .spawn(async move { write(&store, &snapshot) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.writer.busy = false;
                match result {
                    // The next send in any project sees the new settings.
                    Ok(()) => super::gate::invalidate(cx),
                    Err(error) => this.problem = Some(format!("Could not save: {error}")),
                }
                this.flush(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn toggle(&mut self, panel: Panel, cx: &mut Context<Self>) {
        if !self.open.remove(&panel) {
            self.open.insert(panel);
            if panel == Panel::Jira && matches!(self.jira, JiraList::Idle) {
                self.load_jira(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn add_path(&mut self, cx: &mut Context<Self>) {
        let text = self.path_field.read(cx).content.trim().to_owned();
        let path = text.trim_end_matches('/').to_owned();
        if path.is_empty() {
            return;
        }
        if path.starts_with('/') || path.split('/').any(|part| part == "..") {
            self.problem = Some("Use a path inside the project.".into());
            cx.notify();
            return;
        }
        self.path_field
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.change(cx, |d, _| {
            if !d.project.paths.contains(&path) {
                d.project.paths.push(path);
            }
        });
    }

    pub(super) fn add_test(&mut self, cx: &mut Context<Self>) {
        let id = self.test_id.read(cx).content.trim().to_owned();
        let command = self.test_command.read(cx).content.trim().to_owned();
        if id.is_empty() || command.is_empty() {
            self.problem = Some("A test command needs an id and a command.".into());
            cx.notify();
            return;
        }
        if self.data.project.test_commands.iter().any(|t| t.id == id) {
            self.problem = Some(format!("There is already a test command `{id}`."));
            cx.notify();
            return;
        }
        for field in [&self.test_id, &self.test_command] {
            field.update(cx, |input, cx| input.set_text(String::new(), cx));
        }
        self.change(cx, |d, _| {
            d.project.test_commands.push(TestCommand {
                id,
                command,
                mandatory: true,
                inputs: Vec::new(),
            })
        });
    }

    pub(super) fn link_jira(&mut self, cx: &mut Context<Self>) {
        let key = self.jira_key.read(cx).content.trim().to_uppercase();
        // Nothing typed: the link in place stays.
        if key.is_empty() {
            return;
        }
        self.set_jira(Some(key), cx);
    }

    pub(super) fn set_jira(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.jira_key
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.change(cx, |d, _| d.project.jira_project = key);
    }

    /// Lists Jira projects through the existing connection. Read only: the
    /// credentials stay in `jira-config.json`, which this view never opens.
    pub(super) fn load_jira(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.data_dir.clone() else {
            self.jira = JiraList::Failed("No data folder".into());
            return;
        };
        self.jira = JiraList::Loading;
        let work = cx.background_executor().spawn(async move {
            if !jira::jira_status(dir.clone())?.connected {
                return Ok(None);
            }
            jira::jira_list_projects(dir)
                .map(|projects| Some(projects.into_iter().map(|p| (p.key, p.name)).collect()))
        });
        cx.spawn(async move |this, cx| {
            let result: Result<Option<Vec<(String, String)>>, String> = work.await;
            let _ = this.update(cx, |this, cx| {
                this.jira = match result {
                    Ok(Some(projects)) => JiraList::Ready(projects),
                    Ok(None) => JiraList::NotConnected,
                    Err(error) => JiraList::Failed(error),
                };
                cx.notify();
            });
        })
        .detach();
    }
}

// Rendering.
impl WorkflowSettings {
    pub(super) fn row(
        &self,
        spec: RowSpec,
        detail: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = spec.panel.is_some_and(|p| self.open.contains(&p));
        let id = spec.id;
        let key = id.clone();
        let summary_off = spec.status.is_some_and(|(s, _)| s.disabled);
        let origin = spec
            .status
            .map(|(s, _)| s.origin)
            .or(spec.note)
            .unwrap_or_default();
        let reset = spec.status.filter(|(s, _)| s.overridden).map(|(_, k)| {
            ui::link(
                SharedString::from(format!("workflow-{id}-reset")),
                reset_label(self.scope),
            )
            .debug_selector({
                let key = key.clone();
                move || format!("workflow-{key}-reset")
            })
            .px(px(3.))
            .py(px(0.))
            .text_size(px(11.5))
            // The row opens on click; this link only resets.
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.change(cx, |d, scope| d.inherit(scope, k))
            }))
        });
        let header = div()
            .id(SharedString::from(format!("workflow-{id}")))
            .debug_selector({
                let id = id.clone();
                move || format!("workflow-{id}")
            })
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_3()
            .pt(px(9.))
            .pb(px(8.))
            // The keyboard focus rule takes its colour here, so focus never shifts the row.
            .border_b_1()
            .border_color(gpui::transparent_black())
            .when_some(spec.panel, |d, panel| {
                d.role(AriaRole::Button)
                    .aria_label(format!(
                        "{}: {}",
                        spec.label,
                        if open { "hide" } else { "show" }
                    ))
                    .aria_expanded(open)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_color(accent_color()))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(panel, cx)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(96.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(content(1.))
                            .child(spec.label),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .h(px(16.))
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(content(0.4))
                            .child(
                                div()
                                    .debug_selector({
                                        let key = key.clone();
                                        move || format!("workflow-{key}-origin")
                                    })
                                    .truncate()
                                    .child(origin),
                            )
                            .children(reset.map(|link| {
                                div().flex().items_center().gap_1().child("·").child(link)
                            })),
                    ),
            )
            .when_some(spec.summary, |d, summary| {
                d.child(
                    div()
                        .debug_selector({
                            let key = key.clone();
                            move || format!("workflow-{key}-summary")
                        })
                        .min_w_0()
                        .max_w(gpui::relative(0.6))
                        .truncate()
                        .text_right()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(content(if summary_off { 0.45 } else { 0.75 }))
                        .child(summary),
                )
            })
            .when(spec.panel.is_some(), |d| {
                d.child(
                    icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        14.,
                    )
                    .text_color(content(0.45)),
                )
            })
            .children(spec.control);
        div()
            .px_4()
            .when(spec.nested, |d| d.pl_8())
            .child(div().flex().items_center().gap_2().child(header))
            .when(open, |d| {
                d.children(
                    detail.map(|detail| div().pb_3().flex().flex_col().gap_2().child(detail)),
                )
            })
            .into_any_element()
    }
}

impl Render for WorkflowSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        match &self.load {
            Load::Loading => rows.push(ui::hint("Loading…").px_4().py_3().into_any_element()),
            Load::Failed(error) => rows.push(ui::error(error.clone()).into_any_element()),
            Load::Ready => {
                let scope = self.scope;
                let resolved = self.data.resolved(scope);
                let status = |key| self.data.status(scope, key);
                let spec = |id: &str, label, key: Key, summary: String, panel| RowSpec {
                    id: id.into(),
                    label,
                    status: Some((status(key), key)),
                    note: None,
                    summary: Some(summary),
                    panel,
                    control: None,
                    nested: false,
                };

                let enabled = resolved.is_enabled();
                rows.push(
                    self.row(
                        RowSpec {
                            id: "enabled".into(),
                            label: "Enabled",
                            status: Some((status(Key::Enabled), Key::Enabled)),
                            note: None,
                            summary: None,
                            panel: None,
                            control: Some(
                                ui::switch("workflow-enabled-switch", "Enabled", enabled)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.change(cx, |d, s| d.set_enabled(s, !enabled))
                                    }))
                                    .into_any_element(),
                            ),
                            nested: false,
                        },
                        None,
                        cx,
                    ),
                );
                let detail = self.template_detail(cx);
                rows.push(self.row(
                    spec(
                        "template",
                        "Template",
                        Key::Template,
                        template_summary(&self.data.library, &resolved.template),
                        Some(Panel::Template),
                    ),
                    Some(detail),
                    cx,
                ));
                let detail = self.roles_detail(cx);
                rows.push(self.row(
                    RowSpec {
                        id: "roles".into(),
                        label: "Roles",
                        status: None,
                        note: Some("Per role"),
                        summary: Some(roles_summary(&resolved)),
                        panel: Some(Panel::Roles),
                        control: None,
                        nested: false,
                    },
                    Some(detail),
                    cx,
                ));
                let detail = self.limits_detail(cx);
                rows.push(self.row(
                    spec(
                        "limits",
                        "Limits",
                        Key::Limits,
                        limits_summary(&resolved.limits),
                        Some(Panel::Limits),
                    ),
                    Some(detail),
                    cx,
                ));
                let detail = self.retries_detail(cx);
                rows.push(self.row(
                    spec(
                        "retries",
                        "Retries",
                        Key::Retries,
                        retries_summary(&resolved.retries),
                        Some(Panel::Retries),
                    ),
                    Some(detail),
                    cx,
                ));
                let detail = self.presentation_detail(cx);
                rows.push(self.row(
                    spec(
                        "presentation",
                        "Presentation",
                        Key::Presentation,
                        presentation_summary(&resolved.presentation),
                        Some(Panel::Presentation),
                    ),
                    Some(detail),
                    cx,
                ));
                if scope == Scope::Project {
                    let project = &self.data.project;
                    let only = |id: &str, label, summary: String, panel| RowSpec {
                        id: id.into(),
                        label,
                        status: None,
                        note: Some("Saved in this project"),
                        summary: Some(summary),
                        panel: Some(panel),
                        control: None,
                        nested: false,
                    };
                    let paths = match project.paths.len() {
                        0 => "None".to_owned(),
                        1 => "1 folder".to_owned(),
                        n => format!("{n} folders"),
                    };
                    let required = project.test_commands.iter().filter(|t| t.mandatory).count();
                    let tests = if project.test_commands.is_empty() {
                        "None".to_owned()
                    } else {
                        format!("{} · {required} required", project.test_commands.len())
                    };
                    let jira = project
                        .jira_project
                        .clone()
                        .unwrap_or_else(|| "Not linked".into());
                    let detail = self.paths_detail(cx);
                    rows.push(self.row(
                        only("paths", "Paths", paths, Panel::Paths),
                        Some(detail),
                        cx,
                    ));
                    let detail = self.tests_detail(cx);
                    rows.push(self.row(
                        only("tests", "Test commands", tests, Panel::Tests),
                        Some(detail),
                        cx,
                    ));
                    let detail = self.jira_detail(cx);
                    rows.push(self.row(
                        only("jira", "Jira project", jira, Panel::Jira),
                        Some(detail),
                        cx,
                    ));
                }
                if let Some(problem) = &self.problem {
                    rows.push(
                        ui::error(problem.clone())
                            .debug_selector(|| "workflow-problem".into())
                            .into_any_element(),
                    );
                }
            }
        }
        div()
            .id("workflow-settings")
            .debug_selector(|| "workflow-settings".into())
            .flex()
            .flex_col()
            .children(rows.into_iter().enumerate().map(|(ix, row)| {
                div()
                    .when(ix > 0, |d| d.border_t_1().border_color(content(0.05)))
                    .child(row)
            }))
    }
}

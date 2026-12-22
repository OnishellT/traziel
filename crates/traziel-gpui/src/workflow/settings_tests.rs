use super::{
    WorkflowDialog, WorkflowSettings,
    model::{Data, Scope},
};
use crate::runtime::Database;
use gpui::Focusable as _;
use gpui::{
    AppContext as _, Bounds, Entity, Modifiers, TestAppContext, VisualTestContext, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use traziel_core::{
    store::Store,
    workflow::{
        self,
        settings::{Key, Role, Setting},
    },
};

/// A private folder for one test: a store file and two project folders.
struct Sandbox {
    root: PathBuf,
}
impl Sandbox {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("traziel-wf-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["alpha", "beta"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        Self { root }
    }
    fn store(&self) -> Database {
        let store = Store::open_shared(&self.root.join("traziel.db")).unwrap();
        Arc::new(Mutex::new(store))
    }
    fn project(&self, name: &str) -> String {
        self.root
            .join(name)
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }
    /// The global settings and a second template, as the fixture leaves them.
    fn seed(&self, store: &Database) {
        let db = store.lock().unwrap();
        let mut library = workflow::store::templates(&db).unwrap();
        library
            .save("team", "Team", "# {{request}}\n\n{{will_do}}\n", 1)
            .unwrap();
        library.save("lean", "Lean", "{{request}}\n", 1).unwrap();
        workflow::store::save_templates(&db, &library).unwrap();
        let mut global = workflow::store::global(&db).unwrap();
        global.shared.enabled = Setting::Value(true);
        global.shared.template = Setting::Value("team".into());
        workflow::store::save_global(&db, &global).unwrap();
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::input::bind(cx);
        cx.set_reduce_motion(true);
    });
}

fn open(
    cx: &mut TestAppContext,
    scope: Scope,
    project: &str,
    store: &Database,
    width: f32,
) -> WindowHandle<WorkflowSettings> {
    let store = store.clone();
    let project = project.to_owned();
    let window = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(width), px(900.)),
                ))),
                ..Default::default()
            },
            |_, cx| cx.new(|cx| WorkflowSettings::new(scope, project, Some(store), cx)),
        )
        .unwrap()
    });
    cx.run_until_parked();
    cx.refresh().unwrap();
    cx.run_until_parked();
    window
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn data(window: &WindowHandle<WorkflowSettings>, cx: &mut VisualTestContext) -> Data {
    window.read_with(cx, |view, _| view.data().clone()).unwrap()
}

fn reload(
    cx: &mut TestAppContext,
    scope: Scope,
    project: &str,
    store: &Database,
) -> Entity<WorkflowSettings> {
    let store = store.clone();
    let project = project.to_owned();
    let view = cx.new(|cx| WorkflowSettings::new(scope, project, Some(store), cx));
    cx.run_until_parked();
    view
}

fn effective_template(
    view: &Entity<WorkflowSettings>,
    scope: Scope,
    cx: &mut TestAppContext,
) -> String {
    view.read_with(cx, |view, _| {
        view.data().resolved(scope).template.value.clone().unwrap()
    })
}

#[gpui::test]
fn rows_show_inherit_override_reset_and_off(cx: &mut TestAppContext) {
    init(cx);
    let sandbox = Sandbox::new("rows");
    let store = sandbox.store();
    sandbox.seed(&store);
    let alpha = sandbox.project("alpha");
    let window = open(cx, Scope::Project, &alpha, &store, 700.);
    let cx = &mut VisualTestContext::from_window(window.into(), cx);

    // Inheriting: the effective value is the global one, with no way to "inherit again".
    assert!(cx.debug_bounds("workflow-template-summary").is_some());
    assert!(cx.debug_bounds("workflow-template-reset").is_none());
    let status = data(&window, cx).status(Scope::Project, Key::Template);
    assert_eq!(
        (status.origin, status.overridden),
        ("Inherited from global", false)
    );
    assert_eq!(
        data(&window, cx)
            .resolved(Scope::Project)
            .template
            .value
            .as_deref(),
        Some("team")
    );
    // Details stay closed until asked for.
    assert!(
        cx.debug_bounds("workflow-template-builtin:default")
            .is_none()
    );

    // Override: pick another template here.
    click(cx, "workflow-template");
    click(cx, "workflow-template-builtin:default");
    assert!(cx.debug_bounds("workflow-template-reset").is_some());
    let d = data(&window, cx);
    assert_eq!(
        d.status(Scope::Project, Key::Template).origin,
        "This project"
    );
    assert_eq!(
        d.resolved(Scope::Project).template.value.as_deref(),
        Some("builtin:default")
    );
    assert_eq!(d.global.shared.template, Setting::Value("team".into()));

    // The preview opens on request and is rendered from the chosen template.
    assert!(cx.debug_bounds("workflow-template-preview").is_none());
    click(cx, "workflow-template-preview-toggle");
    assert!(cx.debug_bounds("workflow-template-preview").is_some());

    // Inherit again.
    click(cx, "workflow-template-reset");
    assert!(cx.debug_bounds("workflow-template-reset").is_none());
    assert_eq!(
        data(&window, cx)
            .resolved(Scope::Project)
            .template
            .value
            .as_deref(),
        Some("team")
    );
    assert!(data(&window, cx).project.shared.template.is_inherit());

    // Off is its own state: the project is off while global stays on.
    assert!(data(&window, cx).resolved(Scope::Project).is_enabled());
    click(cx, "workflow-enabled-switch");
    let d = data(&window, cx);
    assert!(!d.resolved(Scope::Project).is_enabled());
    assert!(d.status(Scope::Project, Key::Enabled).disabled);
    assert_eq!(d.project.shared.enabled, Setting::Disabled);
    assert_eq!(d.global.shared.enabled, Setting::Value(true));
    assert!(cx.debug_bounds("workflow-enabled-reset").is_some());
    click(cx, "workflow-enabled-reset");
    assert!(data(&window, cx).resolved(Scope::Project).is_enabled());

    // Turning a setting off differs from inheriting, and limits cannot be turned off.
    click(cx, "workflow-retries");
    click(cx, "workflow-retries-off");
    let d = data(&window, cx);
    assert_eq!(d.project.shared.retries, Setting::Disabled);
    assert!(d.resolved(Scope::Project).retries.disabled);
    click(cx, "workflow-limits");
    assert!(cx.debug_bounds("workflow-limits-off").is_none());
    assert!(cx.debug_bounds("workflow-agents-dec").is_some());
}

#[gpui::test]
fn project_only_rows_exist_only_for_a_project(cx: &mut TestAppContext) {
    init(cx);
    let sandbox = Sandbox::new("only");
    let store = sandbox.store();
    sandbox.seed(&store);
    let global = open(cx, Scope::Global, "", &store, 900.);
    {
        let cx = &mut VisualTestContext::from_window(global.into(), cx);
        assert!(cx.debug_bounds("workflow-template").is_some());
        for row in ["workflow-paths", "workflow-tests", "workflow-jira"] {
            assert!(cx.debug_bounds(row).is_none(), "{row}");
        }
    }
    let project = open(cx, Scope::Project, &sandbox.project("alpha"), &store, 900.);
    let cx = &mut VisualTestContext::from_window(project.into(), cx);
    for row in ["workflow-paths", "workflow-tests", "workflow-jira"] {
        assert!(cx.debug_bounds(row).is_some(), "{row}");
    }
}

#[gpui::test]
fn a_global_template_change_reaches_only_inheriting_projects(cx: &mut TestAppContext) {
    init(cx);
    let sandbox = Sandbox::new("global");
    let store = sandbox.store();
    sandbox.seed(&store);
    let (alpha, beta) = (sandbox.project("alpha"), sandbox.project("beta"));

    // Global is "team". beta picks "lean" for itself; alpha changes nothing.
    let window = open(cx, Scope::Project, &beta, &store, 900.);
    {
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        click(cx, "workflow-template");
        click(cx, "workflow-template-lean");
    }
    let alpha_view = reload(cx, Scope::Project, &alpha, &store);
    let beta_view = reload(cx, Scope::Project, &beta, &store);
    assert_eq!(effective_template(&alpha_view, Scope::Project, cx), "team");
    assert_eq!(effective_template(&beta_view, Scope::Project, cx), "lean");

    // The global default changes in General settings.
    let window = open(cx, Scope::Global, "", &store, 900.);
    {
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        assert_eq!(
            data(&window, cx)
                .status(Scope::Global, Key::Template)
                .origin,
            "Customized"
        );
        click(cx, "workflow-template");
        click(cx, "workflow-template-builtin:default");
        assert_eq!(
            data(&window, cx).global.shared.template,
            Setting::Value("builtin:default".into())
        );
    }
    let alpha_view = reload(cx, Scope::Project, &alpha, &store);
    let beta_view = reload(cx, Scope::Project, &beta, &store);
    assert_eq!(
        effective_template(&alpha_view, Scope::Project, cx),
        "builtin:default"
    );
    assert_eq!(effective_template(&beta_view, Scope::Project, cx), "lean");
    let origin = |view: &Entity<WorkflowSettings>, cx: &mut TestAppContext| {
        view.read_with(cx, |v, _| {
            v.data().status(Scope::Project, Key::Template).origin
        })
    };
    assert_eq!(origin(&alpha_view, cx), "Inherited from global");
    assert_eq!(origin(&beta_view, cx), "This project");

    // beta inherits again and follows global.
    let window = open(cx, Scope::Project, &beta, &store, 900.);
    {
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        click(cx, "workflow-template-reset");
    }
    let beta_view = reload(cx, Scope::Project, &beta, &store);
    assert_eq!(
        effective_template(&beta_view, Scope::Project, cx),
        "builtin:default"
    );
    assert_eq!(origin(&beta_view, cx), "Inherited from global");
}

#[gpui::test]
fn settings_survive_a_restart_and_leave_user_settings_alone(cx: &mut TestAppContext) {
    init(cx);
    let sandbox = Sandbox::new("persist");
    let alpha = sandbox.project("alpha");
    {
        let store = sandbox.store();
        sandbox.seed(&store);
        {
            let db = store.lock().unwrap();
            db.save_setting("default-model", "user-model").unwrap();
            db.save_setting("provider-accounts-note", "keep").unwrap();
        }
        let window = open(cx, Scope::Project, &alpha, &store, 900.);
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        // Limits and a role through the controls.
        click(cx, "workflow-limits");
        click(cx, "workflow-agents-dec");
        click(cx, "workflow-roles");
        click(cx, "workflow-role-review");
        click(cx, "workflow-role-review-harness-codex");
        // A path, a test command and the Jira key through the fields.
        click(cx, "workflow-paths");
        window
            .update(cx, |view, _, cx| {
                view.path_field
                    .update(cx, |i, cx| i.set_text("src/".into(), cx));
                view.add_path(cx);
            })
            .unwrap();
        window
            .update(cx, |view, _, cx| {
                view.test_id
                    .update(cx, |i, cx| i.set_text("unit".into(), cx));
                view.test_command
                    .update(cx, |i, cx| i.set_text("cargo test".into(), cx));
                view.add_test(cx);
                view.jira_key
                    .update(cx, |i, cx| i.set_text("app".into(), cx));
                view.set_jira(Some("APP".into()), cx);
            })
            .unwrap();
        cx.run_until_parked();
        // A path that escapes the project is refused and reported.
        window
            .update(cx, |view, _, cx| {
                view.path_field
                    .update(cx, |i, cx| i.set_text("../x".into(), cx));
                view.add_path(cx);
            })
            .unwrap();
        assert!(window.read_with(cx, |v, _| v.problem().is_some()).unwrap());
    }

    // A new process: a new store connection and a new view.
    let store = sandbox.store();
    let view = reload(cx, Scope::Project, &alpha, &store);
    view.read_with(cx, |view, _| {
        let project = &view.data().project;
        assert_eq!(
            project.shared.limits,
            Setting::Value(workflow::settings::Limits {
                max_agents: 3,
                ticket_minutes: 60,
            })
        );
        let review = project.shared.roles.get(Role::Review);
        assert_eq!(
            review,
            &Setting::Value(workflow::settings::RoleAssignment {
                harness: "codex".into(),
                model: None,
            })
        );
        assert!(project.shared.roles.get(Role::Design).is_inherit());
        assert_eq!(project.paths, vec!["src".to_string()]);
        assert_eq!(project.test_commands.len(), 1);
        assert!(project.test_commands[0].mandatory);
        assert_eq!(project.jira_project.as_deref(), Some("APP"));
        assert!(view.data().project.validate().is_empty());
    });
    let db = store.lock().unwrap();
    assert!(
        db.setting(&workflow::store::project_key(Path::new(&alpha)))
            .unwrap()
            .is_some()
    );
    // Model and provider settings were never written.
    assert_eq!(
        db.setting("default-model").unwrap().as_deref(),
        Some("user-model")
    );
    assert_eq!(
        db.setting("provider-accounts-note").unwrap().as_deref(),
        Some("keep")
    );
    // beta was never touched.
    assert!(
        db.setting(&workflow::store::project_key(&sandbox.root.join("beta")))
            .unwrap()
            .is_none()
    );
}

#[gpui::test]
fn the_dialog_keeps_its_size_while_rows_open(cx: &mut TestAppContext) {
    init(cx);
    let sandbox = Sandbox::new("dialog");
    let store = sandbox.store();
    sandbox.seed(&store);
    let alpha = sandbox.project("alpha");
    let window = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(700.), px(800.)),
                ))),
                ..Default::default()
            },
            |_, cx| {
                let settings = cx.new(|cx| {
                    WorkflowSettings::new(Scope::Project, alpha.clone(), Some(store.clone()), cx)
                });
                cx.new(|cx| WorkflowDialog::new("alpha".into(), settings, cx))
            },
        )
        .unwrap()
    });
    cx.run_until_parked();
    cx.refresh().unwrap();
    cx.run_until_parked();
    let cx = &mut VisualTestContext::from_window(window.into(), cx);
    let before = cx.debug_bounds("workflow-dialog").unwrap();
    click(cx, "workflow-roles");
    click(cx, "workflow-role-implement");
    click(cx, "workflow-tests");
    let after = cx.debug_bounds("workflow-dialog").unwrap();
    assert_eq!(before.size, after.size);
    assert!(after.bottom() <= px(800.));
    // Rows never spill past the dialog on a narrow window.
    let row = cx.debug_bounds("workflow-limits").unwrap();
    assert!(row.right() <= after.right());
}

#[gpui::test]
fn escape_closes_the_dialog(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};
    init(cx);
    let sandbox = Sandbox::new("keys");
    let store = sandbox.store();
    sandbox.seed(&store);
    let alpha = sandbox.project("alpha");
    let closed = Rc::new(Cell::new(0));
    let window = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(700.), px(800.)),
                ))),
                ..Default::default()
            },
            |_, cx| {
                let settings = cx.new(|cx| {
                    WorkflowSettings::new(Scope::Project, alpha.clone(), Some(store.clone()), cx)
                });
                let dialog = cx.new(|cx| WorkflowDialog::new("alpha".into(), settings, cx));
                let closed = closed.clone();
                cx.subscribe(&dialog, move |_, _: &super::dialog::Close, _| {
                    closed.set(closed.get() + 1)
                })
                .detach();
                dialog
            },
        )
        .unwrap()
    });
    cx.run_until_parked();
    cx.refresh().unwrap();
    cx.run_until_parked();
    let cx = &mut VisualTestContext::from_window(window.into(), cx);
    // Escape from the dialog itself closes it.
    window
        .update(cx, |dialog, window, cx| {
            window.focus(&dialog.focus_handle(cx), cx)
        })
        .unwrap();
    // As in the window, where the shell binds Escape to `DismissMenu`: a bound
    // key never reaches the key listener, so the dialog answers the action.
    cx.update(|_, cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "escape",
            crate::shell::DismissMenu,
            None,
        )])
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(closed.get(), 1, "escape with the dialog focused");
    // And from a row that has focus after a click.
    let row = cx.debug_bounds("workflow-limits").unwrap();
    cx.simulate_click(row.center(), Modifiers::none());
    cx.simulate_keystrokes("escape");
    assert_eq!(closed.get(), 2, "escape with a row focused");
}

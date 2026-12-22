//! Archiving and deleting projects from their menu, and opening them in an
//! external editor (useProjectMenu.tsx and App.tsx's onRemoveProject).
use super::*;
use traziel_core::external_editor::{self, ExternalEditor};

impl Shell {
    /// Finds installed editors once, off the main thread; the first lookup
    /// may read the login shell's PATH.
    pub(super) fn scan_external_editors(&mut self, cx: &mut Context<Self>) {
        let work = cx
            .background_executor()
            .spawn(async { external_editor::installed() });
        cx.spawn(async move |this, cx| {
            let editors = work.await;
            let _ = this.update(cx, |this, _| this.external_editors = Some(editors));
        })
        .detach();
    }
    pub(super) fn external_editor_menu(&self, path: &str) -> MenuAction {
        let item = MenuAction::new("external-editor", "Open in editor").icon("app-window");
        let none =
            |label: &str| vec![MenuAction::new("external-editor:none", label).disabled(true)];
        if path.starts_with("remote://") {
            return item
                .disabled(true)
                .submenu(none("Remote folders stay on their host"));
        }
        match &self.external_editors {
            None => item.disabled(true).submenu(none("Looking for editors…")),
            Some(editors) if editors.is_empty() => item.submenu(none("No supported editors found")),
            Some(editors) => item.submenu(
                editors
                    .iter()
                    .map(|ExternalEditor { id, name }| {
                        MenuAction::new(format!("external-editor:{id}"), *name)
                    })
                    .collect(),
            ),
        }
    }
    pub(super) fn open_in_external_editor(
        &mut self,
        editor: &str,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let (editor, path) = (editor.to_owned(), path.to_owned());
        let work = cx
            .background_executor()
            .spawn(async move { external_editor::open(&editor, &path) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = work.await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(error);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Closes the project's tabs and drops it from the rail. Its chats stay in
    /// history, and opening the folder again (or a new chat there) restores it.
    pub(super) fn archive_project(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let archived = path.to_owned();
        self.leave_project(path, window, cx, move |this, _, cx| {
            this.workspace.archived_projects.retain(|p| p != &archived);
            this.workspace.archived_projects.insert(0, archived);
            this.persist(cx);
            this.sync_settings(cx);
            cx.notify();
        });
    }
    pub(super) fn unarchive_project(&mut self, path: &str, cx: &mut Context<Self>) {
        self.workspace.add_project(path);
        self.persist(cx);
        self.sync_settings(cx);
        cx.notify();
    }
    /// Asks before deleting every conversation in the project. The folder on
    /// disk is left alone; opening it again brings the project back empty.
    pub(super) fn confirm_delete_project(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.project_sessions(&path).len();
        let detail = match count {
            0 => String::new(),
            1 => "Its 1 saved conversation will be deleted. ".into(),
            n => format!("Its {n} saved conversations will be deleted. "),
        } + "The folder on disk stays put, and opening it again brings the project back empty.";
        let prompt = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Delete “{}”?", self.project_label(&path)),
            Some(&detail),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if prompt.await != Ok(0) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.delete_project(&path, window, cx)
            });
        })
        .detach();
    }
    pub(super) fn delete_project(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed = path.to_owned();
        self.leave_project(path, window, cx, move |this, window, cx| {
            let sessions = this.project_sessions(&removed);
            this.workspace.archived_projects.retain(|p| p != &removed);
            this.workspace.project_rail_assignments.remove(&removed);
            this.workspace.project_appearance.remove(&removed);
            this.workspace.project_focus.remove(&removed);
            this.workspace.collapsed.remove(&removed);
            this.persist(cx);
            this.sync_settings(cx);
            for id in sessions {
                this.delete_session(id, window, cx);
            }
            cx.notify();
        });
    }
    /// Asks before permanently deleting the conversation in a tab.
    pub(super) fn confirm_delete_session(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm_delete_sessions(vec![id], window, cx);
    }
    /// The same question for the sidebar's selection, asked once.
    pub(super) fn confirm_delete_sessions(
        &mut self,
        ids: Vec<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (message, detail) = match ids.as_slice() {
            [] => return,
            [id] => (
                format!(
                    "Delete “{}”?",
                    self.session_metadata(*id, cx).display_title()
                ),
                "This conversation and its saved settings will be removed permanently.",
            ),
            many => (
                format!("Delete {} conversations?", many.len()),
                "These conversations and their saved settings will be removed permanently.",
            ),
        };
        // The Delete key can ask while the row's menu is still open.
        self.close_menu(cx);
        let prompt = window.prompt(
            gpui::PromptLevel::Warning,
            &message,
            Some(detail),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if prompt.await != Ok(0) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                for id in ids {
                    this.delete_session(id, window, cx);
                }
            });
        })
        .detach();
    }

    fn project_sessions(&self, path: &str) -> Vec<i64> {
        self.session_summaries
            .values()
            .filter(|summary| summary.cwd == path)
            .map(|summary| summary.id)
            .collect()
    }
    /// Closes the project's panes and moves to another project if it was
    /// current, then runs `then`. Nothing changes if something blocks it or
    /// the user keeps a running terminal.
    fn leave_project(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.reviews.iter().any(|(pane, review)| {
            let owner = self.workspace.session_for_pane(*pane);
            self.session_summaries
                .get(&owner)
                .is_some_and(|s| s.cwd == path)
                && review.read(cx).unsaved_files(cx)
        }) {
            self.error = Some("Save the file edits open in this project first".into());
            cx.notify();
            return;
        }
        let panes = self.project_panes(path);
        let path = path.to_owned();
        self.confirm_close_terminal_panes(&panes, window, cx, move |this, window, cx| {
            this.finish_leave_project(&path, window, cx);
            then(this, window, cx);
        });
    }
    fn project_panes(&self, path: &str) -> Vec<i64> {
        let sessions: HashSet<i64> = self.project_sessions(path).into_iter().collect();
        self.workspace
            .open_sessions()
            .into_iter()
            .filter(|pane| sessions.contains(&self.workspace.session_for_pane(*pane)))
            .collect()
    }
    fn finish_leave_project(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Leave first: closing the current project's last tab would start a
        // blank session in it, which puts the project back.
        self.workspace.projects.retain(|p| p != path);
        self.workspace.project_rail_pinned.remove(path);
        if self.workspace.project == path {
            let next = self
                .workspace
                .projects
                .first()
                .cloned()
                .unwrap_or_else(|| std::env::var("HOME").unwrap_or_else(|_| "/".into()));
            if !self.workspace.projects.contains(&next) {
                self.workspace.add_project(&next);
            }
            self.select_project(next, window, cx);
        }
        let panes = self.project_panes(path);
        let tabs: Vec<_> = self
            .workspace
            .tabs
            .iter()
            .filter(|tab| {
                self.workspace
                    .layout(**tab)
                    .leaf_ids()
                    .iter()
                    .all(|pane| panes.contains(pane))
            })
            .map(|tab| TitleTab::Session(*tab))
            .collect();
        self.finish_close_title_tabs(&tabs, None, window, cx);
        // Panes split into another project's tab.
        for pane in panes {
            if self.workspace.tab_of(pane).is_some() {
                self.finish_close_pane(pane, window, cx);
            }
        }
        self.persist(cx);
    }
}

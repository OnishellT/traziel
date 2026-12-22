//! Importing a profile: Settings leaves the request and the app
//! restarts, because the copy is made before the database is open.
use crate::settings::{SettingsEvent, SettingsView, widgets::secondary_button};
use crate::theme::*;
use gpui::{AnyElement, Context, div, prelude::*, px};
use traziel_core::store::{IMPORT_ERROR_KEY, ImportReport, REPORT_KEY, Store, source_database};

/// What the last import did, or why it failed.
pub(crate) fn last_import(store: &Store) -> Option<Result<ImportReport, String>> {
    let read = |key| store.setting(key).ok().flatten().filter(|v| !v.is_empty());
    if let Some(error) = read(IMPORT_ERROR_KEY) {
        return Some(Err(error));
    }
    serde_json::from_str(&read(REPORT_KEY)?).ok().map(Ok)
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The row's text: what was copied and what the user still has to connect.
fn summary(last: Option<&Result<ImportReport, String>>) -> String {
    match last {
        None => "Traziel restarts to copy conversations, projects, settings and engineering runs. The source is only read.".into(),
        Some(Err(error)) => format!("Import interrupted. Some data may have been copied. Check before retrying. {error}"),
        Some(Ok(report)) => {
            let mut text = format!("Copied {}", count(report.sessions, "conversation"));
            if report.runs > 0 {
                text += &format!(" and {}", count(report.runs, "engineering run"));
            }
            if report.existing > 0 {
                text += &format!("; {} already here", report.existing);
            }
            text += ". Importing again adds only what is new.";
            if !report.reconnect.is_empty() {
                text += &format!(
                    " Credentials are not copied, connect again: {}.",
                    report.reconnect.join(", ")
                );
            }
            text
        }
    }
}

impl SettingsView {
    pub(super) fn import_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let last = self.ctx.store.as_ref().and_then(|store| {
            crate::runtime::locked(&store.0)
                .ok()
                .and_then(|store| last_import(&store))
        });
        let known = source_database();

        self.row(
            Some("import-profile"),
            false,
            "Import profile",
            Some(summary(last.as_ref()).into()),
            vec![
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when_some(known, |d, known| {
                        d.child(
                            secondary_button("import-profile", "Import and restart", false, false)
                                .child(icon("arrow-down-circle", 14.).text_color(content(0.7)))
                                .child("Import and restart")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(SettingsEvent::ImportProfile(known.clone()))
                                })),
                        )
                    })
                    .child(
                        secondary_button("import-profile-file", "Choose a database", false, false)
                            .child("Choose\u{2026}")
                            .on_click(cx.listener(|this, _, _, cx| this.choose_import(cx))),
                    )
                    .into_any_element(),
            ],
        )
    }

    fn choose_import(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a profile database".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |_, cx| cx.emit(SettingsEvent::ImportProfile(path)));
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_says_what_was_copied_and_what_needs_connecting_again() {
        assert!(summary(None).contains("only read"));
        let report = ImportReport {
            source: "/x".into(),
            sessions: 1,
            existing: 3,
            runs: 2,
            reconnect: vec!["Jira".into(), "Codex account".into()],
        };
        let text = summary(Some(&Ok(report)));
        assert!(
            text.starts_with("Copied 1 conversation and 2 engineering runs; 3 already here."),
            "{text}"
        );
        assert!(
            text.ends_with("connect again: Jira, Codex account."),
            "{text}"
        );
        assert!(summary(Some(&Err("no such file".into()))).contains("no such file"));
    }
}

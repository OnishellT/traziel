//! Whether sending in a project starts the engineering workflow, and what the
//! design chat is told about the project. The answer is read off the UI
//! thread (settings, template, project documents) and cached by project, so
//! the composer decides at once and a disabled workflow costs one lookup.
//! Saving a workflow setting calls [`invalidate`], so the next send sees it.
use crate::runtime::{Database, locked};
use gpui::{App, Global};
use std::{collections::HashMap, path::Path, sync::Arc};
use traziel_core::workflow::{
    flow,
    settings::Resolved,
    spec::discover_references,
    template::{self, TemplateVersion},
};

/// What an enabled project contributes to the design chat.
#[derive(Clone, Debug)]
pub(crate) struct Context {
    pub resolved: Resolved,
    pub template: TemplateVersion,
    /// Glossary and ADR paths, relative to the project.
    pub references: Vec<String>,
}

#[derive(Default)]
struct Gate {
    store: Option<Database>,
    /// `None`: looked up and off (or unreadable).
    projects: HashMap<String, Option<Arc<Context>>>,
}
impl Global for Gate {}

/// The project's context when the workflow is effectively on.
pub(crate) fn context(cwd: &str, cx: &App) -> Option<Arc<Context>> {
    cx.try_global::<Gate>()?.projects.get(cwd)?.clone()
}

/// Tests and fixtures set the answer directly.
#[cfg(test)]
pub(crate) fn set(cwd: &str, context: Option<Context>, cx: &mut App) {
    if cx.try_global::<Gate>().is_none() {
        cx.set_global(Gate::default());
    }
    cx.global_mut::<Gate>()
        .projects
        .insert(cwd.to_owned(), context.map(Arc::new));
}

/// Reads the project's settings again, off the UI thread.
pub(crate) fn refresh(cwd: &str, store: &Database, cx: &mut App) {
    if cx.try_global::<Gate>().is_none() {
        cx.set_global(Gate::default());
    }
    cx.global_mut::<Gate>().store = Some(store.clone());
    let (store, key) = (store.clone(), cwd.to_owned());
    let work = {
        let (store, key) = (store.clone(), key.clone());
        cx.background_executor()
            .spawn(async move { load(&store, &key) })
    };
    cx.spawn(async move |cx| {
        let loaded = work.await.ok().flatten().map(Arc::new);
        cx.update(|cx| {
            if cx.try_global::<Gate>().is_some() {
                cx.global_mut::<Gate>().projects.insert(key, loaded);
            }
        });
    })
    .detach();
}

/// A workflow setting changed: every known project is read again.
pub(crate) fn invalidate(cx: &mut App) {
    let Some(gate) = cx.try_global::<Gate>() else {
        return;
    };
    let (Some(store), keys) = (
        gate.store.clone(),
        gate.projects.keys().cloned().collect::<Vec<_>>(),
    ) else {
        return;
    };
    for key in keys {
        refresh(&key, &store, cx);
    }
}

/// Blocking: `None` when the workflow is off for the project.
pub(crate) fn load(store: &Database, cwd: &str) -> Result<Option<Context>, String> {
    let (resolved, template) = {
        let store = locked(store)?;
        let resolved = flow::resolved(&store, Path::new(cwd))?;
        if !resolved.is_enabled() {
            return Ok(None);
        }
        let id = resolved
            .template
            .value
            .clone()
            .unwrap_or_else(|| template::BUILTIN_ID.into());
        let template = traziel_core::workflow::store::templates(&store)?
            .latest(&id)
            .unwrap_or_else(template::builtin);
        (resolved, template)
    };
    Ok(Some(Context {
        references: references(Path::new(cwd)),
        resolved,
        template,
    }))
}

/// The glossary and ADR files a project keeps in the usual places; a shallow
/// look, bounded, never reading file contents.
fn references(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    for name in ["GLOSSARY.md", "docs/GLOSSARY.md"] {
        if root.join(name).is_file() {
            files.push(name.to_owned());
        }
    }
    for dir in ["docs/adr", "adr", "docs/adrs"] {
        if let Ok(entries) = std::fs::read_dir(root.join(dir)) {
            for entry in entries.flatten().take(200) {
                if let Some(name) = entry.file_name().to_str() {
                    files.push(format!("{dir}/{name}"));
                }
            }
        }
    }
    discover_references(&files)
        .into_iter()
        .take(12)
        .map(|r| r.path)
        .collect()
}

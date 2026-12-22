//! Reviewable orchestration plans. Workers share a checkout; overlapping scopes
//! are serialized even when they have no explicit dependency.
use crate::workflow::measure::Measure;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Component, Path},
};

/// orchestrationSummary.ts: what the sidebar shows of a lead's run, kept after
/// it ends so the lead still lists its agents.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Summary {
    pub tasks: Vec<SummaryTask>,
    /// The run is still dispatching or waiting on its workers.
    pub live: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SummaryTask {
    pub session: Option<i64>,
    pub title: String,
    pub provider: String,
    pub model: Option<String>,
    /// queued, running, handed (a workflow ticket handed in, checks pending),
    /// review, completed, failed or blocked.
    pub status: String,
    /// Who works when the task is a workflow ticket (for example Implement).
    pub role: Option<String>,
    /// What holds it back, in words; kept so a restart still says why.
    pub blocker: Option<String>,
}
impl SummaryTask {
    /// orchestrationTaskLabel, given whether the worker needs input.
    pub fn label(&self, summary: &Summary, needs_input: bool) -> &'static str {
        if needs_input {
            return "Needs input";
        }
        if !summary.live && matches!(self.status.as_str(), "running" | "queued") {
            return "Saved";
        }
        match self.status.as_str() {
            "queued" => "Queued",
            "running" => "Working",
            // A workflow ticket completes only when the engine verified it; a
            // plain orchestrator worker only says its agent ended its turn.
            "completed" if self.role.is_some() => "Verified",
            "completed" => "Finished by agent",
            "handed" => "Checks pending",
            "stale" => "Another version was checked",
            "review" => "In review",
            "failed" => "Failed",
            // A ticket handed to the user is told apart from any other block.
            "blocked"
                if self
                    .blocker
                    .as_deref()
                    .is_some_and(|b| b.starts_with("Needs you")) =>
            {
                "Needs you"
            }
            "blocked" => "Needs review",
            _ => "Queued",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub files: Vec<String>,
    #[serde(default, alias = "dependsOn")]
    pub depends_on: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub title: String,
    pub summary: String,
    pub tasks: Vec<Task>,
}
pub const INSTRUCTIONS: &str = r#"Prepare an orchestration plan for the user's request. Inspect the project with read-only tools. Do not edit or launch workers yet. The user will review and start the plan in Traziel.
Return a short explanation followed by exactly one JSON block between <traziel_orchestration> and </traziel_orchestration>.
Schema: {"title":"short title","summary":"approach","tasks":[{"id":"task-1","title":"assignment title","prompt":"complete self-contained instructions, validation and expected report","files":["src/path"],"depends_on":[]}]}
Use 1 to 12 assignments, unique ASCII IDs, exact project-relative file or directory scopes ('.' for the whole project), and dependency IDs. Independent assignments may run concurrently (up to four); overlapping scopes run serially. Each worker uses this session's provider, model and access policy. Include verification in the assignments. Never claim that workers have already started."#;
pub fn parse(text: &str) -> Result<Plan, String> {
    let body = crate::legacy::tagged(text, "traziel_orchestration")
        .ok_or("The response did not include a task plan. Retry Orchestrator to prepare one.")?;
    if body.len() > 256 * 1024 {
        return Err("Task plan is too large.".into());
    }
    let plan: Plan =
        serde_json::from_str(body.trim()).map_err(|e| format!("Invalid task plan: {e}"))?;
    validate(&plan)?;
    Ok(plan)
}
pub fn validate(plan: &Plan) -> Result<(), String> {
    if plan.title.trim().is_empty()
        || plan.title.len() > 160
        || plan.summary.len() > 4_000
        || plan.tasks.is_empty()
        || plan.tasks.len() > 12
    {
        return Err("Provide a title and 1–12 assignments.".into());
    }
    let mut ids = HashSet::new();
    for task in &plan.tasks {
        if task.id.is_empty()
            || task.id.len() > 64
            || !task
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || !ids.insert(task.id.as_str())
        {
            return Err(
                "Task IDs must be unique and contain only letters, numbers, '-' and '_'.".into(),
            );
        }
        if task.title.trim().is_empty()
            || task.title.len() > 160
            || task.prompt.trim().is_empty()
            || task.prompt.len() > 30_000
            || task.files.is_empty()
            || task.files.len() > 64
            || task.depends_on.len() > 12
        {
            return Err(format!(
                "Assignment {} needs a title, instructions and file scopes.",
                task.id
            ));
        }
        for file in &task.files {
            validate_scope(file)?;
        }
    }
    validate_dependencies(
        plan.tasks
            .iter()
            .map(|t| (t.id.as_str(), t.depends_on.as_slice())),
    )
}
/// A project-relative scope that cannot escape the project.
pub fn validate_scope(file: &str) -> Result<(), String> {
    if file.trim().is_empty()
        || file.len() > 512
        || file.contains('\\')
        || file.contains(':')
        || Path::new(file).is_absolute()
        || Path::new(file).components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("Invalid file scope: {file}"));
    }
    Ok(())
}
/// Every dependency names a known node and there is no cycle.
pub fn validate_dependencies<'a>(
    nodes: impl IntoIterator<Item = (&'a str, &'a [String])>,
) -> Result<(), String> {
    let nodes: Vec<_> = nodes.into_iter().collect();
    let mut completed = HashSet::new();
    loop {
        let before = completed.len();
        for (id, deps) in &nodes {
            if deps.iter().all(|dep| completed.contains(dep.as_str())) {
                completed.insert(*id);
            }
        }
        if completed.len() == nodes.len() {
            return Ok(());
        }
        if completed.len() == before {
            return Err("Task dependencies contain a cycle or unknown task ID.".into());
        }
    }
}
/// A project-relative path in its one comparable form: its components, with
/// `.`, empty components (`//`, a trailing `/`) and a leading `./` gone. `[]`
/// is the whole project. A path that escapes the project is an error.
pub fn normalize_scope(raw: &str) -> Result<Vec<String>, String> {
    // Whitespace around a scope is not part of its name: `" src "` is `src`.
    let raw = raw.trim();
    validate_scope(raw)?;
    Ok(Path::new(raw)
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect())
}

/// How two scopes relate once they are in their comparable form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    /// One contains the other (or they are the same).
    Overlap,
    /// They share no file.
    Apart,
    /// They might be the same place and nobody can tell: names that differ
    /// only in case (a case-insensitive file system), a path that leaves the
    /// project through an alias, or one that cannot be understood. Work on
    /// the pair is serialized.
    Uncertain,
}

/// A scope in its resolved form: the project's own components, and whether
/// the resolution left a doubt.
struct Resolved {
    parts: Vec<String>,
    doubt: bool,
}

/// `raw` against `root`: lexical normalization first; then, as far as the
/// path exists, symlinks and aliases inside the project are followed (a new
/// file keeps the resolved directory it will be created in plus its own
/// name). Without a root, or when the root does not exist, only the lexical
/// form is available.
fn resolve(root: Option<&Path>, raw: &str) -> Resolved {
    let raw = raw.trim();
    let inside_root = root
        .and_then(|root| Path::new(raw).strip_prefix(root).ok())
        .map(|rest| rest.to_string_lossy().into_owned());
    let text = inside_root.as_deref().unwrap_or(raw);
    let Ok(parts) = normalize_scope(if text.is_empty() { "." } else { text }) else {
        return Resolved {
            parts: Vec::new(),
            doubt: true,
        };
    };
    let Some(real_root) = root.and_then(|r| std::fs::canonicalize(r).ok()) else {
        return Resolved {
            parts,
            doubt: false,
        };
    };
    // The longest prefix that exists decides where the path really is.
    for known in (0..=parts.len()).rev() {
        let mut path = real_root.clone();
        path.extend(&parts[..known]);
        if std::fs::symlink_metadata(&path).is_err() {
            continue;
        }
        let Ok(real) = std::fs::canonicalize(&path) else {
            // A broken link or a loop: where it leads is unknown.
            return Resolved { parts, doubt: true };
        };
        let Ok(inside) = real.strip_prefix(&real_root) else {
            return Resolved { parts, doubt: true };
        };
        let mut out: Vec<String> = inside
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        out.extend(parts[known..].iter().cloned());
        return Resolved {
            parts: out,
            doubt: false,
        };
    }
    Resolved { parts, doubt: true }
}

/// How scopes `a` and `b` (project-relative, `root` is the project) relate.
pub fn relation(root: Option<&Path>, a: &str, b: &str) -> Relation {
    let (a, b) = (resolve(root, a), resolve(root, b));
    if a.doubt || b.doubt {
        return Relation::Uncertain;
    }
    let shared = a.parts.len().min(b.parts.len());
    let (head_a, head_b) = (&a.parts[..shared], &b.parts[..shared]);
    if head_a == head_b {
        return Relation::Overlap;
    }
    let fold = |s: &String| s.to_lowercase();
    if head_a.iter().map(fold).eq(head_b.iter().map(fold)) {
        return Relation::Uncertain;
    }
    Relation::Apart
}

/// Whether any scope of `a` and any of `b` must not be worked on together:
/// they overlap, or nobody can tell that they do not. Paths are compared in
/// their lexical form only; use [`overlaps_in`] when the project exists.
pub fn overlaps(a: &[String], b: &[String]) -> bool {
    any_overlap(None, a, b)
}

/// Like [`overlaps`], resolving symlinks and aliases that lead to the same
/// place inside `project`.
pub fn overlaps_in(project: &Path, a: &[String], b: &[String]) -> bool {
    any_overlap(Some(project), a, b)
}

fn any_overlap(root: Option<&Path>, a: &[String], b: &[String]) -> bool {
    a.iter()
        .any(|a| b.iter().any(|b| relation(root, a, b) != Relation::Apart))
}
/// The files among `touched` (absolute or project-relative) that an edit by a
/// worker had no declared scope for. A path outside the project is not about
/// the scope; one inside it is covered only when some scope certainly holds
/// it, so a doubtful equivalence is reported as outside too. An empty scope
/// declares nothing, so nothing is outside it.
pub fn outside_scope(project: &Path, scope: &[String], touched: &[String]) -> Vec<String> {
    if scope.is_empty() {
        return Vec::new();
    }
    let roots: Vec<std::path::PathBuf> = std::iter::once(project.to_path_buf())
        .chain(std::fs::canonicalize(project).ok())
        .collect();
    let mut out: Vec<String> = Vec::new();
    for path in touched {
        let raw = Path::new(path);
        let relative = if raw.is_absolute() {
            match roots.iter().find_map(|r| raw.strip_prefix(r).ok()) {
                Some(rest) => crate::scm::path_to_js(rest),
                None => continue,
            }
        } else {
            path.clone()
        };
        let covered = scope
            .iter()
            .any(|s| relation(Some(project), &relative, s) == Relation::Overlap);
        if !covered && !out.contains(&relative) {
            out.push(relative);
        }
    }
    out
}

/// How many unfinished tasks wait for `id`, directly or further down the
/// chain. `tasks` are `(id, depends_on, finished)`. One implementation for the
/// orchestrator's plans and the workflow's tickets.
pub fn held_back<'a>(
    tasks: impl Iterator<Item = (&'a str, &'a [String], bool)> + Clone,
    id: &str,
) -> usize {
    let mut held: Vec<&str> = Vec::new();
    let mut queue = vec![id];
    while let Some(next) = queue.pop() {
        for (task, deps, finished) in tasks.clone() {
            if !finished && deps.iter().any(|d| d == next) && !held.contains(&task) {
                held.push(task);
                queue.push(task);
            }
        }
    }
    held.len()
}
/// A finished assignment, as the ones that depend on it are told of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Finished {
    pub id: String,
    pub title: String,
    pub report: String,
    pub depends_on: Vec<String>,
    /// Where the whole report is kept, when it was written down.
    pub path: Option<String>,
}

/// What an assignment's worker is told. Only the assignments it depends on
/// directly contribute their reports, each bounded; the ones further up the
/// chain are named with where their full report is, and the rest of the plan
/// is not mentioned. The count says what was sent, for the local record.
pub fn worker_prompt(task: &Task, finished: &[Finished]) -> (String, Measure) {
    use crate::workflow::context::{indirect, summarize};
    let found = |id: &str| finished.iter().find(|f| f.id == id);
    let mut included: Vec<String> = Vec::new();
    let mut direct = String::new();
    for f in task.depends_on.iter().filter_map(|id| found(id)) {
        let summary = summarize(&f.report);
        direct += &format!(
            "\n- {} {}:\n  {}",
            f.id,
            f.title,
            summary.replace('\n', "\n  ")
        );
        if let Some(path) = &f.path {
            direct += &format!("\n  (full report: {path})");
        }
        included.push(summary);
    }
    let mut far = String::new();
    let mut referenced = 0;
    for f in indirect(&task.depends_on, |id| {
        found(id).map(|f| f.depends_on.as_slice())
    })
    .iter()
    .filter_map(|id| found(id))
    {
        referenced += 1;
        far += &format!(
            "\n- {} {}: {}",
            f.id,
            f.title,
            f.path.as_deref().unwrap_or("full report not kept")
        );
    }
    let mut prompt = format!(
        "You are completing assignment {} in a Traziel orchestration.\n{}\n\n{}\n\nWrite only within these project-relative scopes: {}. Other agents may work in this checkout; preserve their changes and do not reset the repository. If you need a change outside your scopes, report the blocker. Run focused checks and report your changes, validation and any remaining issues.",
        task.id,
        task.title,
        task.prompt,
        task.files.join(", "),
    );
    if !direct.is_empty() {
        prompt += &format!("\n\nReports of the assignments this one depends on:{direct}");
    }
    if !far.is_empty() {
        prompt += &format!(
            "\n\nEarlier reports further up the chain are not repeated; read one only if you need a decision from it:{far}"
        );
    }
    let included: Vec<&str> = included.iter().map(String::as_str).collect();
    let measure = Measure::of(&prompt, &included, referenced);
    (prompt, measure)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn task(id: &str, deps: &[&str], file: &str) -> Task {
        Task {
            id: id.into(),
            title: id.into(),
            prompt: "Work".into(),
            files: vec![file.into()],
            depends_on: deps.iter().map(|s| (*s).into()).collect(),
        }
    }
    #[test]
    fn a_ticket_handed_to_the_user_is_told_apart_from_any_other_block_in_the_sidebar() {
        let summary = Summary {
            live: true,
            tasks: Vec::new(),
        };
        let blocked = |blocker: Option<&str>| SummaryTask {
            status: "blocked".into(),
            blocker: blocker.map(str::to_owned),
            ..SummaryTask::default()
        };
        assert_eq!(
            blocked(Some("Needs you: retries exhausted after 3 attempts")).label(&summary, false),
            "Needs you"
        );
        assert_eq!(blocked(None).label(&summary, false), "Needs review");
        assert_eq!(
            blocked(Some("dependency a was cancelled")).label(&summary, false),
            "Needs review"
        );
    }
    fn finished(id: &str, deps: &[&str], report: &str) -> Finished {
        Finished {
            id: id.into(),
            title: format!("Title {id}"),
            report: report.into(),
            depends_on: deps.iter().map(|s| (*s).into()).collect(),
            path: Some(format!("/reports/{id}.txt")),
        }
    }

    #[test]
    fn a_worker_gets_only_its_direct_dependencies_bounded_and_the_rest_by_path() {
        let done = [
            finished("a", &[], "REPORT-A"),
            finished("b", &["a"], "REPORT-B"),
            finished("x", &[], "REPORT-X"),
            finished("big", &[], &"z".repeat(12_000)),
        ];
        // c depends on b (and so, further up, on a); x and big are strangers.
        let (prompt, m) = worker_prompt(&task("c", &["b"], "src/c"), &done);
        assert!(prompt.contains("REPORT-B"), "{prompt}");
        assert!(!prompt.contains("REPORT-A"), "{prompt}");
        assert!(!prompt.contains("REPORT-X") && !prompt.contains("/reports/x.txt"));
        assert!(prompt.contains("a Title a: /reports/a.txt"), "{prompt}");
        assert!(prompt.contains("(full report: /reports/b.txt)"));
        assert_eq!((m.reports_included, m.reports_referenced), (1, 1));
        assert_eq!(m.chars, prompt.chars().count());
        // Without dependencies nothing of the others is sent.
        let (prompt, m) = worker_prompt(&task("solo", &[], "src/s"), &done);
        assert!(!prompt.contains("REPORT") && !prompt.contains("/reports/"));
        assert!(!prompt.contains("depends on"));
        assert_eq!((m.reports_included, m.reports_referenced), (0, 0));
        // A report of 12,000 characters in one line stays within the bound.
        let (prompt, _) = worker_prompt(&task("d", &["big"], "src/d"), &done);
        assert!(prompt.chars().count() < 3_000, "{}", prompt.chars().count());
        assert!(prompt.contains("(full report: /reports/big.txt)"));
    }

    #[test]
    fn rejects_cycles_unknown_dependencies_and_scope_escapes() {
        let mut plan = Plan {
            title: "Work".into(),
            summary: String::new(),
            tasks: vec![task("a", &["b"], "src"), task("b", &["a"], "tests")],
        };
        assert!(validate(&plan).is_err());
        plan.tasks[1].depends_on.clear();
        assert!(validate(&plan).is_ok());
        plan.tasks[1].files = vec!["../elsewhere".into()];
        assert!(validate(&plan).is_err());
        assert!(overlaps(&["src".into()], &["src/main.rs".into()]));
        assert!(!overlaps(&["src".into()], &["src2/main.rs".into()]));
    }

    #[test]
    fn dependency_checks_cover_self_unknown_and_diamond_graphs() {
        let none: Vec<String> = vec![];
        let ab = vec!["a".to_string(), "b".to_string()];
        let a = vec!["a".to_string()];
        let ghost = vec!["ghost".to_string()];
        assert!(
            validate_dependencies([("a", a.as_slice())]).is_err(),
            "self"
        );
        assert!(
            validate_dependencies([("a", ghost.as_slice())]).is_err(),
            "unknown"
        );
        let diamond = [
            ("a", none.as_slice()),
            ("b", a.as_slice()),
            ("c", a.as_slice()),
            ("d", ab.as_slice()),
        ];
        assert!(validate_dependencies(diamond).is_ok());
    }

    #[test]
    fn the_whole_project_scope_overlaps_everything_and_siblings_do_not() {
        let root = vec![".".to_string()];
        assert!(overlaps(&root, &["docs".into()]));
        assert!(overlaps(&["docs".into()], &root));
        assert!(!overlaps(&["src/a".into()], &["src/b".into()]));
        assert!(validate_scope("src/a.rs").is_ok());
        assert!(validate_scope("/etc").is_err());
        assert!(validate_scope("a\\b").is_err());
    }

    fn scopes(a: &str, b: &str) -> bool {
        overlaps(&[a.into()], &[b.into()])
    }

    #[test]
    fn spellings_of_one_path_overlap_and_names_that_only_share_a_prefix_do_not() {
        for (a, b) in [
            ("./src", "src/a.rs"),
            ("src", "./src/a.rs"),
            ("src/", "src/a.rs"),
            ("src//a", "src/a/b.rs"),
            ("src/./a", "src/a"),
            (".", "src"),
            ("./", "docs/x.md"),
            ("src", "src"),
        ] {
            assert!(scopes(a, b), "{a} and {b} overlap");
            assert!(scopes(b, a), "{b} and {a} overlap");
        }
        for (a, b) in [
            ("src", "src2"),
            ("./src", "src2/a.rs"),
            ("src/a", "src/b"),
            ("src", "tests"),
            ("src/ab", "src/a"),
        ] {
            assert!(!scopes(a, b), "{a} and {b} are apart");
            assert!(!scopes(b, a), "{b} and {a} are apart");
        }
        assert_eq!(normalize_scope("./a//b/./c/").unwrap(), ["a", "b", "c"]);
        assert!(normalize_scope(".").unwrap().is_empty());
        for bad in ["../a", "a/../b", "/etc", "a\\b", ""] {
            assert!(
                normalize_scope(bad).is_err(),
                "{bad:?} is not a project path"
            );
        }
    }

    #[test]
    fn whitespace_around_a_scope_is_not_part_of_its_name() {
        for padded in [" src ", "src\t", "\nsrc\n", " ./src/ "] {
            assert_eq!(normalize_scope(padded).unwrap(), ["src"], "{padded:?}");
            assert!(scopes(padded, "src"), "{padded:?} is src");
            assert!(scopes(padded, "src/a.rs"), "{padded:?} contains src/a.rs");
            assert!(scopes("./src/a.rs", padded));
            assert_eq!(relation(None, padded, "src2"), Relation::Apart);
        }
        // A scope that is only whitespace names nothing.
        assert!(normalize_scope("  ").is_err());
        // Inside a name, whitespace stays: `a b` is not `ab`.
        assert_eq!(normalize_scope(" a b/c ").unwrap(), ["a b", "c"]);
    }

    #[test]
    fn names_that_differ_only_in_case_are_serialized_not_assumed_apart() {
        assert_eq!(relation(None, "src", "Src/a.rs"), Relation::Uncertain);
        assert!(scopes("src", "SRC"));
        assert_eq!(relation(None, "src", "src2"), Relation::Apart);
    }

    #[test]
    fn a_scope_that_cannot_be_understood_is_serialized_with_everything() {
        // Not a project-relative path: nobody can say what it touches.
        assert_eq!(relation(None, "../outside", "src"), Relation::Uncertain);
        assert_eq!(relation(None, "/etc/passwd", "src"), Relation::Uncertain);
    }

    #[cfg(unix)]
    #[test]
    fn aliases_inside_the_project_are_resolved_for_existing_paths_and_new_files() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(root.join("src/a.rs"), "").unwrap();
        std::fs::create_dir(root.join("other")).unwrap();
        symlink("src", root.join("lib")).unwrap();
        symlink("src/deep", root.join("shortcut")).unwrap();
        symlink("src/a.rs", root.join("a-link.rs")).unwrap();
        symlink("/", root.join("elsewhere")).unwrap();
        symlink("missing", root.join("broken")).unwrap();
        let apart = |a: &str, b: &str| relation(Some(root), a, b);

        assert_eq!(apart("lib", "src"), Relation::Overlap, "directory alias");
        assert_eq!(apart("lib/a.rs", "src"), Relation::Overlap);
        assert_eq!(apart("./lib/", "src/a.rs"), Relation::Overlap);
        assert_eq!(apart("shortcut/x.rs", "src/deep"), Relation::Overlap);
        assert_eq!(
            apart("a-link.rs", "src/a.rs"),
            Relation::Overlap,
            "file alias"
        );
        assert_eq!(
            apart("lib/new/file.rs", "src/new"),
            Relation::Overlap,
            "a new file under an alias"
        );
        assert_eq!(apart("lib", "src2"), Relation::Apart);
        assert_eq!(apart("lib", "other"), Relation::Apart);
        assert_eq!(
            apart("src/new.rs", "src/newer.rs"),
            Relation::Apart,
            "new files"
        );
        // Lexically apart, really the same: only the project knows.
        assert!(!overlaps(&["lib".into()], &["src".into()]));
        assert!(overlaps_in(root, &["lib".into()], &["src".into()]));
        // An alias that leaves the project or leads nowhere is not trusted.
        assert_eq!(apart("elsewhere", "other"), Relation::Uncertain);
        assert_eq!(apart("broken", "other"), Relation::Uncertain);
        // The absolute spelling of a project path is the same path.
        let absolute = root.join("src/a.rs").to_string_lossy().into_owned();
        assert_eq!(apart(&absolute, "lib"), Relation::Overlap);
    }
}

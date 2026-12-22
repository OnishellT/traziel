//! Steps 12 and 13 on the project's documents: what the Librarian reconciled,
//! and the re-run of the spec lint and a local link check on exactly those
//! files. The link check reads Markdown only and looks at project-relative
//! links; it never goes to the network. Blocking file I/O: call it off the
//! UI thread.
use super::contract::Contract;
use super::engine::{Engine, DOC_LINKS, DOC_LINT};
use super::log::EventLog;
use super::spec::{self, Stage};
use super::ticket::Outcome;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// Most documents and bytes one check reads, so a huge tree cannot stall it.
const MAX_FILES: usize = 400;
const MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrokenLink {
    /// Project-relative file the link is in.
    pub file: String,
    pub line: usize,
    pub target: String,
    pub why: &'static str,
}
impl BrokenLink {
    pub fn describe(&self) -> String {
        format!("{}:{} {} ({})", self.file, self.line, self.target, self.why)
    }
}

/// What the re-run found in the reconciled documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocsCheck {
    pub files: Vec<String>,
    /// Hash of those documents' content: what was reconciled and checked.
    pub fingerprint: String,
    /// Problems the spec lint reports on the approved contract.
    pub lint: Vec<String>,
    pub broken: Vec<BrokenLink>,
    /// Files that could not be read or were skipped.
    pub unread: Vec<String>,
}
impl DocsCheck {
    pub fn lint_summary(&self) -> String {
        if self.lint.is_empty() {
            "spec lint clean".into()
        } else {
            format!("spec lint: {}", self.lint.join("; "))
        }
    }
    pub fn links_summary(&self) -> String {
        let mut parts = Vec::new();
        if self.broken.is_empty() && self.unread.is_empty() {
            return if self.files.is_empty() {
                "no documents were listed, so there was no link to check".into()
            } else {
                format!("{} document(s), every link resolves", self.files.len())
            };
        }
        parts.extend(self.broken.iter().map(BrokenLink::describe));
        parts.extend(self.unread.iter().map(|f| format!("{f} could not be read")));
        parts.join("; ")
    }
}

/// The documents a reconciliation covers: the glossary and decision records
/// the contract references, plus the files the Librarian reported. Only
/// project-relative paths that stay inside the project, in order, once.
pub fn document_set(contract: &Contract, reported: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    contract
        .body()
        .spec
        .references
        .iter()
        .map(|r| r.path.clone())
        .chain(reported.iter().cloned())
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty() && relative_inside(Path::new(p)))
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

/// `path` is relative and never leaves the folder it is read from.
pub(super) fn relative_inside(path: &Path) -> bool {
    !path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Resolves `target` found in `file` against the project; `None` when it
/// leaves the project.
fn resolve(root: &Path, file: &Path, target: &str) -> Option<PathBuf> {
    let base = if let Some(rooted) = target.strip_prefix('/') {
        PathBuf::from(rooted)
    } else {
        file.parent().unwrap_or(Path::new("")).join(target)
    };
    let mut out = PathBuf::new();
    for c in base.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(root.join(out))
}

/// `(line, target)` of every link in a Markdown text, skipping code. Inline
/// links, images and reference definitions; autolinks and HTML are ignored.
pub fn links(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    for (ix, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let marker = ["```", "~~~"].into_iter().find(|m| trimmed.starts_with(m));
        match (fence, marker) {
            (Some(open), Some(m)) if open == m => {
                fence = None;
                continue;
            }
            (None, Some(m)) => {
                fence = Some(m);
                continue;
            }
            (Some(_), _) => continue,
            _ => {}
        }
        // Inline code hides what looks like a link.
        let mut plain = String::with_capacity(line.len());
        let mut in_code = false;
        for ch in line.chars() {
            if ch == '`' {
                in_code = !in_code;
            } else if !in_code {
                plain.push(ch);
            }
        }
        let definition = plain
            .trim_start()
            .strip_prefix('[')
            .and_then(|rest| rest.split_once("]:"))
            .and_then(|(_, def)| def.split_whitespace().next());
        if let Some(target) = definition {
            out.push((ix + 1, clean(target)));
            continue;
        }
        let bytes = plain.as_bytes();
        let mut at = 0;
        while let Some(found) = plain[at..].find("](") {
            let start = at + found + 2;
            let Some(len) = plain[start..].find(')') else {
                break;
            };
            let inner = &plain[start..start + len];
            // `(url "title")` keeps only the url; spaces inside <> are allowed.
            let target = if let Some(angle) = inner.strip_prefix('<') {
                angle.split('>').next().unwrap_or_default()
            } else {
                inner.split_whitespace().next().unwrap_or_default()
            };
            if !target.is_empty() {
                out.push((ix + 1, clean(target)));
            }
            at = start + len;
            if at >= bytes.len() {
                break;
            }
        }
    }
    out
}

fn clean(target: &str) -> String {
    target.trim().trim_matches(['<', '>']).to_string()
}

fn is_local(target: &str) -> bool {
    if target.is_empty() || target.starts_with('#') || target.starts_with("//") {
        return false;
    }
    // A scheme (`https:`, `mailto:`) is not a project file.
    let scheme = target.split(['/', '?', '#']).next().unwrap_or_default();
    !(scheme.contains(':') && scheme.chars().next().is_some_and(char::is_alphabetic))
}

fn decode(target: &str) -> String {
    target.replace("%20", " ")
}

/// Broken project-relative links in `files`, and the files that were not read.
pub fn check_links(root: &Path, files: &[String]) -> (Vec<BrokenLink>, Vec<String>) {
    let (mut broken, mut unread) = (Vec::new(), Vec::new());
    for rel in files.iter().take(MAX_FILES) {
        let path = root.join(rel);
        let Some(text) = read_markdown(&path) else {
            if path.exists() {
                unread.push(rel.clone());
            } else {
                broken.push(BrokenLink {
                    file: rel.clone(),
                    line: 0,
                    target: rel.clone(),
                    why: "the document is missing",
                });
            }
            continue;
        };
        for (line, target) in links(&text) {
            if !is_local(&target) {
                continue;
            }
            let bare = target.split(['#', '?']).next().unwrap_or_default();
            if bare.is_empty() {
                continue;
            }
            let why = match resolve(root, Path::new(rel), &decode(bare)) {
                None => Some("outside the project"),
                Some(found) if !found.exists() => Some("not found"),
                Some(_) => None,
            };
            if let Some(why) = why {
                broken.push(BrokenLink {
                    file: rel.clone(),
                    line,
                    target,
                    why,
                });
            }
        }
    }
    (broken, unread)
}

fn read_markdown(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// What the documents are now: path and content hash of each file.
pub fn fingerprint(root: &Path, files: &[String]) -> String {
    let parts: Vec<String> = files
        .iter()
        .map(|f| {
            let hash = std::fs::read(root.join(f))
                .map(|b| super::sha256(&b))
                .unwrap_or_else(|_| "missing".into());
            format!("{f}\0{hash}")
        })
        .collect();
    super::sha256(parts.join("\n").as_bytes())
}

/// Step 13: the spec lint on the approved contract and the link check on
/// `files`, with the fingerprint of the documents they saw.
pub fn relint(root: &Path, contract: &Contract, files: &[String]) -> DocsCheck {
    let (broken, unread) = check_links(root, files);
    DocsCheck {
        files: files.to_vec(),
        fingerprint: fingerprint(root, files),
        lint: spec::lint(contract, Stage::Approval),
        broken,
        unread,
    }
}

fn outcome(ok: bool) -> Outcome {
    if ok {
        Outcome::Pass
    } else {
        Outcome::Fail
    }
}

/// Records the re-lint and the link check in the engine as checks. They are
/// tied to the fingerprint of the reconciled documents: if those changed
/// since, the record is refused, because the check would vouch for something
/// else.
pub fn record<L: EventLog>(
    engine: &mut Engine<L>,
    result: &DocsCheck,
    at: u64,
) -> Result<(), String> {
    let reconciled = engine
        .state()
        .docs
        .as_ref()
        .ok_or("The documents have not been reconciled yet.")?;
    if reconciled.fingerprint != result.fingerprint {
        return Err(
            "The documents changed after they were reconciled; reconcile them again.".into(),
        );
    }
    engine.record_doc_check(
        DOC_LINT,
        outcome(result.lint.is_empty()),
        None,
        &result.lint_summary(),
        at,
    )?;
    engine.record_doc_check(
        DOC_LINKS,
        outcome(result.broken.is_empty() && result.unread.is_empty()),
        None,
        &result.links_summary(),
        at,
    )
}

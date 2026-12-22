//! What a retry is told and when retrying stops. Everything here is computed
//! from data the run already has (the ticket's checks, errors and version
//! fingerprints); no model summarizes anything.
use super::ticket::{Outcome, Status, Ticket};
use std::collections::BTreeMap;

/// The longest normalized error line that goes into a signature.
const LINE_CHARS: usize = 160;

/// A short hash of a file's bytes, enough to tell two versions of it apart.
pub fn short_hash(bytes: &[u8]) -> String {
    super::sha256(bytes)
        .trim_start_matches("sha256:")
        .chars()
        .take(12)
        .collect()
}

/// The first line of an error that says something.
pub fn first_error_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("(full report"))
        .unwrap_or("")
}

/// The line with what changes from one attempt to the next removed: case,
/// digit runs (attempt numbers, chat ids, durations), spacing. Two failures
/// with the same normalized line are the same failure.
pub fn normalize(line: &str) -> String {
    let mut out = String::new();
    let mut digits = false;
    for c in line.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_digit() {
            if !digits {
                out.push('#');
            }
            digits = true;
            continue;
        }
        digits = false;
        if c.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out.trim().chars().take(LINE_CHARS).collect()
}

/// The body of an `attempt N: ...` error, which is what was reported.
fn body(error: &str) -> &str {
    error
        .strip_prefix("attempt ")
        .and_then(|rest| rest.split_once(": "))
        .map_or(error, |(_, body)| body)
}

/// The normalized first line of an error as the ticket's history keeps it.
pub fn line_of(error: &str) -> String {
    normalize(first_error_line(body(error)))
}

/// Identity of one failed attempt: which checks failed and how (their first
/// failing case and error), the normalized first line of the failure, the
/// inputs (scope, dependencies, test configuration) and the code that was
/// handed in. The same signature twice in a row means the retry changed
/// nothing that could change the result.
///
/// `None` when the attempt handed in no version (the chat crashed or timed
/// out): without a version there is no "same code" to compare, and the retry
/// budget still bounds those.
pub fn signature(t: &Ticket, error: &str) -> Option<String> {
    let fingerprints = t.fingerprints.as_ref()?;
    if t.status != Status::InReview {
        return None;
    }
    let failing: Vec<String> = t
        .checks
        .iter()
        .filter(|(_, r)| !matches!(r.outcome, Outcome::Pass | Outcome::NotApplicable))
        .map(|(id, r)| {
            format!(
                "{id}\0{}\0{}",
                r.outcome.label(),
                normalize(r.summary.as_deref().unwrap_or(""))
            )
        })
        .collect();
    let inputs = format!(
        "{}\0{}\0{}",
        fingerprints.scope, fingerprints.dependencies, fingerprints.test_config
    );
    Some(super::sha256(
        format!(
            "{}\n{}\n{inputs}\n{}",
            failing.join("\n"),
            line_of(error),
            fingerprints.code
        )
        .as_bytes(),
    ))
}

/// Files added, changed and removed between two listings, sorted by path.
pub fn diff(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> Vec<String> {
    let mut out: Vec<(&str, &str)> = Vec::new();
    for (path, hash) in after {
        match before.get(path) {
            None => out.push((path, "added")),
            Some(old) if old != hash => out.push((path, "changed")),
            _ => {}
        }
    }
    out.extend(
        before
            .keys()
            .filter(|p| !after.contains_key(*p))
            .map(|p| (p.as_str(), "removed")),
    );
    out.sort();
    out.into_iter()
        .map(|(path, kind)| format!("{kind} {path}"))
        .collect()
}

/// What a retry is told about the failures so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latest {
    /// The newest failure, as reported.
    pub text: String,
    /// Failures immediately before it that read the same.
    pub repeats: usize,
    /// Failures before those, left out (kept in the ticket's errors).
    pub earlier: usize,
}

/// The newest attempt failure and how often it repeated, not the whole log.
pub fn latest_failure(errors: &[String]) -> Option<Latest> {
    let attempts: Vec<&String> = errors
        .iter()
        .filter(|e| e.starts_with("attempt "))
        .collect();
    let (last, before) = attempts.split_last()?;
    let line = line_of(last);
    let repeats = before
        .iter()
        .rev()
        .take_while(|e| line_of(e) == line)
        .count();
    Some(Latest {
        text: (*last).clone(),
        repeats,
        earlier: before.len() - repeats,
    })
}

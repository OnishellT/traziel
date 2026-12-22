//! Formal verification records (docs/specs/formal-verification.md of the
//! protocol). Each record says, in plain language, what was claimed, under
//! which assumptions, which tool checked it, what it answered and whether the
//! evidence is examples (some cases) or a proof (all cases of the written
//! statement).
//!
//! The app does not ship a verifier. A rule names the tool's executable; when
//! it is not installed the record says "tool not available", found by
//! actually looking it up, never assumed.
//!
//! What a record may claim is one of four things ([`Evidence`]), and a command
//! that merely exits 0 can claim only the second:
//!
//! * **Examples passed**: tests ran and every example held.
//! * **Command completed**: it ended with status 0 and printed nothing a
//!   verifier is known to say, so there is no formal evidence.
//! * **Proved for the model**: a recognized verifier ([`RECOGNIZED`]) accepted
//!   the statement file that the approved contract pins, at the pinned tool
//!   version, with the assumptions and the sources it covers listed, every
//!   obligation resolved and no escape hatch.
//! * **Not verified**: the statement, the tool, the version match or an
//!   obligation is missing, or the verifier refused.
use super::checks::{self, CaseState, CheckRun, Request, Selection};
use super::settings::TestCommand;
use super::ticket::Outcome;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Assurance level chosen for the requirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Types,
    Property,
    Model,
    Proof,
}

/// What kind of evidence the tool produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Concrete accepted/rejected examples (or generated cases): some inputs.
    Examples,
    /// A checker accepts a proof: every input that meets the assumptions.
    Proof,
}

/// A rule as written in the project (`.traziel/workflow/formal.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    /// Contract requirement it backs (`I1`, `S2`…).
    pub requirement: String,
    pub level: Level,
    pub method: Method,
    /// The claim in plain language.
    pub claim: String,
    #[serde(default)]
    pub assumptions: Vec<String>,
    /// Pinned statement file, relative to the project.
    #[serde(default)]
    pub statement: Option<String>,
    /// The statement's sha256 as pinned in the approved contract (the first
    /// 16 or more hex digits, with or without `sha256:`). A proof counts only
    /// for a statement file that still has this hash.
    #[serde(default)]
    pub pin: Option<String>,
    /// Version the contract expects of the verifier: part of what it prints
    /// for `version_args`.
    #[serde(default)]
    pub version: Option<String>,
    /// Executable that must exist for the check to run (`verus`, `node`…).
    pub tool: String,
    #[serde(default)]
    pub version_args: Vec<String>,
    /// Command run in the project directory.
    pub command: String,
    /// Sources scanned for escape hatches (proof rules).
    #[serde(default)]
    pub sources: Vec<String>,
    /// Constructs that skip proving (Verus: `admit`, `assume`, `external_body`…).
    #[serde(default)]
    pub escape_hatches: Vec<String>,
    /// The functions whose proofs are the statement: each must be defined
    /// (`fn <name>`) inside a `verus! { }` block of a listed source. Required
    /// for a proof to count; without it nothing ties the statement to the
    /// code the verifier checked.
    #[serde(default)]
    pub proves: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<String>,
}

/// What the user allows when they allow a rule to run: the executable, how its
/// version is asked and the command. A change to any of them asks again.
pub fn approval(tool: &str, version_args: &[String], command: &str) -> String {
    let parts = serde_json::json!([tool, version_args, command]);
    super::sha256(parts.to_string().as_bytes())
}

/// What a result holds for: the command and the files the rule names. A rule
/// that names no sources or inputs holds for the finished work as it was
/// (`work`). `None`: the files cannot be read, so no result can be bound.
pub fn fingerprint(project: &Path, rule: &Rule, work: &str) -> Option<String> {
    let command = approval(&rule.tool, &rule.version_args, &rule.command);
    let mut inputs: Vec<String> = rule.sources.iter().chain(&rule.inputs).cloned().collect();
    if inputs.is_empty() {
        return Some(super::sha256(format!("{command}\0{work}").as_bytes()));
    }
    inputs.extend(rule.statement.clone());
    checks::known_input_fingerprint(
        project,
        &TestCommand {
            id: rule.id.clone(),
            command,
            mandatory: true,
            inputs,
        },
    )
}

/// Verifiers the protocol recognizes, by executable name (without extension).
/// Verus is the first the protocol names (formal-verification spec R6, R16);
/// any other command stays a general check and can never be "proved".
pub const RECOGNIZED: [&str; 1] = ["verus"];

/// Whether the found executable is a recognized verifier.
pub fn is_recognized(tool: &Path) -> bool {
    tool.file_stem()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|n| RECOGNIZED.contains(&n.as_str()))
}

/// The four things a formal check may say, in the words the UI shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    ExamplesPassed,
    CommandCompleted,
    ProvedForModel,
    NotVerified,
}
impl Evidence {
    pub fn label(self) -> &'static str {
        match self {
            Self::ExamplesPassed => "Examples passed",
            Self::CommandCompleted => "Command completed",
            Self::ProvedForModel => "Proved for the model",
            Self::NotVerified => "Not verified",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    /// A recognized verifier accepted the pinned statement, with its
    /// obligations resolved and no escape hatch.
    Proved,
    /// The proof was refused or the command failed; `explanation` names the obstacle.
    NotProved,
    /// Examples ran, every accepted one satisfied the statement and every rejected one violated it.
    ExamplesHold,
    ExamplesFail,
    /// The tool is not installed here.
    ToolUnavailable,
    /// It could not be decided (cancelled, timed out, could not start).
    Blocked,
    /// The command ended with status 0 and there is no formal evidence in it.
    CommandCompleted,
    /// The statement, the tool version, the sources or an obligation is missing.
    NotVerified,
}
impl Verdict {
    /// Which of the four outcomes this is.
    pub fn evidence(self) -> Evidence {
        match self {
            Self::Proved => Evidence::ProvedForModel,
            Self::ExamplesHold => Evidence::ExamplesPassed,
            Self::CommandCompleted => Evidence::CommandCompleted,
            Self::NotProved
            | Self::ExamplesFail
            | Self::ToolUnavailable
            | Self::Blocked
            | Self::NotVerified => Evidence::NotVerified,
        }
    }
    /// The word the UI shows: one of the four outcomes.
    pub fn label(self) -> &'static str {
        self.evidence().label()
    }
    /// The precise reason class behind [`Verdict::label`].
    pub fn detail(self) -> &'static str {
        match self {
            Self::Proved => "Proved",
            Self::NotProved => "Not proved",
            Self::ExamplesHold => "Examples hold",
            Self::ExamplesFail => "Examples fail",
            Self::ToolUnavailable => "Tool not available",
            Self::Blocked => "Blocked",
            Self::CommandCompleted => "Command completed",
            Self::NotVerified => "Not verified",
        }
    }
    /// The protocol outcome: only a proof or holding examples pass. A command
    /// that completed proves nothing, so it never passes.
    pub fn outcome(self) -> Outcome {
        match self {
            Self::Proved | Self::ExamplesHold => Outcome::Pass,
            Self::NotProved | Self::ExamplesFail => Outcome::Fail,
            Self::ToolUnavailable | Self::Blocked | Self::CommandCompleted | Self::NotVerified => {
                Outcome::Blocked
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub rule: String,
    pub requirement: String,
    pub claim: String,
    pub assumptions: Vec<String>,
    pub level: Level,
    pub method: Method,
    pub tool: String,
    /// What the tool printed for its version, on one line, when it ran.
    pub tool_version: Option<String>,
    pub tool_path: Option<PathBuf>,
    pub verdict: Verdict,
    /// The result in plain language.
    pub explanation: String,
    /// What the result covers, so examples are never read as a proof.
    pub covers: String,
    pub statement_pin: Option<String>,
    /// [`fingerprint`] taken before the command ran. A record without one
    /// cannot be shown current.
    #[serde(default)]
    pub fingerprint: Option<String>,
    pub escape_hatches: Vec<String>,
    pub evidence: Option<PathBuf>,
    pub examples_passed: usize,
    pub examples_total: usize,
    pub at: u64,
}

pub fn rules_path(project: &Path) -> PathBuf {
    crate::legacy::project_file(project, "workflow/formal.json")
}

pub fn load_rules(project: &Path) -> Result<Vec<Rule>, String> {
    let path = rules_path(project);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|e| format!("Cannot read {}: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Cannot read {}: {e}", path.display())),
    }
}

pub fn records_path(data_dir: &Path, run: &str) -> PathBuf {
    checks::run_dir(data_dir, run).join("formal.json")
}

pub fn load_records(data_dir: &Path, run: &str) -> Result<BTreeMap<String, Record>, String> {
    let path = records_path(data_dir, run);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|e| format!("Cannot read {}: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("Cannot read {}: {e}", path.display())),
    }
}

/// Looks `tool` up the way a shell would: a path with a separator is taken
/// relative to `cwd`; a bare name is searched on `PATH`.
pub fn find_tool(tool: &str, cwd: &Path, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    fn executable(path: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            meta.is_file()
        }
    }
    if tool.is_empty() {
        return None;
    }
    if tool.contains('/') || tool.contains(std::path::MAIN_SEPARATOR) {
        let path = cwd.join(tool);
        return executable(&path).then_some(path);
    }
    let path_var = path_var?;
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(tool);
        if executable(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        for ext in ["exe", "cmd", "bat"] {
            let candidate = dir.join(format!("{tool}.{ext}"));
            if executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// What the protocol's escape-hatch list names for Verus (R6,
/// `formal_scan.py --list verus`), plus the constructs that compile proved code
/// out of what Verus checks and the placeholders that stand for a body nobody
/// wrote. They apply to every recognized verifier even when the rule declares
/// none: a rule cannot weaken the list by leaving it empty.
pub const VERUS_ESCAPE_HATCHES: [&str; 14] = [
    "admit",
    // `axiom fn`: a claim taken as true, counted as verified by Verus itself.
    "axiom",
    "assume",
    "assume_specification",
    "external_body",
    "external",
    "external_fn_specification",
    "external_type_specification",
    "external_trait_specification",
    "external_trait_extension",
    "unimplemented!",
    "todo!",
    "verus_keep_ghost",
    "verus_only",
];

/// `#[verifier::x]` / `#[verifier(x)]` attributes that do not skip proving.
const VERIFIER_ALLOWED: [&str; 6] = [
    "opaque",
    "loop_isolation",
    "type_invariant",
    "rlimit",
    "false",
    "true",
];

/// The hatches a rule's recognized verifier is always checked against, then
/// the ones the rule adds.
pub fn effective_hatches(rule: &Rule, recognized: bool) -> Vec<String> {
    let mut all: Vec<String> = if recognized {
        VERUS_ESCAPE_HATCHES.iter().map(|h| h.to_string()).collect()
    } else {
        Vec::new()
    };
    for hatch in &rule.escape_hatches {
        if !all.contains(hatch) {
            all.push(hatch.clone());
        }
    }
    all
}

/// `text` with every comment blanked (line, and nested block comments), keeping
/// the newlines and the string and character literals. One pass left to right
/// with Rust's literal rules, so a `//` inside a string is not a comment and a
/// quote inside a comment is not a string.
pub fn blank_comments(text: &str) -> String {
    lex(text, false)
}

/// `text` with comments and the contents of string and character literals
/// blanked (same length, same newlines): what is left is code only.
pub fn blank_code(text: &str) -> String {
    lex(text, true)
}

fn lex(text: &str, strings: bool) -> String {
    let b = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let blank = |out: &mut Vec<u8>, piece: &[u8]| {
        out.extend(piece.iter().map(|&c| if c == b'\n' { c } else { b' ' }));
    };
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            let end = b[i..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(b.len(), |n| i + n);
            blank(&mut out, &b[i..end]);
            i = end;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let (mut depth, mut j) = (1, i + 2);
            while j < b.len() && depth > 0 {
                if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                    depth += 1;
                    j += 2;
                } else if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            blank(&mut out, &b[i..j]);
            i = j;
        } else if matches!(c, b'r' | b'b' | b'c') && (i == 0 || !word(b[i - 1])) && {
            // r"..", r#".."#, br"..", cr".."
            let mut j = i + 1;
            if c != b'r' && b.get(j) == Some(&b'r') {
                j += 1;
            } else if c != b'r' {
                j = usize::MAX;
            }
            j != usize::MAX && {
                let mut k = j;
                while b.get(k) == Some(&b'#') {
                    k += 1;
                }
                b.get(k) == Some(&b'"')
            }
        } {
            let mut j = i + 1;
            if b[j] == b'r' {
                j += 1;
            }
            let hashes = b[j..].iter().take_while(|&&c| c == b'#').count();
            let start = j + hashes + 1;
            let mut closing = vec![b'"'];
            closing.extend(std::iter::repeat_n(b'#', hashes));
            let end = b[start..]
                .windows(closing.len())
                .position(|w| w == closing.as_slice())
                .map_or(b.len(), |n| start + n + closing.len());
            if strings {
                blank(&mut out, &b[i..end]);
            } else {
                out.extend_from_slice(&b[i..end]);
            }
            i = end;
        } else if c == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            let end = (j + 1).min(b.len());
            if strings {
                blank(&mut out, &b[i..end]);
            } else {
                out.extend_from_slice(&b[i..end]);
            }
            i = end;
        } else if c == b'\'' {
            // A character literal is closed by a second quote; `'a` is a lifetime.
            let literal_end = if b.get(i + 1) == Some(&b'\\') {
                let skip = text[i + 2..].chars().next().map_or(1, char::len_utf8);
                b.get(i + 2 + skip..)
                    .unwrap_or_default()
                    .iter()
                    .position(|&c| c == b'\'')
                    .map(|n| i + 2 + skip + n + 1)
            } else {
                text[i + 1..]
                    .chars()
                    .next()
                    .filter(|&ch| ch != '\'')
                    .map(|ch| i + 1 + ch.len_utf8())
                    .filter(|&k| b.get(k) == Some(&b'\''))
                    .map(|k| k + 1)
            };
            let end = literal_end.unwrap_or(i + 1);
            if strings && end > i + 1 {
                blank(&mut out, &b[i..end]);
            } else {
                out.extend_from_slice(&b[i..end]);
            }
            i = end;
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Why a file named by a rule cannot be used.
enum Unreadable {
    Missing,
    /// It resolves (links and `..` followed) to somewhere outside the project.
    Outside,
}

/// The bytes of `relative`, only when it really is a file inside `project`.
fn read_in_project(project: &Path, relative: &str) -> Result<Vec<u8>, Unreadable> {
    let root = project.canonicalize().map_err(|_| Unreadable::Missing)?;
    let file = project
        .join(relative)
        .canonicalize()
        .map_err(|_| Unreadable::Missing)?;
    if !file.starts_with(&root) {
        return Err(Unreadable::Outside);
    }
    std::fs::read(&file).map_err(|_| Unreadable::Missing)
}

/// Lines of `sources` that use an escape hatch, as `file:line: construct`.
/// Matches whole words outside comments (strings are searched: a hatch
/// quoted in a macro is still a hatch), and every `#[verifier...]` attribute
/// that is not known to keep every obligation.
pub fn scan_escape_hatches(
    cwd: &Path,
    sources: &[String],
    hatches: &[String],
    verifier_attributes: bool,
) -> Vec<String> {
    let attribute =
        regex::Regex::new(r"\bverifier\s*(?:::\s*[A-Za-z_]\w*(?:\([^)\]]*\))?|\([^\]]*\))")
            .expect("a valid pattern");
    let mut found = Vec::new();
    for source in sources {
        let bytes = match read_in_project(cwd, source) {
            Ok(bytes) => bytes,
            Err(Unreadable::Missing) => {
                found.push(format!(
                    "{source}: cannot be read, so it cannot be shown free of escape hatches"
                ));
                continue;
            }
            Err(Unreadable::Outside) => {
                found.push(format!(
                    "{source}: is outside the project, so it cannot be shown free of escape hatches"
                ));
                continue;
            }
        };
        let text = String::from_utf8_lossy(&bytes).to_string();
        let code = blank_comments(&text);
        let mut hits: Vec<(usize, String)> = Vec::new();
        for (n, line) in code.lines().enumerate() {
            for hatch in hatches {
                let hit = line.match_indices(hatch.as_str()).any(|(i, _)| {
                    let before = line[..i].chars().next_back();
                    let after = line[i + hatch.len()..].chars().next();
                    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
                    !word(before) && (hatch.ends_with('!') || !word(after))
                });
                if hit {
                    hits.push((n + 1, hatch.clone()));
                }
            }
        }
        if verifier_attributes {
            for m in attribute.find_iter(&code) {
                let names: Vec<&str> = {
                    let mut names = Vec::new();
                    let mut rest = m.as_str();
                    while let Some(start) = rest.find(|c: char| c.is_ascii_alphabetic() || c == '_')
                    {
                        let tail = &rest[start..];
                        let end = tail
                            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                            .unwrap_or(tail.len());
                        names.push(&tail[..end]);
                        rest = &tail[end..];
                    }
                    names
                };
                let ours: Vec<&&str> = names.iter().filter(|n| **n != "verifier").collect();
                let allowed = !ours.is_empty() && ours.iter().all(|n| VERIFIER_ALLOWED.contains(n));
                if !allowed {
                    let line = code[..m.start()].matches('\n').count() + 1;
                    hits.push((line, format!("verifier attribute `{}`", m.as_str())));
                }
            }
        }
        hits.sort();
        hits.dedup();
        for (line, hatch) in hits {
            found.push(format!("{source}:{line}: {hatch}"));
        }
    }
    found
}

/// Whether `command` runs `tool` itself: one simple command whose program is
/// that very executable, with no shell construct around it (a pipe, `;`, `&&`,
/// a redirection, a substitution) that could print the verifier's words
/// without running it. `Err` says why not.
fn runs_directly(
    command: &str,
    tool: &Path,
    project: &Path,
    path_var: Option<&std::ffi::OsStr>,
) -> Result<Vec<String>, String> {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    let wrapper = || {
        "the command is not the verifier run directly (a shell wrapper, pipe, redirection or substitution could print its results without running it)".to_string()
    };
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    current.push(c);
                }
            }
            Some(_) => match c {
                '"' => quote = None,
                '$' | '`' => return Err(wrapper()),
                '\\' => current.extend(chars.next()),
                _ => current.push(c),
            },
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    started = true;
                }
                '\\' => {
                    started = true;
                    current.extend(chars.next());
                }
                ';' | '&' | '|' | '<' | '>' | '(' | ')' | '`' | '$' | '\n' => {
                    return Err(wrapper());
                }
                c if c.is_whitespace() => {
                    if started || !current.is_empty() {
                        words.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                _ => current.push(c),
            },
        }
    }
    if quote.is_some() {
        return Err(wrapper());
    }
    if started || !current.is_empty() {
        words.push(current);
    }
    let first = words.first().ok_or_else(wrapper)?;
    let resolved = find_tool(first, project, path_var).ok_or_else(wrapper)?;
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    if same(&resolved, tool) {
        Ok(words)
    } else {
        Err(format!(
            "the command starts `{first}`, not the verifier {} that was found",
            tool.display()
        ))
    }
}

/// The only verifier flags a proof command may pass, and whether each takes a
/// value. None changes what is checked. Anything else (a selection flag, a
/// config or response file, an extra crate) leaves the rule not verified.
const PROOF_FLAGS: [(&str, bool); 8] = [
    ("--no-cheating", false),
    ("--time", false),
    ("--expand-errors", false),
    ("--rlimit", true),
    ("--num-threads", true),
    ("--multiple-errors", true),
    ("--crate-type", true),
    ("--edition", true),
];

/// The canonical form of `sources`, as files of the project.
fn canonical_sources(project: &Path, sources: &[String]) -> Vec<PathBuf> {
    sources
        .iter()
        .filter_map(|s| project.join(s).canonicalize().ok())
        .collect()
}

/// The listed sources the command passes to the verifier, or why its
/// arguments cannot be trusted: every word is a listed source or one of
/// `PROOF_FLAGS`. `words` are the command's words (the program first).
fn passed_sources(
    words: &[String],
    project: &Path,
    sources: &[String],
) -> Result<Vec<PathBuf>, String> {
    let allowed = canonical_sources(project, sources);
    let mut passed = Vec::new();
    let mut words = words.iter().skip(1);
    while let Some(word) = words.next() {
        if word.starts_with('-') {
            let (flag, value) = match word.split_once('=') {
                Some((flag, value)) => (flag, Some(value)),
                None => (word.as_str(), None),
            };
            let known = PROOF_FLAGS.iter().find(|(name, _)| *name == flag);
            let plain =
                |v: &str| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '.');
            let ok = match (known, value) {
                (Some((_, false)), None) => true,
                (Some((_, true)), Some(value)) => plain(value),
                (Some((_, true)), None) => words
                    .next()
                    .is_some_and(|v| plain(v) && !v.ends_with(".rs")),
                _ => false,
            };
            if !ok {
                return Err(format!(
                    "the command passes `{word}`, which is not a flag known to leave the whole check in place"
                ));
            }
            continue;
        }
        match project.join(word).canonicalize() {
            Ok(path) if allowed.contains(&path) => passed.push(path),
            _ => {
                return Err(format!(
                    "the command passes `{word}`, which is not one of the rule's sources"
                ));
            }
        }
    }
    if passed.is_empty() {
        return Err("the command passes none of the rule's sources to the verifier".into());
    }
    Ok(passed)
}

/// The string literal that starts at or after `pos` in `code` (comments
/// blanked, strings kept): the argument of `include!` or `#[path = ..]`.
fn literal_after(code: &str, pos: usize) -> Option<String> {
    let rest = code[pos..].trim_start();
    let inner = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => out.extend(chars.next()),
            _ => out.push(c),
        }
    }
    None
}

fn line_at(text: &str, pos: usize) -> usize {
    text[..pos].matches('\n').count() + 1
}

/// Spans (inside the braces) of the `verus! { }` blocks of `skeleton`.
fn verus_blocks(skeleton: &str) -> Vec<(usize, usize)> {
    let open = regex::Regex::new(r"\bverus\s*!\s*\{").expect("a valid pattern");
    let mut spans = Vec::new();
    for m in open.find_iter(skeleton) {
        let (mut depth, mut i) = (1usize, m.end());
        let bytes = skeleton.as_bytes();
        while i < bytes.len() && depth > 0 {
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        if depth == 0 {
            spans.push((m.end(), i - 1));
        }
    }
    spans
}

/// Whether `block` defines `fn name` with a body (a trait's bare signature has
/// none).
fn defines(block: &str, name: &str) -> bool {
    let Ok(def) = regex::Regex::new(&format!(r"\bfn\s+{}\b", regex::escape(name))) else {
        return false;
    };
    let found = def.find_iter(block).any(|m| {
        let mut depth = 0i32;
        for c in block[m.end()..].chars() {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                '{' if depth == 0 => return true,
                ';' if depth == 0 => return false,
                _ => {}
            }
        }
        false
    });
    found
}

/// What ties the proof to the sources it names: no code outside the listed
/// sources is pulled in (`mod x;`, `include!`, `#[path]`), nothing hides code
/// from this reading (a macro, a `cfg`, another crate), and every function the
/// statement is proved by is defined inside a `verus! { }` block of a source
/// the verifier reads from `passed`. Comments and strings are not code.
fn structure_problem(project: &Path, rule: &Rule, passed: &[PathBuf]) -> Option<String> {
    let allowed = canonical_sources(project, &rule.sources);
    let module = regex::Regex::new(r"\bmod\s+(?:r#)?([A-Za-z_]\w*)\s*;").expect("a valid pattern");
    let include =
        regex::Regex::new(r"\binclude(?:_str|_bytes)?\s*!\s*[(\[{]").expect("a valid pattern");
    let path = regex::Regex::new(r"#\s*\[\s*path\s*=").expect("a valid pattern");
    // The same attribute on the `mod` that follows: only other attributes and
    // the visibility may stand between them.
    let attached = regex::Regex::new(
        r"#\s*\[\s*path\s*=[^\]]*\]\s*(?:#\s*\[[^\]]*\]\s*)*(?:pub(?:\s*\([^)]*\))?\s*)?$",
    )
    .expect("a valid pattern");
    // Constructs that can bring in or drop code this reading cannot follow.
    let opaque = [
        (r"\bmacro_rules\b|\bmacro\s+[A-Za-z_]", "a macro definition"),
        (r"\bcfg(?:_attr|_if)?\b", "conditional compilation (`cfg`)"),
        (r"\bextern\s+crate\b", "an `extern crate`"),
    ]
    .map(|(pattern, what)| (regex::Regex::new(pattern).expect("a valid pattern"), what));
    let any_module = regex::Regex::new(r"\bmod\b").expect("a valid pattern");
    let plain_module =
        regex::Regex::new(r"^mod\s+(?:r#)?[A-Za-z_]\w*\s*[;{]").expect("a valid pattern");
    let any_include = regex::Regex::new(r"\binclude(?:_str|_bytes)?\b").expect("a valid pattern");
    let mut skeletons: Vec<(PathBuf, String)> = Vec::new();
    let mut loads: Vec<(PathBuf, PathBuf)> = Vec::new();
    for source in &rule.sources {
        let Ok(bytes) = read_in_project(project, source) else {
            return Some(format!("{source} cannot be read"));
        };
        let text = String::from_utf8_lossy(&bytes).to_string();
        let code = blank_comments(&text);
        let skeleton = blank_code(&text);
        let file = project.join(source);
        let dir = file.parent().unwrap_or(project).to_path_buf();
        let stem = file
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let this = file.canonicalize().unwrap_or_else(|_| file.clone());
        let mut listed = |p: PathBuf| match p.canonicalize() {
            Ok(p) if allowed.contains(&p) => {
                loads.push((this.clone(), p));
                true
            }
            _ => false,
        };
        let outside = |what: String, at: usize| {
            Some(format!(
                "{source}:{}: {what} is not in the rule's sources, so what it holds is not checked for escape hatches",
                line_at(&text, at)
            ))
        };
        for m in path.find_iter(&skeleton) {
            match literal_after(&code, m.end()) {
                Some(target) if listed(dir.join(&target)) => {}
                Some(target) => {
                    return outside(format!("`#[path = \"{target}\"]`'s file"), m.start());
                }
                None => return outside("a `#[path]` whose file cannot be read".into(), m.start()),
            }
        }
        for m in include.find_iter(&skeleton) {
            match literal_after(&code, m.end()) {
                Some(target) if listed(dir.join(&target)) => {}
                Some(target) => return outside(format!("`include`d file {target}"), m.start()),
                None => {
                    return outside("an `include!` whose file cannot be read".into(), m.start());
                }
            }
        }
        for m in module.captures_iter(&skeleton) {
            let whole = m.get(0).expect("the whole match");
            let name = &m[1];
            // `#[path = ".."] mod x;` was judged by its path above.
            if attached.is_match(&skeleton[..whole.start()]) {
                continue;
            }
            let candidates = [
                dir.join(format!("{name}.rs")),
                dir.join(name).join("mod.rs"),
                dir.join(&stem).join(format!("{name}.rs")),
                dir.join(&stem).join(name).join("mod.rs"),
            ];
            if !candidates.into_iter().any(&mut listed) {
                return outside(
                    format!("the file module `mod {name};`'s file"),
                    whole.start(),
                );
            }
        }
        let hidden = opaque
            .iter()
            .find_map(|(pattern, what)| pattern.find(&skeleton).map(|m| (*what, m.start())))
            .or_else(|| {
                any_module
                    .find_iter(&skeleton)
                    .find(|m| !plain_module.is_match(&skeleton[m.start()..]))
                    .map(|m| ("a `mod` that cannot be followed", m.start()))
            })
            .or_else(|| {
                any_include
                    .find_iter(&skeleton)
                    .find(|m| {
                        !include.is_match_at(&skeleton, m.start()) || {
                            !skeleton[m.end()..].trim_start().starts_with('!')
                        }
                    })
                    .map(|m| ("an `include` used other than directly", m.start()))
            });
        if let Some((what, at)) = hidden {
            return Some(format!(
                "{source}:{}: {what} can hide code from the check for escape hatches",
                line_at(&text, at)
            ));
        }
        skeletons.push((this, skeleton));
    }
    if rule.proves.is_empty() {
        return Some(
            "the rule names no function it proves (`proves`), so nothing ties the statement to the checked code".into(),
        );
    }
    // The sources the verifier reads: the ones passed and what they load.
    let mut read: Vec<PathBuf> = passed.to_vec();
    let mut next = 0;
    while next < read.len() {
        for (from, to) in &loads {
            if *from == read[next] && !read.contains(to) {
                read.push(to.clone());
            }
        }
        next += 1;
    }
    let missing: Vec<&String> = rule
        .proves
        .iter()
        .filter(|name| {
            let ok_name = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
            !(ok_name
                && skeletons.iter().any(|(file, sk)| {
                    read.contains(file)
                        && verus_blocks(sk)
                            .iter()
                            .any(|&(a, b)| defines(&sk[a..b], name))
                }))
        })
        .collect();
    (!missing.is_empty()).then(|| {
        format!(
            "{} not defined as `fn` inside a `verus! {{ }}` block of a source the verifier reads, so the proof is not about them",
            missing
                .iter()
                .map(|m| format!("`{m}`"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// Whether `tool` is a file of the project, by its path or by where it leads.
fn inside(project: &Path, tool: &Path) -> bool {
    let parent = |p: &Path| p.components().any(|c| c == std::path::Component::ParentDir);
    let resolved = match (tool.canonicalize(), project.canonicalize()) {
        (Ok(tool), Ok(project)) => tool.starts_with(project),
        _ => true,
    };
    resolved || (tool.starts_with(project) && !parent(tool))
}

/// How long a tool may take to say its version.
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

fn tool_version(tool: &Path, args: &[String], cwd: &Path) -> Option<String> {
    if args.is_empty() {
        return None;
    }
    let mut command = std::process::Command::new(tool);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    crate::process::isolate_group(&mut command);
    let child = command.spawn().ok()?;
    let pid = child.id();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || send.send(child.wait_with_output()));
    let Ok(output) = receive.recv_timeout(VERSION_TIMEOUT) else {
        crate::process::kill_group(pid);
        return None;
    };
    let output = output.ok()?;
    let text = String::from_utf8_lossy(&output.stdout).to_string()
        + &String::from_utf8_lossy(&output.stderr);
    version_line(&text)
}

/// The tool's name and version on one line. Verus prints its name alone and
/// the version on a line of its own (`Verus\n  Version: 0.2026…`).
fn version_line(text: &str) -> Option<String> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next()?;
    if first.contains(|c: char| c.is_ascii_digit()) {
        return Some(first.into());
    }
    let version = lines.find_map(|l| {
        let (label, value) = l.split_once(':')?;
        label
            .eq_ignore_ascii_case("version")
            .then(|| value.trim().to_string())
    });
    Some(version.map_or(first.into(), |v| format!("{first} {v}")))
}

fn covers(rule: &Rule) -> String {
    let assumptions = if rule.assumptions.is_empty() {
        String::new()
    } else {
        format!(" that meet: {}", rule.assumptions.join("; "))
    };
    match rule.method {
        Method::Examples => format!(
            "Only the listed examples (some cases, not all). They test the statement of {}; they are not a proof.",
            rule.requirement
        ),
        Method::Proof => format!(
            "Every input{assumptions}, but only for the statement as written{}. A proof of a port covers the port, not other code.",
            rule.statement
                .as_ref()
                .map(|s| format!(" in {s}"))
                .unwrap_or_default()
        ),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Checks one rule and stores its record in `<data dir>/workflow/<run>/formal.json`.
/// Blocking: call it off the UI thread.
pub fn check(
    data_dir: &Path,
    run: &str,
    project: &Path,
    rule: &Rule,
    timeout: Option<Duration>,
) -> Result<Record, String> {
    check_with_path(
        data_dir,
        run,
        project,
        rule,
        timeout,
        std::env::var_os("PATH").as_deref(),
    )
}

/// [`check`] with `path_var` as the place formal tools are looked for.
pub fn check_with_path(
    data_dir: &Path,
    run: &str,
    project: &Path,
    rule: &Rule,
    timeout: Option<Duration>,
    path_var: Option<&std::ffi::OsStr>,
) -> Result<Record, String> {
    check_for(data_dir, run, project, rule, "", timeout, path_var)
}

/// [`check_with_path`] for the finished work `work` (see [`fingerprint`]).
pub(super) fn check_for(
    data_dir: &Path,
    run: &str,
    project: &Path,
    rule: &Rule,
    work: &str,
    timeout: Option<Duration>,
    path_var: Option<&std::ffi::OsStr>,
) -> Result<Record, String> {
    // The statement counts only when it is a file inside the project
    // (links and `..` followed): a pin of something outside is no pin.
    let statement = rule.statement.as_ref().map(|s| read_in_project(project, s));
    let statement_outside = matches!(statement, Some(Err(Unreadable::Outside)));
    let statement_blank =
        matches!(&statement, Some(Ok(b)) if String::from_utf8_lossy(b).trim().is_empty());
    let statement_pin = match &statement {
        Some(Ok(bytes)) => Some(super::sha256(bytes)),
        _ => None,
    };
    let mut record = Record {
        rule: rule.id.clone(),
        requirement: rule.requirement.clone(),
        claim: rule.claim.clone(),
        assumptions: rule.assumptions.clone(),
        level: rule.level,
        method: rule.method,
        tool: rule.tool.clone(),
        tool_version: None,
        tool_path: None,
        verdict: Verdict::Blocked,
        explanation: String::new(),
        covers: covers(rule),
        statement_pin,
        fingerprint: fingerprint(project, rule, work),
        escape_hatches: Vec::new(),
        evidence: None,
        examples_passed: 0,
        examples_total: 0,
        at: now(),
    };
    let Some(tool) = find_tool(&rule.tool, project, path_var) else {
        record.verdict = Verdict::ToolUnavailable;
        record.explanation = format!(
            "Not checked: `{}` is not installed here (looked {}). Nothing was proved or disproved.",
            rule.tool,
            if rule.tool.contains('/') {
                "in the project"
            } else {
                "on PATH"
            }
        );
        save(data_dir, run, &record)?;
        return Ok(record);
    };
    record.tool_version = tool_version(&tool, &rule.version_args, project);
    // A verifier the project holds is whatever its authors wrote.
    let own = inside(project, &tool);
    let recognized = is_recognized(&tool) && !own;
    record.tool_path = Some(tool);
    if rule.method == Method::Proof {
        // What a proof needs before the command is even worth running. A
        // missing piece is "not verified", never a pass of the command.
        let direct = if recognized {
            record.tool_path.as_deref().map_or_else(
                || Err("the verifier was not resolved".to_string()),
                |tool| runs_directly(&rule.command, tool, project, path_var),
            )
        } else {
            Ok(Vec::new())
        };
        let passed = match direct {
            Ok(words) if recognized => passed_sources(&words, project, &rule.sources),
            other => other.map(|_| Vec::new()),
        };
        let command = passed.as_ref().err().cloned();
        let proof_context = ProofContext {
            statement_outside,
            statement_blank,
            command,
        };
        if let Some(why) = missing_for_proof(rule, &record, recognized, &proof_context) {
            record.verdict = Verdict::NotVerified;
            record.explanation = format!("Not verified: {why}. Nothing was proved.");
            save(data_dir, run, &record)?;
            return Ok(record);
        }
        record.escape_hatches = scan_escape_hatches(
            project,
            &rule.sources,
            &effective_hatches(rule, recognized),
            recognized,
        );
        if !record.escape_hatches.is_empty() {
            record.verdict = Verdict::NotProved;
            record.explanation = format!(
                "Not proved: the source skips proving at {}. A proof with an escape hatch proves nothing.",
                record.escape_hatches.join(", ")
            );
            save(data_dir, run, &record)?;
            return Ok(record);
        }
        // Escape hatches come first (they are the more telling answer); then
        // what ties the statement to the checked code.
        let structure = if recognized {
            structure_problem(project, rule, passed.as_deref().unwrap_or_default())
        } else {
            None
        };
        if let Some(why) = structure {
            record.verdict = Verdict::NotVerified;
            record.explanation = format!("Not verified: {why}. Nothing was proved.");
            save(data_dir, run, &record)?;
            return Ok(record);
        }
    }
    let command = TestCommand {
        id: format!("formal-{}", rule.id),
        command: rule.command.clone(),
        mandatory: true,
        inputs: Vec::new(),
    };
    let result: CheckRun = checks::run(
        data_dir,
        Request {
            run: run.into(),
            ticket: String::new(),
            check: command,
            cwd: project.to_path_buf(),
            fingerprint: String::new(),
            selection: Selection::All,
            timeout,
            force: true,
        },
        |_| {},
    );
    record.evidence = Some(result.evidence.clone());
    let individual: Vec<_> = result.cases.iter().filter(|c| !c.group).collect();
    record.examples_total = individual.len();
    record.examples_passed = individual
        .iter()
        .filter(|c| c.state == CaseState::Pass)
        .count();
    // The failing case's own diagnostics when the runner gave them,
    // otherwise the end of the tool's output.
    let obstacle = || {
        let case = result
            .cases
            .iter()
            .filter(|c| matches!(c.state, CaseState::Fail | CaseState::Blocked))
            .find_map(|c| {
                c.failure
                    .clone()
                    .map(|f| (c.group, format!("{}: {}", c.label, first_lines(&f, 6))))
            });
        match case {
            Some((false, text)) => text,
            Some((true, text)) => format!("{text} Output: {}", last_lines(&result.evidence, 6)),
            None => last_lines(&result.evidence, 8),
        }
    };
    match (result.state, rule.method) {
        (CaseState::Pass, Method::Proof)
            if recognized
                && (result.exit_code != Some(0) || result.ended != checks::ProcessEnd::Exited) =>
        {
            record.verdict = Verdict::NotVerified;
            record.explanation = format!(
                "Not verified: {} did not end by itself with status 0 (exit {}).",
                rule.tool,
                result
                    .exit_code
                    .map_or("none".to_string(), |c| c.to_string())
            );
        }
        (CaseState::Pass, Method::Proof) if recognized => match obligations(&result.evidence) {
            Some((verified, 0)) if verified > 0 => {
                record.verdict = Verdict::Proved;
                record.explanation = format!(
                    "Proved for the model: {} accepted the pinned statement and resolved {verified} obligation(s), with no escape hatch.",
                    rule.tool
                );
            }
            Some((verified, errors)) => {
                record.verdict = Verdict::NotVerified;
                record.explanation = format!(
                    "Not verified: {} reported {verified} verified and {errors} error(s); an obligation is unresolved.",
                    rule.tool
                );
            }
            None => {
                record.verdict = Verdict::NotVerified;
                record.explanation = format!(
                    "Not verified: {} exited with status 0 but did not report its obligations, so nothing shows that the proof was checked.",
                    rule.tool
                );
            }
        },
        (CaseState::Pass, Method::Proof) => {
            record.verdict = Verdict::CommandCompleted;
            record.explanation = format!(
                "Command completed: `{}` ended with status 0, but it is not a recognized verifier ({}{}), so this is no formal evidence and nothing was proved.",
                rule.tool,
                RECOGNIZED.join(", "),
                if own {
                    "; a file inside the project never is one"
                } else {
                    ""
                }
            );
        }
        (CaseState::Pass, Method::Examples) if result.executed() > 0 => {
            record.verdict = Verdict::ExamplesHold;
            record.explanation = format!(
                "The examples agree with the rule ({} of {} cases). This checks examples, not every case.",
                record.examples_passed, record.examples_total
            );
        }
        (CaseState::Pass, Method::Examples) => {
            record.verdict = Verdict::CommandCompleted;
            record.explanation = "Command completed: it ended with status 0 but reported no example, so no example was checked."
                .to_string();
        }
        // The verifier reported its obligations and some failed. Its closing
        // `error: aborting due to…` reads like a build that broke.
        (CaseState::Fail | CaseState::Blocked, Method::Proof)
            if recognized
                && result.ended == checks::ProcessEnd::Exited
                && obligations(&result.evidence).is_some_and(|(_, errors)| errors > 0) =>
        {
            record.verdict = Verdict::NotProved;
            record.explanation = format!(
                "Not proved: {} left an obligation unresolved. First: {}",
                rule.tool,
                first_error(&result.evidence)
            );
        }
        (CaseState::Fail, Method::Proof) => {
            record.verdict = Verdict::NotProved;
            record.explanation = format!("Not proved. Obstacle: {}", obstacle());
        }
        (CaseState::Fail, Method::Examples) => {
            record.verdict = Verdict::ExamplesFail;
            record.explanation = format!(
                "{} of {} examples disagree with the rule. First: {}",
                record.examples_total - record.examples_passed,
                record.examples_total.max(1),
                obstacle()
            );
        }
        (state, _) => {
            record.verdict = Verdict::Blocked;
            record.explanation = format!("Not decided ({}): {}", state.label(), obstacle());
        }
    }
    save(data_dir, run, &record)?;
    Ok(record)
}

/// What stops a proof from counting before it runs: the statement file, its
/// pin in the approved contract, the verifier's version and the sources the
/// proof covers. Only a recognized verifier can be asked for more than the
/// statement; for any other tool nothing can make the result a proof.
fn missing_for_proof(
    rule: &Rule,
    record: &Record,
    recognized: bool,
    context: &ProofContext,
) -> Option<String> {
    let Some(statement) = &rule.statement else {
        return Some("the rule names no statement file".into());
    };
    if context.statement_blank {
        return Some(format!(
            "the statement file {statement} is empty, so there is nothing to prove"
        ));
    }
    if context.statement_outside {
        return Some(format!(
            "the statement file {statement} is outside the project, so it is not the pinned statement of this project"
        ));
    }
    let Some(hash) = &record.statement_pin else {
        return Some(format!(
            "the statement file {statement} is missing or unreadable"
        ));
    };
    if !recognized {
        return None;
    }
    match &rule.pin {
        None => {
            return Some(format!(
                "the statement {statement} is not pinned to the approved contract"
            ));
        }
        Some(pin) if !pin_matches(pin, hash) => {
            return Some(format!(
                "the statement {statement} is not the one the contract pinned (it changed after approval)"
            ));
        }
        Some(_) => {}
    }
    match (&rule.version, &record.tool_version) {
        (_, None) => {
            return Some(format!(
                "the version of {} could not be read, so the version match is unknown",
                rule.tool
            ));
        }
        (Some(want), Some(have)) if !have.contains(want.as_str()) => {
            return Some(format!(
                "{} is version `{have}`, not the `{want}` the contract expects",
                rule.tool
            ));
        }
        _ => {}
    }
    if rule.sources.is_empty() {
        return Some("the rule lists no source, so what the proof covers is unknown".into());
    }
    context.command.clone()
}

/// What the check found out about the rule before running its command.
struct ProofContext {
    /// The statement file resolves to somewhere outside the project.
    statement_outside: bool,
    /// The statement file has nothing but whitespace.
    statement_blank: bool,
    /// Why the command is not the recognized verifier run directly.
    command: Option<String>,
}

/// `pin` (16 or more hex digits, optional `sha256:`) is the start of `hash`.
fn pin_matches(pin: &str, hash: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_start_matches("sha256:")
            .trim_end_matches('\u{2026}')
            .to_ascii_lowercase()
    };
    let (pin, hash) = (norm(pin), norm(hash));
    pin.len() >= 16 && pin.chars().all(|c| c.is_ascii_hexdigit()) && hash.starts_with(&pin)
}

/// Verus's `verification results:: N verified, M errors` line in the log.
fn obligations(log: &Path) -> Option<(u64, u64)> {
    let text = std::fs::read_to_string(log).ok()?;
    // The verifier's own line: it starts the line (an echo, a quotation or a
    // diagnostic that mentions it does not).
    let line = text.lines().rev().find(|l| {
        l.strip_prefix("stderr| ")
            .unwrap_or(l)
            .trim_start()
            .starts_with("verification results::")
    })?;
    let rest = line.split("verification results::").nth(1)?;
    let number = |word: &str| -> Option<u64> {
        let words: Vec<&str> = rest
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        words
            .windows(2)
            .find(|w| w[1].starts_with(word))
            .and_then(|w| w[0].parse().ok())
    };
    // A diagnostic error anywhere in the output is an unresolved obligation
    // too, whatever the summary line says.
    let ansi = regex::Regex::new("\u{1b}\\[[0-9;]*[A-Za-z]").expect("a valid pattern");
    let diagnostics = ansi
        .replace_all(&text, "")
        .to_ascii_lowercase()
        .lines()
        .map(|l| l.strip_prefix("stderr| ").unwrap_or(l).trim_start())
        .filter(|l| l.starts_with("error:") || l.starts_with("error["))
        .count() as u64;
    Some((number("verified")?, number("error")? + diagnostics))
}

/// The first diagnostic error in the log, with the place it points at. The two
/// outputs are written as they arrive, so the place is read from the same one.
fn first_error(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let (stderr, stdout): (Vec<&str>, Vec<&str>) =
        text.lines().partition(|l| l.starts_with("stderr| "));
    for lines in [stderr, stdout] {
        let lines: Vec<&str> = lines
            .iter()
            .map(|l| l.strip_prefix("stderr| ").unwrap_or(l).trim())
            .collect();
        if let Some(at) = lines.iter().position(|l| l.starts_with("error")) {
            return first_lines(&lines[at..].join("\n"), 2);
        }
    }
    String::new()
}

fn first_lines(text: &str, n: usize) -> String {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .take(n)
        .collect::<Vec<_>>()
        .join(" / ")
}

fn last_lines(path: &Path, n: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with("# ") && !l.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(n)..].join(" / ")
}

fn save(data_dir: &Path, run: &str, record: &Record) -> Result<(), String> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut records = load_records(data_dir, run)?;
    records.insert(record.rule.clone(), record.clone());
    let json = serde_json::to_vec_pretty(&records).map_err(|e| e.to_string())?;
    checks::write_atomic(&records_path(data_dir, run), &json)
}

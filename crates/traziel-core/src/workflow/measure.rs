//! How much context a dispatched prompt carries, counted from the prompt and
//! what was put in it. These are character and report counts, kept locally per
//! ticket; they say nothing about billed tokens.
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Measure {
    /// Characters of the whole prompt.
    pub chars: usize,
    /// Reports of other tickets whose text is in the prompt.
    pub reports_included: usize,
    /// Characters of those reports as sent.
    pub report_chars: usize,
    /// Reports of other tickets the prompt only points to.
    pub reports_referenced: usize,
}
impl Measure {
    pub fn of(prompt: &str, included: &[&str], referenced: usize) -> Self {
        Self {
            chars: prompt.chars().count(),
            reports_included: included.len(),
            report_chars: included.iter().map(|r| r.chars().count()).sum(),
            reports_referenced: referenced,
        }
    }
}

/// One dispatch, as kept in `<run dir>/context.jsonl`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub ticket: String,
    pub role: String,
    pub attempt: u32,
    #[serde(flatten)]
    pub measure: Measure,
}

pub fn path(data_dir: &Path, run: &str) -> PathBuf {
    super::checks::run_dir(data_dir, run).join("context.jsonl")
}

/// Appends one line. A measurement that cannot be written is not worth failing
/// a dispatch for, so callers may ignore the error.
pub fn record(data_dir: &Path, run: &str, entry: &Entry) -> Result<(), String> {
    let path = path(data_dir, run);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut line = serde_json::to_string(entry).map_err(|e| e.to_string())?;
    line.push('\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .map_err(|e| e.to_string())
}

/// Every dispatch recorded for the run, oldest first.
pub fn load(data_dir: &Path, run: &str) -> Vec<Entry> {
    std::fs::read_to_string(path(data_dir, run))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

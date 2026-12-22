//! Read earlier profile namespaces without rewriting saved conversations.
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

static SOURCE: OnceLock<String> = OnceLock::new();
/// What the import record's file name suggests: a copy may be named anything.
static SUGGESTED: OnceLock<String> = OnceLock::new();

pub(crate) fn valid_namespace(key: &str) -> bool {
    (3..=64).contains(&key.len())
        && key != "traziel"
        && key
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// The desktop process opens one profile. Use its import record even when
/// the source directory has subsequently been removed.
pub(crate) fn use_source(database: &Path) {
    if let Some(key) = database
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| valid_namespace(s))
    {
        let known = crate::store::is_source_database(database);
        let _ = if known { &SOURCE } else { &SUGGESTED }.set(key.to_owned());
    }
}

/// The namespace in the name of an earlier version's import record,
/// `<namespace>-import`.
pub(crate) fn record_namespace(setting: &str) -> Option<&str> {
    setting
        .strip_suffix("-import")
        .filter(|key| *key != "profile" && valid_namespace(key))
}

pub(crate) fn use_namespace(key: &str) {
    let _ = SOURCE.set(key.to_owned());
}

pub(crate) fn namespace() -> &'static str {
    static INSTALLED: OnceLock<String> = OnceLock::new();
    SOURCE.get().unwrap_or_else(|| {
        INSTALLED.get_or_init(|| {
            crate::store::source_database()
                .as_deref()
                .and_then(Path::file_stem)
                .and_then(|s| s.to_str())
                .or_else(|| SUGGESTED.get().map(String::as_str))
                .unwrap_or("traziel")
                .to_owned()
        })
    })
}

/// Preferences under Traziel's own keys. One saved by Traziel wins over the
/// one it came from.
pub(crate) fn preferences(
    saved: impl IntoIterator<Item = (String, String)>,
) -> std::collections::BTreeMap<String, String> {
    let mut values = std::collections::BTreeMap::new();
    let mut earlier = vec![];
    for (key, value) in saved {
        let own = preference_key(key.clone());
        if own == key {
            values.insert(key, value);
        } else {
            earlier.push((own, value));
        }
    }
    for (key, value) in earlier {
        values.entry(key).or_insert(value);
    }
    values
}

pub(crate) fn preference_key(key: String) -> String {
    if let Some(suffix) = key
        .strip_prefix(namespace())
        .filter(|s| s.starts_with(['.', ':']))
    {
        return format!("traziel{suffix}");
    }
    key
}

pub fn name(current: &str) -> String {
    current.replace("traziel", namespace())
}

pub fn mentions(text: &str, current: &str) -> bool {
    text.contains(current) || text.contains(&name(current))
}

pub fn tagged<'a>(raw: &'a str, tag: &str) -> Option<&'a str> {
    [tag.to_owned(), name(tag)].iter().find_map(|tag| {
        let (_, rest) = raw.split_once(&format!("<{tag}>"))?;
        Some(rest.split_once(&format!("</{tag}>"))?.0)
    })
}

pub fn project_file(project: &Path, relative: &str) -> PathBuf {
    project_file_for(project, relative, namespace())
}

fn project_file_for(project: &Path, relative: &str, source: &str) -> PathBuf {
    let own = project.join(".traziel").join(relative);
    let old = project.join(format!(".{source}")).join(relative);
    if !own.exists() && old.exists() {
        old
    } else {
        own
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn earlier_records_name_their_namespace_and_own_preferences_win() {
        assert_eq!(record_namespace("archive-import"), Some("archive"));
        assert_eq!(record_namespace("profile-import"), None);
        assert_eq!(record_namespace("archive-import-error"), None);
        let own = [("traziel.theme".to_owned(), "dark".to_owned())];
        assert_eq!(preferences(own.clone()), own.into_iter().collect());
    }
    #[test]
    fn prefer_current_files_and_reject_invalid_profile_names() {
        assert!(!valid_namespace("../x"));
        assert!(!valid_namespace("traziel"));
        assert!(valid_namespace("archive"));
        assert_eq!(tagged("a <traziel_x>2</traziel_x>", "traziel_x"), Some("2"));
        assert_eq!(tagged("<traziel_x>2", "traziel_x"), None);
        let dir = tempfile::tempdir().unwrap();
        let file = |p: &str| dir.path().join(p);
        let resolved = || project_file_for(dir.path(), "a.json", "archive");
        assert_eq!(resolved(), file(".traziel/a.json"));
        std::fs::create_dir(file(".archive")).unwrap();
        std::fs::write(file(".archive/a.json"), "").unwrap();
        assert_eq!(resolved(), file(".archive/a.json"));
        std::fs::create_dir(file(".traziel")).unwrap();
        std::fs::write(file(".traziel/a.json"), "").unwrap();
        assert_eq!(resolved(), file(".traziel/a.json"));
    }
}

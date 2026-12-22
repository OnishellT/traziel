//! How a delegated ticket reads in the app: who works on it, in words.
use traziel_core::provider::Kind;

/// `Implement · Sonnet` or `Implement · Claude Code`: the role and the model
/// (or the harness when the harness' own default model is used).
pub(crate) fn worker_label(role: &str, harness: &str, model: Option<&str>) -> String {
    format!("{role} · {}", model_label(harness, model))
}

/// The model's name, or the harness' when its default model is used.
pub(crate) fn model_label(harness: &str, model: Option<&str>) -> String {
    crate::pickers::model_name(Kind::from_id(harness), model).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worker_reads_as_role_then_model_or_harness() {
        assert_eq!(
            worker_label("Implement", "claude", Some("sonnet")),
            "Implement · Sonnet"
        );
        assert_eq!(
            worker_label("Implement", "claude", None),
            "Implement · Claude Code"
        );
        assert_eq!(model_label("codex", None), "Codex");
    }
}

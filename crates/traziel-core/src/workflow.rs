//! Engineering workflow core (no UI): inheritable settings, versioned
//! templates, the approved contract and the event-sourced engine (phases,
//! tickets, gates, intents, invalidation, context packages and the delivery
//! report). Design: docs/native/engineering-workflow.md.
//!
//! Nothing here touches the user's model, provider or credential settings; the
//! only persisted keys are the `workflow-*` entries written by [`store`] and
//! the `workflow_events`/`workflow_intents` tables behind [`log::EventLog`].
pub mod attention;
pub mod audit;
pub mod board;
pub mod checks;
pub mod commands;
pub mod context;
pub mod contract;
pub mod delegation;
pub mod delivery;
pub mod docs;
pub mod engine;
pub mod facts;
pub mod flow;
pub mod formal;
pub mod grid;
pub mod log;
pub mod measure;
pub mod metrics;
pub mod outside;
pub mod phase;
pub mod pipeline;
pub mod proof;
pub mod report;
pub mod reproduce;
pub mod resume;
pub mod retry;
pub mod settings;
pub mod spec;
pub mod standing;
pub mod store;
pub mod template;
pub mod ticket;
pub mod work;

#[cfg(test)]
mod board_tests;

use sha2::{Digest, Sha256};

/// `sha256:<hex>` of `bytes`. Shared by templates and contracts so every hash
/// shown in the app has one format.
pub fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(7 + 64);
    out.push_str("sha256:");
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Canonical JSON: object keys sorted, no whitespace. Independent of whether a
/// workspace crate turns on serde_json's `preserve_order`.
pub fn canonical_json(value: &serde_json::Value) -> String {
    use serde_json::Value;
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push('{');
                for (i, key) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(key.clone()).to_string());
                    out.push(':');
                    write(&map[key], out);
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

/// Hash of a serializable value's canonical JSON.
pub fn canonical_hash<T: serde::Serialize>(value: &T) -> Result<String, String> {
    let value = serde_json::to_value(value).map_err(|e| e.to_string())?;
    Ok(sha256(canonical_json(&value).as_bytes()))
}

#[cfg(test)]
mod attention_tests;
#[cfg(all(test, unix))]
mod checks_tests;
#[cfg(test)]
mod cinema_tests;
#[cfg(test)]
mod delivery_tests;
#[cfg(test)]
mod efficiency_tests;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod evidence_tests;
#[cfg(all(test, unix))]
mod grid_tests;
#[cfg(test)]
mod metrics_tests;
#[cfg(test)]
mod organization_tests;
#[cfg(test)]
mod proof_tests;
#[cfg(test)]
mod rules_tests;
#[cfg(test)]
mod spec_tests;
#[cfg(test)]
mod tests;

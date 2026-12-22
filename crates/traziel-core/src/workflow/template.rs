//! Contract templates: one built-in default plus user-edited versions.
//! Versions are immutable; editing appends a new version, so a contract that
//! froze an older version never changes.
use serde::{Deserialize, Serialize};

pub const BUILTIN_ID: &str = "builtin:default";

const BUILTIN_BODY: &str = "# Pedido\n\n{{request}}\n\n\
## Qué se hará\n\n{{will_do}}\n\n\
## Cómo se comprobará\n\n{{how_checked}}\n\n\
## Fuera de alcance\n\n{{out_of_scope}}\n\n\
## Requisitos\n\n{{requirements}}\n\n\
## Proyecto\n\n{{project}} · pruebas: {{test_commands}}\n";

/// Placeholders a template may use.
pub const PLACEHOLDERS: [&str; 7] = [
    "request",
    "will_do",
    "how_checked",
    "out_of_scope",
    "requirements",
    "project",
    "test_commands",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateVersion {
    pub id: String,
    pub version: u32,
    pub name: String,
    pub body: String,
    /// `sha256:` of the canonical `{id, version, name, body}`.
    pub hash: String,
    pub created_at: u64,
}
impl TemplateVersion {
    fn new(id: String, version: u32, name: String, body: String, created_at: u64) -> Self {
        let hash = content_hash(&id, version, &name, &body);
        Self {
            id,
            version,
            name,
            body,
            hash,
            created_at,
        }
    }
    /// True when the stored hash still matches the content.
    pub fn verify(&self) -> bool {
        self.hash == content_hash(&self.id, self.version, &self.name, &self.body)
    }
}

fn content_hash(id: &str, version: u32, name: &str, body: &str) -> String {
    super::canonical_hash(&serde_json::json!({
        "id": id, "version": version, "name": name, "body": body,
    }))
    .expect("plain JSON")
}

pub fn builtin() -> TemplateVersion {
    TemplateVersion::new(
        BUILTIN_ID.into(),
        1,
        "Predeterminada".into(),
        BUILTIN_BODY.into(),
        0,
    )
}

/// User-edited templates. The built-in one is always available and never stored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    versions: Vec<TemplateVersion>,
}
impl Library {
    pub fn versions(&self) -> &[TemplateVersion] {
        &self.versions
    }
    /// Latest version of every template id, built-in first.
    pub fn templates(&self) -> Vec<TemplateVersion> {
        let mut out = vec![builtin()];
        for version in &self.versions {
            if let Some(latest) = self.latest(&version.id) {
                if !out.iter().any(|t| t.id == latest.id) {
                    out.push(latest);
                }
            }
        }
        out
    }
    pub fn latest(&self, id: &str) -> Option<TemplateVersion> {
        if id == BUILTIN_ID {
            return Some(builtin());
        }
        self.versions
            .iter()
            .filter(|t| t.id == id)
            .max_by_key(|t| t.version)
            .cloned()
    }
    pub fn get(&self, id: &str, version: u32) -> Option<TemplateVersion> {
        if id == BUILTIN_ID {
            return (version == 1).then(builtin);
        }
        self.versions
            .iter()
            .find(|t| t.id == id && t.version == version)
            .cloned()
    }
    /// Saves an edit as a new version (unchanged content returns the latest).
    /// The built-in template is read-only: copy it under a new id.
    pub fn save(
        &mut self,
        id: &str,
        name: &str,
        body: &str,
        created_at: u64,
    ) -> Result<TemplateVersion, String> {
        if id == BUILTIN_ID {
            return Err("the built-in template cannot be edited; save it under a new id".into());
        }
        if id.trim().is_empty() || name.trim().is_empty() {
            return Err("a template needs an id and a name".into());
        }
        let unknown = unknown_placeholders(body);
        if !unknown.is_empty() {
            return Err(format!("unknown placeholders: {}", unknown.join(", ")));
        }
        let latest = self.latest(id);
        if latest
            .as_ref()
            .is_some_and(|t| t.name == name && t.body == body)
        {
            return Ok(latest.unwrap());
        }
        let version = latest.map_or(1, |t| t.version + 1);
        let template =
            TemplateVersion::new(id.into(), version, name.into(), body.into(), created_at);
        self.versions.push(template.clone());
        Ok(template)
    }
}

/// Values substituted into `{{placeholder}}`s.
#[derive(Clone, Debug, Default)]
pub struct RenderContext {
    pub request: String,
    pub will_do: Vec<String>,
    pub how_checked: Vec<String>,
    pub out_of_scope: Vec<String>,
    /// `(id, text)`.
    pub requirements: Vec<(String, String)>,
    pub project: String,
    pub test_commands: Vec<String>,
}
impl RenderContext {
    /// Sample data for the settings preview.
    pub fn sample() -> Self {
        Self {
            request: "Añadir exportación CSV al informe mensual.".into(),
            will_do: vec!["Botón «Exportar CSV» en el informe.".into()],
            how_checked: vec!["Prueba unitaria del formato y prueba en la app.".into()],
            out_of_scope: vec!["Otros formatos (XLSX, PDF).".into()],
            requirements: vec![(
                "R1".into(),
                "El CSV contiene todas las filas visibles.".into(),
            )],
            project: "ejemplo".into(),
            test_commands: vec!["cargo test".into()],
        }
    }
    fn value(&self, key: &str) -> Option<String> {
        let list = |items: &[String]| {
            if items.is_empty() {
                "—".to_string()
            } else {
                items
                    .iter()
                    .map(|i| format!("- {i}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        };
        Some(match key {
            "request" => self.request.clone(),
            "will_do" => list(&self.will_do),
            "how_checked" => list(&self.how_checked),
            "out_of_scope" => list(&self.out_of_scope),
            "requirements" => list(
                &self
                    .requirements
                    .iter()
                    .map(|(id, text)| format!("**{id}** {text}"))
                    .collect::<Vec<_>>(),
            ),
            "project" => self.project.clone(),
            "test_commands" => {
                if self.test_commands.is_empty() {
                    "—".into()
                } else {
                    self.test_commands.join(", ")
                }
            }
            _ => return None,
        })
    }
}

fn placeholders(body: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = body[from..].find("{{").map(|i| from + i) {
        let Some(end) = body[start + 2..].find("}}").map(|i| start + 2 + i) else {
            break;
        };
        out.push((start, end + 2, body[start + 2..end].trim()));
        from = end + 2;
    }
    out
}

pub fn unknown_placeholders(body: &str) -> Vec<String> {
    let mut out: Vec<String> = placeholders(body)
        .into_iter()
        .filter(|(_, _, key)| !PLACEHOLDERS.contains(key))
        .map(|(_, _, key)| key.to_string())
        .collect();
    out.dedup();
    out
}

pub fn render(template: &TemplateVersion, context: &RenderContext) -> String {
    let body = &template.body;
    let mut out = String::with_capacity(body.len());
    let mut last = 0;
    for (start, end, key) in placeholders(body) {
        out.push_str(&body[last..start]);
        match context.value(key) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&body[start..end]),
        }
        last = end;
    }
    out.push_str(&body[last..]);
    out
}

/// What the settings screen shows next to a template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub id: String,
    pub version: u32,
    pub hash: String,
    pub rendered: String,
}
pub fn preview(template: &TemplateVersion) -> Preview {
    Preview {
        id: template.id.clone(),
        version: template.version,
        hash: template.hash.clone(),
        rendered: render(template, &RenderContext::sample()),
    }
}

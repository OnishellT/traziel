//! Three-state workflow settings: global and per project, with inheritance.
//!
//! Resolution order for shared keys: project (if not `Inherit`) → global (if
//! not `Inherit`) → built-in default. `Disabled` is an explicit choice and is
//! never the same as inheriting.
use crate::provider::Kind;
use serde::{Deserialize, Serialize};

/// One shareable key as stored at a level.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
pub enum Setting<T> {
    #[default]
    Inherit,
    Value(T),
    Disabled,
}

impl<T> Setting<T> {
    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Default,
    Global,
    Project,
}

/// The value a run uses, where it came from and whether it is switched off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effective<T> {
    /// `None` only when `disabled`.
    pub value: Option<T>,
    pub origin: Origin,
    pub disabled: bool,
}

pub fn resolve<T: Clone>(
    default: &T,
    global: &Setting<T>,
    project: Option<&Setting<T>>,
) -> Effective<T> {
    let level = |setting: &Setting<T>, origin| match setting {
        Setting::Inherit => None,
        Setting::Value(v) => Some(Effective {
            value: Some(v.clone()),
            origin,
            disabled: false,
        }),
        Setting::Disabled => Some(Effective {
            value: None,
            origin,
            disabled: true,
        }),
    };
    project
        .and_then(|p| level(p, Origin::Project))
        .or_else(|| level(global, Origin::Global))
        .unwrap_or_else(|| Effective {
            value: Some(default.clone()),
            origin: Origin::Default,
            disabled: false,
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Clarify,
    Design,
    Implement,
    Review,
}
impl Role {
    pub const ALL: [Self; 4] = [Self::Clarify, Self::Design, Self::Implement, Self::Review];
    /// The word the UI uses for who works.
    pub fn label(self) -> &'static str {
        match self {
            Self::Clarify => "Clarify",
            Self::Design => "Design",
            Self::Implement => "Implement",
            Self::Review => "Review",
        }
    }
}

/// Harness and model for a role. `model: None` keeps whatever model the user
/// already uses in that harness; nothing global is changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleAssignment {
    /// A `provider::Kind` id, e.g. `claude`.
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}
impl RoleAssignment {
    pub fn kind(&self) -> Option<Kind> {
        Kind::parse(&self.harness)
    }
}
impl Default for RoleAssignment {
    fn default() -> Self {
        Self {
            harness: Kind::Claude.id().into(),
            model: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Roles {
    pub clarify: Setting<RoleAssignment>,
    pub design: Setting<RoleAssignment>,
    pub implement: Setting<RoleAssignment>,
    pub review: Setting<RoleAssignment>,
}
impl Roles {
    pub fn get(&self, role: Role) -> &Setting<RoleAssignment> {
        match role {
            Role::Clarify => &self.clarify,
            Role::Design => &self.design,
            Role::Implement => &self.implement,
            Role::Review => &self.review,
        }
    }
    pub fn get_mut(&mut self, role: Role) -> &mut Setting<RoleAssignment> {
        match role {
            Role::Clarify => &mut self.clarify,
            Role::Design => &mut self.design,
            Role::Implement => &mut self.implement,
            Role::Review => &mut self.review,
        }
    }
}

pub const MAX_AGENTS: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub max_agents: u32,
    pub ticket_minutes: u32,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_agents: MAX_AGENTS,
            ticket_minutes: 60,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridDensity {
    #[default]
    Comfortable,
    Compact,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presentation {
    pub animate_delegation: bool,
    pub grid_density: GridDensity,
}
impl Default for Presentation {
    fn default() -> Self {
        Self {
            animate_delegation: true,
            grid_density: GridDensity::Comfortable,
        }
    }
}

pub const DEFAULT_RETRIES: u32 = 2;

/// Keys available both globally and per project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shared {
    pub enabled: Setting<bool>,
    /// Template id; the latest version of that id is used until a contract freezes one.
    pub template: Setting<String>,
    pub roles: Roles,
    pub limits: Setting<Limits>,
    pub retries: Setting<u32>,
    pub presentation: Setting<Presentation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Enabled,
    Template,
    Role(Role),
    Limits,
    Retries,
    Presentation,
}
impl Key {
    pub const ALL: [Self; 9] = [
        Self::Enabled,
        Self::Template,
        Self::Role(Role::Clarify),
        Self::Role(Role::Design),
        Self::Role(Role::Implement),
        Self::Role(Role::Review),
        Self::Limits,
        Self::Retries,
        Self::Presentation,
    ];
    /// Limits are a safety cap: they can be inherited or overridden, never removed.
    pub fn allows_disabled(self) -> bool {
        !matches!(self, Self::Limits)
    }
}

impl Shared {
    /// "Volver a heredar" for one key.
    pub fn inherit(&mut self, key: Key) {
        match key {
            Key::Enabled => self.enabled = Setting::Inherit,
            Key::Template => self.template = Setting::Inherit,
            Key::Role(role) => *self.roles.get_mut(role) = Setting::Inherit,
            Key::Limits => self.limits = Setting::Inherit,
            Key::Retries => self.retries = Setting::Inherit,
            Key::Presentation => self.presentation = Setting::Inherit,
        }
    }
    pub fn disable(&mut self, key: Key) -> Result<(), String> {
        if !key.allows_disabled() {
            return Err(format!("{key:?} cannot be disabled"));
        }
        match key {
            Key::Enabled => self.enabled = Setting::Disabled,
            Key::Template => self.template = Setting::Disabled,
            Key::Role(role) => *self.roles.get_mut(role) = Setting::Disabled,
            Key::Limits => unreachable!(),
            Key::Retries => self.retries = Setting::Disabled,
            Key::Presentation => self.presentation = Setting::Disabled,
        }
        Ok(())
    }
    pub fn is_inherit(&self, key: Key) -> bool {
        match key {
            Key::Enabled => self.enabled.is_inherit(),
            Key::Template => self.template.is_inherit(),
            Key::Role(role) => self.roles.get(role).is_inherit(),
            Key::Limits => self.limits.is_inherit(),
            Key::Retries => self.retries.is_inherit(),
            Key::Presentation => self.presentation.is_inherit(),
        }
    }

    /// Every problem, so the settings UI can show them all at once.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        for role in Role::ALL {
            if let Setting::Value(assignment) = self.roles.get(role) {
                if assignment.kind().is_none() {
                    errors.push(format!(
                        "{role:?}: unknown harness `{}`",
                        assignment.harness
                    ));
                }
                if assignment
                    .model
                    .as_deref()
                    .is_some_and(|m| m.trim().is_empty())
                {
                    errors.push(format!("{role:?}: empty model; leave it unset instead"));
                }
            }
        }
        match &self.limits {
            Setting::Value(limits) => {
                if !(1..=MAX_AGENTS).contains(&limits.max_agents) {
                    errors.push(format!("max_agents must be 1..={MAX_AGENTS}"));
                }
                if limits.ticket_minutes == 0 {
                    errors.push("ticket_minutes must be positive".into());
                }
            }
            Setting::Disabled => errors.push("limits cannot be disabled".into()),
            Setting::Inherit => {}
        }
        if let Setting::Value(id) = &self.template {
            if id.trim().is_empty() {
                errors.push("template id is empty".into());
            }
        }
        errors
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Global {
    pub shared: Shared,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestCommand {
    pub id: String,
    pub command: String,
    #[serde(default = "yes")]
    pub mandatory: bool,
    /// Paths whose changes invalidate this check's previous result.
    #[serde(default)]
    pub inputs: Vec<String>,
}
fn yes() -> bool {
    true
}

/// Project level: the shared keys plus project-only data. Jira holds only the
/// project key; credentials stay in `jira-config.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub shared: Shared,
    pub paths: Vec<String>,
    pub test_commands: Vec<TestCommand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jira_project: Option<String>,
    /// Formal rule commands the user allowed to run, as
    /// [`super::formal::approval`] hashes. Kept here, never in the project.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub formal_allowed: Vec<String>,
}
impl Project {
    pub fn validate(&self) -> Vec<String> {
        let mut errors = self.shared.validate();
        let mut seen = std::collections::HashSet::new();
        for check in &self.test_commands {
            if check.id.trim().is_empty() || check.command.trim().is_empty() {
                errors.push("test commands need an id and a command".into());
            } else if !seen.insert(check.id.as_str()) {
                errors.push(format!("duplicate test command id `{}`", check.id));
            }
        }
        if let Some(key) = &self.jira_project {
            let valid = !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                && key.starts_with(|c: char| c.is_ascii_uppercase());
            if !valid {
                errors.push(format!("`{key}` is not a Jira project key"));
            }
        }
        errors
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub enabled: Effective<bool>,
    pub template: Effective<String>,
    pub roles: Vec<(Role, Effective<RoleAssignment>)>,
    pub limits: Effective<Limits>,
    pub retries: Effective<u32>,
    pub presentation: Effective<Presentation>,
    pub paths: Vec<String>,
    pub test_commands: Vec<TestCommand>,
    pub jira_project: Option<String>,
}
impl Resolved {
    /// A disabled `enabled` means off; so does the default.
    pub fn is_enabled(&self) -> bool {
        self.enabled.value == Some(true)
    }
    pub fn role(&self, role: Role) -> &Effective<RoleAssignment> {
        &self.roles.iter().find(|(r, _)| *r == role).unwrap().1
    }
}

pub fn resolve_all(global: &Global, project: Option<&Project>) -> Resolved {
    let g = &global.shared;
    let p = project.map(|p| &p.shared);
    Resolved {
        enabled: resolve(&false, &g.enabled, p.map(|p| &p.enabled)),
        template: resolve(
            &super::template::BUILTIN_ID.to_string(),
            &g.template,
            p.map(|p| &p.template),
        ),
        roles: Role::ALL
            .into_iter()
            .map(|role| {
                (
                    role,
                    resolve(
                        &RoleAssignment::default(),
                        g.roles.get(role),
                        p.map(|p| p.roles.get(role)),
                    ),
                )
            })
            .collect(),
        limits: resolve(&Limits::default(), &g.limits, p.map(|p| &p.limits)),
        retries: resolve(&DEFAULT_RETRIES, &g.retries, p.map(|p| &p.retries)),
        presentation: resolve(
            &Presentation::default(),
            &g.presentation,
            p.map(|p| &p.presentation),
        ),
        paths: project.map(|p| p.paths.clone()).unwrap_or_default(),
        test_commands: project.map(|p| p.test_commands.clone()).unwrap_or_default(),
        jira_project: project.and_then(|p| p.jira_project.clone()),
    }
}

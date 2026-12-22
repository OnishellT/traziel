//! What the settings section shows and how an edit changes a level. Pure
//! functions over the core model, so inheritance is tested without a window.
use traziel_core::{
    provider::Kind,
    workflow::{
        settings::{
            Effective, Global, Key, Limits, Origin, Presentation, Project, Resolved, Role,
            RoleAssignment, Setting, Shared, resolve_all,
        },
        template::Library,
    },
};

/// Which level the section edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Global,
    Project,
}

/// Both levels, because a project row shows what it would inherit.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Data {
    pub global: Global,
    pub project: Project,
    pub library: Library,
}

/// Where a row's value comes from, in words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    /// This level holds its own value or switch-off; "inherit again" applies.
    pub overridden: bool,
    pub disabled: bool,
    pub origin: &'static str,
}

impl Data {
    pub fn level(&self, scope: Scope) -> &Shared {
        match scope {
            Scope::Global => &self.global.shared,
            Scope::Project => &self.project.shared,
        }
    }
    pub fn level_mut(&mut self, scope: Scope) -> &mut Shared {
        match scope {
            Scope::Global => &mut self.global.shared,
            Scope::Project => &mut self.project.shared,
        }
    }
    pub fn resolved(&self, scope: Scope) -> Resolved {
        resolve_all(
            &self.global,
            (scope == Scope::Project).then_some(&self.project),
        )
    }
    /// Problems the core would refuse to save.
    pub fn errors(&self, scope: Scope) -> Vec<String> {
        match scope {
            Scope::Global => self.global.shared.validate(),
            Scope::Project => self.project.validate(),
        }
    }

    pub fn status(&self, scope: Scope, key: Key) -> Status {
        let resolved = self.resolved(scope);
        match key {
            Key::Enabled => status(scope, &self.level(scope).enabled, &resolved.enabled),
            Key::Template => status(scope, &self.level(scope).template, &resolved.template),
            Key::Role(role) => status(
                scope,
                self.level(scope).roles.get(role),
                resolved.role(role),
            ),
            Key::Limits => status(scope, &self.level(scope).limits, &resolved.limits),
            Key::Retries => status(scope, &self.level(scope).retries, &resolved.retries),
            Key::Presentation => status(
                scope,
                &self.level(scope).presentation,
                &resolved.presentation,
            ),
        }
    }

    pub fn set_enabled(&mut self, scope: Scope, on: bool) {
        // Off is the explicit switch-off, so a project can stay off while the
        // global setting is on.
        self.level_mut(scope).enabled = if on {
            Setting::Value(true)
        } else {
            Setting::Disabled
        };
    }
    pub fn set_template(&mut self, scope: Scope, id: &str) {
        self.level_mut(scope).template = Setting::Value(id.to_owned());
    }
    pub fn edit_role(&mut self, scope: Scope, role: Role, edit: impl FnOnce(&mut RoleAssignment)) {
        let mut assignment = self
            .resolved(scope)
            .role(role)
            .value
            .clone()
            .unwrap_or_default();
        edit(&mut assignment);
        *self.level_mut(scope).roles.get_mut(role) = Setting::Value(assignment);
    }
    pub fn edit_limits(&mut self, scope: Scope, edit: impl FnOnce(&mut Limits)) {
        let mut limits = self.resolved(scope).limits.value.unwrap_or_default();
        edit(&mut limits);
        self.level_mut(scope).limits = Setting::Value(limits);
    }
    pub fn set_retries(&mut self, scope: Scope, retries: u32) {
        self.level_mut(scope).retries = Setting::Value(retries);
    }
    pub fn edit_presentation(&mut self, scope: Scope, edit: impl FnOnce(&mut Presentation)) {
        let mut presentation = self.resolved(scope).presentation.value.unwrap_or_default();
        edit(&mut presentation);
        self.level_mut(scope).presentation = Setting::Value(presentation);
    }
    pub fn inherit(&mut self, scope: Scope, key: Key) {
        self.level_mut(scope).inherit(key);
    }
    pub fn turn_off(&mut self, scope: Scope, key: Key) -> Result<(), String> {
        self.level_mut(scope).disable(key)
    }
}

fn status<T>(scope: Scope, level: &Setting<T>, effective: &Effective<T>) -> Status {
    let overridden = !level.is_inherit();
    let origin = match (scope, effective.origin, overridden) {
        (Scope::Project, _, true) => "This project",
        (Scope::Project, Origin::Global, false) => "Inherited from global",
        (Scope::Global, _, true) => "Customized",
        _ => "Default",
    };
    Status {
        overridden,
        disabled: effective.disabled,
        origin,
    }
}

/// The action that drops an override.
pub(crate) fn reset_label(scope: Scope) -> &'static str {
    match scope {
        Scope::Project => "Inherit again",
        Scope::Global => "Restore default",
    }
}

pub(crate) fn off_or(effective: &Effective<impl Sized>, text: impl FnOnce() -> String) -> String {
    if effective.disabled {
        "Off".into()
    } else {
        text()
    }
}

pub(crate) fn harness_label(harness: &str) -> String {
    Kind::parse(harness).map_or_else(|| format!("{harness} (unsupported)"), |k| k.label().into())
}

pub(crate) fn model_label(model: Option<&str>) -> String {
    model.map_or_else(|| "your current model".into(), str::to_owned)
}

pub(crate) fn role_summary(effective: &Effective<RoleAssignment>) -> String {
    off_or(effective, || {
        let value = effective.value.clone().unwrap_or_default();
        format!(
            "{} · {}",
            harness_label(&value.harness),
            model_label(value.model.as_deref())
        )
    })
}

pub(crate) fn role_name(role: Role) -> &'static str {
    match role {
        Role::Clarify => "Clarify",
        Role::Design => "Design",
        Role::Implement => "Implement",
        Role::Review => "Review",
    }
}

/// One line for the closed Roles row: the common choice, the one role that
/// differs, or how many differ.
pub(crate) fn roles_summary(resolved: &Resolved) -> String {
    let summaries: Vec<(Role, String)> = resolved
        .roles
        .iter()
        .map(|(role, e)| (*role, role_summary(e)))
        .collect();
    let common = summaries
        .iter()
        .max_by_key(|(_, s)| summaries.iter().filter(|(_, o)| o == s).count())
        .map(|(_, s)| s.clone())
        .expect("four roles");
    let others: Vec<_> = summaries.iter().filter(|(_, s)| *s != common).collect();
    match others.as_slice() {
        [] => format!("All: {common}"),
        [(role, summary)] => format!("{}: {summary}", role_name(*role)),
        more => format!("{} of {} roles differ", more.len(), summaries.len()),
    }
}

pub(crate) fn template_summary(library: &Library, effective: &Effective<String>) -> String {
    off_or(effective, || {
        let id = effective.value.clone().unwrap_or_default();
        library.latest(&id).map_or_else(
            || format!("Missing: {id}"),
            |t| {
                // The built-in name is part of its stored hash: only shown in English.
                let name = if t.id == traziel_core::workflow::template::BUILTIN_ID {
                    "Default"
                } else {
                    &t.name
                };
                format!("{name} · v{}", t.version)
            },
        )
    })
}

pub(crate) fn limits_summary(effective: &Effective<Limits>) -> String {
    off_or(effective, || {
        let limits = effective.value.clone().unwrap_or_default();
        format!(
            "{} agent{} · {} min per ticket",
            limits.max_agents,
            if limits.max_agents == 1 { "" } else { "s" },
            limits.ticket_minutes
        )
    })
}

pub(crate) fn retries_summary(effective: &Effective<u32>) -> String {
    off_or(effective, || match effective.value.unwrap_or_default() {
        0 => "No retries".into(),
        1 => "1 retry".into(),
        n => format!("{n} retries"),
    })
}

pub(crate) fn density_label(
    density: traziel_core::workflow::settings::GridDensity,
) -> &'static str {
    use traziel_core::workflow::settings::GridDensity;
    match density {
        GridDensity::Comfortable => "Comfortable",
        GridDensity::Compact => "Compact",
    }
}

pub(crate) fn presentation_summary(effective: &Effective<Presentation>) -> String {
    off_or(effective, || {
        let value = effective.value.clone().unwrap_or_default();
        format!(
            "Animation {} · {} grid",
            if value.animate_delegation {
                "on"
            } else {
                "off"
            },
            density_label(value.grid_density).to_lowercase()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> Data {
        Data::default()
    }

    #[test]
    fn a_project_inherits_until_it_overrides_and_goes_back() {
        let mut d = data();
        d.set_template(Scope::Global, "team");
        let inherited = d.status(Scope::Project, Key::Template);
        assert_eq!(inherited.origin, "Inherited from global");
        assert!(!inherited.overridden);

        d.set_template(Scope::Project, "mine");
        let own = d.status(Scope::Project, Key::Template);
        assert_eq!((own.origin, own.overridden), ("This project", true));
        assert_eq!(
            d.resolved(Scope::Project).template.value.as_deref(),
            Some("mine")
        );
        // The global change never reached the overriding project.
        d.set_template(Scope::Global, "other");
        assert_eq!(
            d.resolved(Scope::Project).template.value.as_deref(),
            Some("mine")
        );

        d.inherit(Scope::Project, Key::Template);
        assert_eq!(
            d.resolved(Scope::Project).template.value.as_deref(),
            Some("other")
        );
        assert_eq!(
            d.status(Scope::Project, Key::Template).origin,
            "Inherited from global"
        );
    }

    #[test]
    fn off_is_not_the_same_as_inheriting() {
        let mut d = data();
        d.set_enabled(Scope::Global, true);
        d.set_enabled(Scope::Project, false);
        let s = d.status(Scope::Project, Key::Enabled);
        assert!(s.disabled && s.overridden);
        assert!(!d.resolved(Scope::Project).is_enabled());
        d.inherit(Scope::Project, Key::Enabled);
        assert!(d.resolved(Scope::Project).is_enabled());
        assert!(d.turn_off(Scope::Project, Key::Limits).is_err());
    }

    #[test]
    fn a_role_edit_starts_from_the_effective_assignment() {
        let mut d = data();
        d.edit_role(Scope::Global, Role::Review, |a| {
            a.model = Some("big".into())
        });
        d.edit_role(Scope::Project, Role::Review, |a| a.harness = "codex".into());
        let project = d.resolved(Scope::Project);
        let review = project.role(Role::Review).value.clone().unwrap();
        assert_eq!(
            (review.harness.as_str(), review.model.as_deref()),
            ("codex", Some("big"))
        );
        assert_eq!(roles_summary(&project), "Review: Codex · big");
        assert_eq!(
            roles_summary(&d.resolved(Scope::Global)),
            "Review: Claude Code · big"
        );
    }
}

//! Enrolled principals and binding-derived scope validation.

use super::{Refusal, Result, identity, truthy};
use serde_json::{Value, json};

/// Providers a client credential may name. Each is its own principal: its
/// provider-scope memories stay private to it, while user, project and machine
/// scopes are shared by every principal holding the grant.
pub const CLIENT_PROVIDERS: [&str; 8] = [
    "operator",
    "codex",
    "claude",
    "grok",
    "deepseek-harness",
    "claude-deepseek",
    "codex-deepseek",
    "antigravity",
];

/// An authenticated client: its owner, provider, runtime and project grant.
#[derive(Debug, Clone)]
pub struct Principal {
    pub owner: String,
    pub provider: String,
    pub runtime: String,
    pub projects: Vec<String>,
    pub admin: bool,
}

impl Principal {
    pub fn from_config(data: &Value) -> Result<Self> {
        let provider = identity(data.get("provider"), "provider")?;
        if !CLIENT_PROVIDERS.contains(&provider) {
            return Err(Refusal::new(
                "provider",
                "Provider is not enrolled in this release",
            ));
        }
        let projects = match data.get("projects") {
            Some(Value::Array(items)) if !items.is_empty() => items,
            _ => {
                return Err(Refusal::new(
                    "config",
                    "Client needs explicit project grants",
                ));
            }
        };
        let projects = projects
            .iter()
            .map(|project| match project.as_str() {
                Some("*") => Ok("*".to_owned()),
                _ => identity(Some(project), "project").map(str::to_owned),
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            owner: identity(data.get("owner"), "owner")?.to_owned(),
            provider: provider.to_owned(),
            runtime: identity(data.get("runtime"), "runtime")?.to_owned(),
            projects,
            admin: truthy(data.get("admin")),
        })
    }

    /// The session binding this client may act for.
    pub fn bind(&self, data: Option<&Value>) -> Result<Value> {
        let Some(Value::Object(data)) = data else {
            return Err(Refusal::new("invalid", "Missing session binding"));
        };
        let project = identity(data.get("project"), "project")?;
        if !self.projects.iter().any(|p| p == "*") && !self.projects.iter().any(|p| p == project) {
            return Err(Refusal::with_status(
                "forbidden",
                "Project is outside this client's grant",
                403,
            ));
        }
        Ok(json!({
            "owner": self.owner,
            "provider": self.provider,
            "runtime": self.runtime,
            "project": project,
            "machine": identity(data.get("machine"), "machine")?,
            "session": identity(data.get("session"), "session")?,
        }))
    }
}

/// `scope_for()`: the scope a binding addresses for one kind.
pub fn scope_for(binding: &Value, kind: &str) -> Result<Value> {
    let field = match kind {
        "user" => "owner",
        "project" => "project",
        "machine" => "machine",
        "provider" => "provider",
        "task" => "session",
        _ => return Err(Refusal::new("scope", "Unknown memory scope")),
    };
    Ok(json!({"kind": kind, "id": binding.get(field).cloned().unwrap_or(Value::Null)}))
}

/// `visible()`: same owner, and the record's scope is the binding's.
pub fn visible(record: &Value, binding: &Value) -> bool {
    if record.get("owner") != binding.get("owner") {
        return false;
    }
    let Some(kind) = record.pointer("/scope/kind").and_then(Value::as_str) else {
        return false;
    };
    match scope_for(binding, kind) {
        Ok(scope) => record.get("scope") == Some(&scope),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_enrolled_provider_is_its_own_principal() {
        let config = |provider: &str| {
            json!({
                "owner": "alice",
                "provider": provider,
                "runtime": "local",
                "projects": ["example"],
            })
        };
        for provider in CLIENT_PROVIDERS {
            let principal = Principal::from_config(&config(provider)).unwrap();
            let bound = principal
                .bind(Some(
                    &json!({"project": "example", "machine": "host-b", "session": "s1"}),
                ))
                .unwrap();
            assert_eq!(bound["provider"], provider);
            assert_eq!(scope_for(&bound, "provider").unwrap()["id"], provider);
        }
        assert!(CLIENT_PROVIDERS.contains(&"antigravity"));
        assert!(Principal::from_config(&config("unknown")).is_err());
    }
}

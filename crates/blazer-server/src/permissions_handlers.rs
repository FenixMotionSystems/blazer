//! `/api/permissions`: the person's own permission rules (deny / ask / allow).
//!
//! They are the server's `~/.blazer/permissions.json`, the file every agent
//! this server builds reads on each tool call (`blazer_common::permission_rules`),
//! so an edit applies to the next call without restarting anything.

use std::path::Path;

use axum::{http::StatusCode, response::IntoResponse, Json};
use blazer_common::permission_rules::{PermissionRules, RuleKind};

#[derive(serde::Deserialize)]
pub(crate) struct RuleRequest {
    /// `deny`, `ask` or `allow`. Absent on a removal.
    #[serde(default)]
    pub kind: Option<String>,
    pub rule: String,
}

fn rules_json(rules: &PermissionRules) -> serde_json::Value {
    serde_json::json!({ "deny": rules.deny, "ask": rules.ask, "allow": rules.allow })
}

/// Add `rule` under `kind` in the file at `path`, or remove it everywhere when
/// `kind` is `None`. Errors are written for the person.
pub(crate) fn change_rule(
    path: &Path,
    kind: Option<&str>,
    rule: &str,
) -> Result<PermissionRules, String> {
    let mut rules = PermissionRules::load_from(path);
    match kind {
        Some(kind) => {
            let kind = RuleKind::parse(kind)
                .ok_or_else(|| format!("«{kind}» no es deny, ask ni allow."))?;
            rules.add(kind, rule)?;
        }
        None => {
            if !rules.remove(rule) {
                return Err(format!("No hay ninguna regla «{}».", rule.trim()));
            }
        }
    }
    rules
        .save_to(path)
        .map_err(|e| format!("No se pudo guardar permissions.json: {e}"))?;
    Ok(rules)
}

pub(crate) async fn get_permissions_handler() -> impl IntoResponse {
    Json(rules_json(&PermissionRules::load_user()))
}

async fn apply(kind: Option<String>, rule: String) -> (StatusCode, Json<serde_json::Value>) {
    let Some(path) = PermissionRules::user_path() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "no HOME to keep permissions.json in" })),
        );
    };
    match change_rule(&path, kind.as_deref(), &rule) {
        Ok(rules) => (StatusCode::OK, Json(rules_json(&rules))),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": error })),
        ),
    }
}

/// `POST /api/permissions` `{kind, rule}`: add (or move) a rule.
pub(crate) async fn add_rule_handler(Json(request): Json<RuleRequest>) -> impl IntoResponse {
    let Some(kind) = request.kind else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "falta kind: deny, ask o allow" })),
        );
    };
    apply(Some(kind), request.rule).await
}

/// `DELETE /api/permissions` `{rule}`: remove a rule from every list.
pub(crate) async fn remove_rule_handler(Json(request): Json<RuleRequest>) -> impl IntoResponse {
    apply(None, request.rule).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_added_moved_and_removed_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.json");
        let rules = change_rule(&path, Some("allow"), "shell(cargo *)").unwrap();
        assert_eq!(rules.allow, vec!["bash(cargo *)"]);
        let rules = change_rule(&path, Some("deny"), "bash(cargo *)").unwrap();
        assert!(rules.allow.is_empty());
        assert_eq!(
            PermissionRules::load_from(&path).deny,
            vec!["bash(cargo *)"]
        );
        assert!(change_rule(&path, None, "bash(cargo *)")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn bad_input_is_explained_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.json");
        assert!(change_rule(&path, Some("maybe"), "bash")
            .unwrap_err()
            .contains("deny"));
        assert!(change_rule(&path, Some("deny"), "nope_tool")
            .unwrap_err()
            .contains("nope_tool"));
        assert!(change_rule(&path, None, "bash")
            .unwrap_err()
            .contains("bash"));
        assert!(!path.exists());
    }
}

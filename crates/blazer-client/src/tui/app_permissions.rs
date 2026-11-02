//! `/permisos` (also `/permissions`, `/perm`): the person's own permission
//! rules, in `~/.blazer/permissions.json` (user) and
//! `<repo>/.blazer/permissions.json` (project). The agent re-reads both on
//! every tool call, so the TUI only reads and writes the files.
//!
//! - `/permisos` lists both levels.
//! - `/permisos deny|ask|allow <rule>` adds a user rule (moving it if it was
//!   in another list); `/permisos proyecto deny|ask|allow <rule>` a project one.
//! - `/permisos quitar <rule>` (or `proyecto quitar <rule>`) removes it.

use super::App;
use crate::tui::i18n;
use blazer_common::permission_rules::{PermissionRules, RuleKind};
use std::path::Path;
use unic_langid::LanguageIdentifier;

impl App {
    pub(super) fn permissions_command(&mut self, args: &str) -> String {
        let Some(user) = PermissionRules::user_path() else {
            return i18n::t_simple(&self.lang, "perm-no-home").into_owned();
        };
        let project = PermissionRules::project_path(&Self::current_workspace_dir());
        permissions_command_on(&self.lang, &user, &project, args).unwrap_or_else(|m| m)
    }
}

pub(super) fn permissions_command_on(
    lang: &LanguageIdentifier,
    user: &Path,
    project: &Path,
    args: &str,
) -> Result<String, String> {
    let args = args.trim();
    if args.is_empty() {
        return Ok(list_text(lang, user, project));
    }
    let (path, rest) = match args.split_once(char::is_whitespace) {
        Some((first, rest)) if matches!(first.to_lowercase().as_str(), "proyecto" | "project") => {
            (project, rest.trim())
        }
        _ => (user, args),
    };
    let Some((action, rule)) = rest.split_once(char::is_whitespace) else {
        return Err(i18n::t_simple(lang, "perm-usage").into_owned());
    };
    let rule = rule.trim();
    let mut rules = PermissionRules::load_from(path);
    let message = if matches!(
        action.to_lowercase().as_str(),
        "quitar" | "remove" | "rm" | "borrar"
    ) {
        if !rules.remove(rule) {
            return Err(i18n::t(lang, "perm-not-found", &[("rule", &rule)]).into_owned());
        }
        i18n::t(lang, "perm-removed", &[("rule", &rule)]).into_owned()
    } else {
        let kind = RuleKind::parse(action)
            .ok_or_else(|| i18n::t_simple(lang, "perm-usage").into_owned())?;
        rules.add(kind, rule)?;
        let list = kind_label(lang, kind);
        i18n::t(lang, "perm-added", &[("rule", &rule), ("list", &list)]).into_owned()
    };
    rules.save_to(path).map_err(|error| {
        i18n::t(
            lang,
            "perm-save-failed",
            &[("path", &path.display()), ("error", &error)],
        )
        .into_owned()
    })?;
    Ok(message)
}

fn kind_label(lang: &LanguageIdentifier, kind: RuleKind) -> String {
    let key = match kind {
        RuleKind::Deny => "perm-deny",
        RuleKind::Ask => "perm-ask",
        RuleKind::Allow => "perm-allow",
    };
    i18n::t_simple(lang, key).into_owned()
}

fn level_text(lang: &LanguageIdentifier, title: &str, path: &Path) -> String {
    let rules = PermissionRules::load_from(path);
    let mut lines = vec![format!("{title} — {}", path.display())];
    if rules.is_empty() {
        lines.push(format!("  {}", i18n::t_simple(lang, "perm-none")));
    }
    for kind in [RuleKind::Deny, RuleKind::Ask, RuleKind::Allow] {
        let list = rules.list(kind);
        if !list.is_empty() {
            lines.push(format!(
                "  {}: {}",
                kind_label(lang, kind),
                list.join(" · ")
            ));
        }
    }
    lines.join("\n")
}

fn list_text(lang: &LanguageIdentifier, user: &Path, project: &Path) -> String {
    [
        level_text(lang, &i18n::t_simple(lang, "perm-user"), user),
        level_text(lang, &i18n::t_simple(lang, "perm-project"), project),
        i18n::t_simple(lang, "perm-hint").into_owned(),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn es() -> LanguageIdentifier {
        "es".parse().unwrap()
    }

    #[test]
    fn adds_moves_lists_and_removes_rules_per_level() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user.json");
        let project = dir.path().join("proj.json");
        permissions_command_on(&es(), &user, &project, "allow shell(cargo *)").unwrap();
        permissions_command_on(
            &es(),
            &user,
            &project,
            "proyecto deny write_file(secrets/**)",
        )
        .unwrap();
        assert_eq!(
            PermissionRules::load_from(&user).allow,
            vec!["bash(cargo *)"]
        );
        assert_eq!(
            PermissionRules::load_from(&project).deny,
            vec!["write_file(secrets/**)"]
        );
        let listing = permissions_command_on(&es(), &user, &project, "").unwrap();
        assert!(listing.contains("bash(cargo *)") && listing.contains("write_file(secrets/**)"));
        permissions_command_on(&es(), &user, &project, "quitar bash(cargo *)").unwrap();
        assert!(PermissionRules::load_from(&user).is_empty());
    }

    #[test]
    fn mistakes_are_explained_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user.json");
        let project = dir.path().join("proj.json");
        for bad in ["deny", "maybe bash", "deny no_such_tool", "quitar bash"] {
            let err = permissions_command_on(&es(), &user, &project, bad).unwrap_err();
            assert!(!err.starts_with("{missing"), "{bad}: {err}");
        }
        assert!(!user.exists());
    }
}

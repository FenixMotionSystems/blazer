use fluent_bundle::{FluentBundle, FluentResource};
use std::borrow::Cow;
use unic_langid::LanguageIdentifier;

// The `[ui]` table of the client config, read by the one reader the watch
// shares (`settings_watch`), so the language an edit gives at start-up and the
// one it gives in a running interface cannot drift.
fn lang_from_config_file() -> Option<LanguageIdentifier> {
    let path = super::config_paths::find_client_config_path()?;
    let code = super::settings_watch::read_ui_settings(&path).ok()?.lang?;
    match code.as_str() {
        "en" => Some(lang_en()),
        "es" => Some(lang_es()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Language identifier helpers (no macro needed, parse at runtime)
// ---------------------------------------------------------------------------
/// The two-letter code for a language, for the few places that word something
/// themselves instead of going through Fluent (the `@` menu says where a hit
/// comes from, in both languages).
pub fn code(lang: &LanguageIdentifier) -> &'static str {
    if lang.language.as_str() == "en" {
        "en"
    } else {
        "es"
    }
}

pub fn lang_es() -> LanguageIdentifier {
    "es".parse().expect("valid lang id")
}
pub fn lang_en() -> LanguageIdentifier {
    "en".parse().expect("valid lang id")
}

/// The translations travel inside the binary: they used to be read at run time
/// from the source tree's absolute path, so a `blazer` built on one machine
/// died on start-up on any other ("Failed to read locale file").
const EN_FTL: &str = include_str!("../../locales/en/blazer-client.ftl");
const ES_FTL: &str = include_str!("../../locales/es/blazer-client.ftl");

/// The FTL text for the given locale directory name.
fn load_ftl(dir: &str) -> String {
    match dir {
        "en" => EN_FTL,
        _ => ES_FTL,
    }
    .to_string()
}

/// Build a FluentBundle from an FTL string.
fn build_bundle(lang_id: LanguageIdentifier, ftl: String) -> FluentBundle<FluentResource> {
    let res = FluentResource::try_new(ftl).expect("Failed to parse FTL resource");
    let mut bundle = FluentBundle::new(vec![lang_id]);
    // Fluent wraps every substituted value in invisible Unicode isolation marks
    // so right-to-left text cannot scramble its neighbours. We ship no RTL
    // language, and the marks travel with copy-paste: a path or a figure copied
    // out of a message arrived with invisible characters inside it.
    bundle.set_use_isolating(false);
    bundle
        .add_resource(res)
        .expect("Failed to add FTL resource to bundle");
    bundle
}

/// Resolve the language with this priority chain:
///   1. CLI flag `--lang <code>` (parsed at startup)
///   2. `BLAZER_LANG`, which the installers read too
///   3. Config file `~/.blazer/client.toml → [ui] lang`
///   4. OS system locale (`sys-locale` crate — works on Linux, macOS, Windows)
///   5. English
///
/// Override at runtime with `/lang en|es`.
pub fn resolve_lang() -> LanguageIdentifier {
    lang_from_cli_args()
        .or_else(|| known_lang(&std::env::var("BLAZER_LANG").unwrap_or_default()))
        .or_else(lang_from_config_file)
        .unwrap_or_else(|| lang_for_locale(sys_locale::get_locale().as_deref()))
}

/// The language of this process, as [`speak`] left it.
pub fn current_lang() -> LanguageIdentifier {
    if blazer_common::lang::spanish() {
        lang_es()
    } else {
        lang_en()
    }
}

/// Tell everything below the interface (the command line, the agent loop, the
/// agents' host) which language to speak: the same one the interface does.
pub fn speak(lang: &LanguageIdentifier) {
    blazer_common::lang::set_spanish(code(lang) == "es");
}

/// `es`, `es_ES.UTF-8`, `en-GB`: one of our two languages, or nothing.
fn known_lang(text: &str) -> Option<LanguageIdentifier> {
    match text.trim().to_lowercase().split(['_', '.', '-']).next() {
        Some("es") => Some(lang_es()),
        Some("en") => Some(lang_en()),
        _ => None,
    }
}

/// Somebody whose system speaks neither of our languages is far more likely to
/// read English than Spanish. It was the other way round until the first beta.
fn lang_for_locale(locale: Option<&str>) -> LanguageIdentifier {
    locale.and_then(known_lang).unwrap_or_else(lang_en)
}

/// Parse a 2-letter language code from a CLI argument (e.g. `--lang en`).
/// Returns None if the argument is not present or invalid.
pub fn lang_from_cli_args() -> Option<LanguageIdentifier> {
    let args: Vec<String> = std::env::args().collect();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--lang" {
            if let Some(code) = args.get(i + 1) {
                match code.as_str() {
                    "en" => return Some(lang_en()),
                    "es" => return Some(lang_es()),
                    other => {
                        eprintln!("Warning: unknown language '{}', using system locale", other);
                        return None;
                    }
                }
            }
        }
        i += 1;
    }
    None
}

thread_local! {
    /// One parsed bundle per language and thread. Parsing a ~1,500-line
    /// translation file costs far more than looking a string up in it, and a
    /// frame asks for dozens.
    static BUNDLES: std::cell::RefCell<
        std::collections::HashMap<&'static str, FluentBundle<FluentResource>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// The words for a core error that carries facts of its own, when there are
/// any: a session another window holds is said in the language the person
/// reads, with the process and the hour it started. Every other error keeps
/// the sentence the core wrote (`None`).
pub fn session_error_text(lang: &LanguageIdentifier, error: &anyhow::Error) -> Option<String> {
    let held = error.downcast_ref::<blazer_core::SessionHeldElsewhere>()?;
    let detail = match (&held.pid, &held.since) {
        (Some(pid), Some(since)) => Some(format!("pid {pid} · {since}")),
        (Some(pid), None) => Some(format!("pid {pid}")),
        _ => None,
    };
    Some(match detail {
        Some(detail) => t(
            lang,
            "session-open-elsewhere",
            &[("session", &held.session_id), ("detail", &detail)],
        )
        .into_owned(),
        None => t(
            lang,
            "session-open-elsewhere-plain",
            &[("session", &held.session_id)],
        )
        .into_owned(),
    })
}

/// Translate a key with optional args.
pub fn t<'a>(
    lang: &LanguageIdentifier,
    key: &str,
    args: &[(&str, &dyn std::fmt::Display)],
) -> Cow<'a, str> {
    let (dir, lang_id) = if *lang == lang_en() {
        ("en", lang_en())
    } else {
        ("es", lang_es())
    };

    BUNDLES.with(|cell| {
        let mut bundles = cell.borrow_mut();
        let bundle = bundles
            .entry(dir)
            .or_insert_with(|| build_bundle(lang_id, load_ftl(dir)));

        let message = match bundle.get_message(key) {
            Some(m) => m,
            None => return Cow::Owned(format!("{{missing: {}}}", key)),
        };

        let pattern = match message.value() {
            Some(p) => p,
            None => return Cow::Owned(format!("{{missing-value: {}}}", key)),
        };

        let mut fluent_args = fluent_bundle::FluentArgs::new();
        for (name, value) in args {
            fluent_args.set(*name, value.to_string());
        }

        let mut errors = vec![];
        let result = bundle.format_pattern(pattern, Some(&fluent_args), &mut errors);
        // Fluent FTL treats `\n` as literal text, not a newline escape.
        // Normalize to real newlines so multi-line locale strings render correctly.
        Cow::Owned(result.into_owned().replace("\\n", "\n"))
    })
}

/// Translate without args.
pub fn t_simple<'a>(lang: &LanguageIdentifier, key: &str) -> Cow<'a, str> {
    t(lang, key, &[])
}

#[macro_export]
macro_rules! tr {
    ($app:expr, $key:literal) => {
        $crate::tui::i18n::t_simple(&$app.lang, $key)
    };
    ($app:expr, $key:literal, $($name:ident = $val:expr),+ $(,)?) => {{
        let _app = &$app;
        $crate::tui::i18n::t(&_app.lang, $key, &[$( (stringify!($name), &$val) ),+])
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_in_neither_language_gets_english() {
        for (locale, expected) in [
            (Some("es_ES.UTF-8"), "es"),
            (Some("es-MX"), "es"),
            (Some("en-GB"), "en"),
            (Some("fr-FR"), "en"),
            (Some("de_DE.UTF-8"), "en"),
            (Some("C"), "en"),
            (None, "en"),
        ] {
            assert_eq!(code(&lang_for_locale(locale)), expected, "{locale:?}");
        }
        assert_eq!(known_lang("ES").as_ref().map(code), Some("es"));
        assert_eq!(known_lang("fr"), None, "the next one in the chain decides");
    }

    // `/agents` had every form label hard-coded in English, in both locales.
    // A missing key now means the form shows `{missing: ...}` in the language
    // the person is reading.
    #[test]
    fn agent_form_keys_resolve_in_both_languages() {
        let simple = [
            "agent-form-title-new",
            "agent-form-title-edit",
            "agent-form-name",
            "agent-form-name-readonly",
            "agent-form-base",
            "agent-form-provider",
            "agent-form-model",
            "agent-form-model-free",
            "agent-form-description",
            "agent-form-system-prompt",
            "agent-form-reasoning-effort",
            "agent-form-max-iterations",
            "agent-form-footer-nav",
            "agent-form-footer-pick",
            "agent-form-footer-save",
            "agent-form-inherit",
            "agent-form-none",
            "agent-form-list-title",
            "agent-form-list-empty",
            "agent-form-list-footer",
            "agent-form-list-footer-filter",
            "agent-delete-confirm-title",
            "agent-delete-confirm-body",
            "agent-delete-confirm-keys",
            "agent-error-name-required",
            "agent-error-name-format",
            "agent-error-name-collision",
            "agent-error-name-exists",
            "agent-error-base-required",
            "agent-error-provider-not-found",
            "agent-error-provider-not-in-runtime",
            "agent-status-closing",
            "agent-status-closed",
            "agent-status-force-closed",
            "agent-max-iterations-invalid",
        ];
        for lang in [lang_es(), lang_en()] {
            for key in simple {
                let msg = t_simple(&lang, key);
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
            }
            for key in ["agent-form-list-count", "agent-delete-confirm-question"] {
                let msg = t(&lang, key, &[("count", &3u8), ("name", &"barato")]);
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
            }
        }
        assert_eq!(
            t_simple(&lang_es(), "agent-form-title-new"),
            "Nuevo perfil de agente"
        );
        assert_eq!(
            t_simple(&lang_en(), "agent-form-title-new"),
            "New agent profile"
        );
    }

    /// Lote 135c: the sentences that ask about a configuration change and the
    /// one that says it landed. They live in two files, and a key that only
    /// exists in one shows `{missing: …}` to whoever reads the other language
    /// — in a question about their own settings.
    #[test]
    fn the_config_change_strings_speak_both_languages() {
        let keys = [
            "config-preview-title",
            "config-applied",
            "config-applied-removed",
            "config-applied-now",
            "config-applied-next-turn",
            "config-applied-next-session",
            "config-applied-restart",
            "config-unknown-key",
            "config-refused-secret",
            "config-bad-value",
            "config-write-failed",
        ];
        let args: [(&str, &dyn std::fmt::Display); 5] = [
            ("key", &"ui.theme"),
            ("value", &"latte"),
            ("file", &"/home/ana/.blazer/client.toml"),
            ("allowed", &"`es`, `en`"),
            ("error", &"permiso denegado"),
        ];
        for lang in [lang_es(), lang_en()] {
            for key in keys {
                let msg = t(&lang, key, &args);
                assert!(
                    !msg.contains("missing"),
                    "{key} is missing for {lang:?}: {msg}"
                );
                assert!(msg.trim().len() > 10, "{key} says nothing: {msg}");
            }
        }
        // The one that names what changed carries the three facts, in both
        // languages: the key, the value and the file.
        for lang in [lang_es(), lang_en()] {
            let msg = t(&lang, "config-applied", &args);
            for needle in ["ui.theme", "latte", "client.toml"] {
                assert!(msg.contains(needle), "{lang:?} lost `{needle}`: {msg}");
            }
        }
    }

    /// The help of `/models` names the eight rows of the modal, in the order
    /// they are drawn there (decision of 11-12, 17.2).
    ///
    /// It used to promise a subagent row that the modal has never had, and to
    /// call the default row «the main agent». Read from the locale files, so the
    /// sentence and the rows cannot drift apart again.
    #[test]
    fn the_models_help_names_the_eight_rows_in_their_order() {
        use crate::tui::modals::task_slot_key;
        use crate::tui::task_models::TaskSlot;

        for lang in [lang_es(), lang_en()] {
            let help = t_simple(&lang, "help-cmd-models-detail").to_string();
            let summary = t_simple(&lang, "help-cmd-models-summary").to_string();
            assert!(!help.starts_with("{missing"), "{lang:?}: {help}");
            let mut at = 0;
            for slot in TaskSlot::ALL {
                let name = t_simple(&lang, task_slot_key(slot)).to_string();
                let found = help[at..].find(&name).unwrap_or_else(|| {
                    panic!("{lang:?}: the help does not name the {name} row: {help}")
                });
                at += found + name.len();
            }
            for text in [&help, &summary] {
                assert!(
                    !text.contains("subagent")
                        && !text.contains("subagente")
                        && !text.contains("agente principal")
                        && !text.contains("main agent"),
                    "{lang:?}: the modal has neither a subagent nor a main-agent row: {text}"
                );
            }
        }
    }

    // The double-Esc hint sits in the status bar for half a second, in
    // whatever language the interface is in. The exit warning right above it
    // already speaks both; this line is the one that explains the key that
    // no longer eats the message.
    #[test]
    fn the_double_escape_hint_speaks_both_languages() {
        for lang in [lang_es(), lang_en()] {
            let msg = t_simple(&lang, "esc-again-to-clear");
            assert!(
                !msg.starts_with("{missing"),
                "esc-again-to-clear missing for {lang:?}: {msg}"
            );
        }
        assert_ne!(
            t_simple(&lang_es(), "esc-again-to-clear"),
            t_simple(&lang_en(), "esc-again-to-clear")
        );
    }

    // The four orders whose argument is a closed list borrow `/effort`'s
    // selector, and every word in it is new: the frame, the value in force and
    // each option's meaning. Missing one of these in either language shows the
    // person `{missing: …}` in the middle of a modal.
    #[test]
    fn closed_list_picker_keys_resolve_in_both_languages() {
        let simple = [
            "picker-hint-type",
            "picker-hint-filter",
            "picker-hint-move",
            "picker-hint-choose",
            "picker-hint-close",
            "choice-current",
            "choice-none-match-filter",
            "toolmode-picker-title",
            "toolmode-picker-subtitle",
            "toolmode-native-hint",
            "toolmode-text-hint",
            "toolmode-auto-hint",
            "apiformat-picker-title",
            "apiformat-openai-hint",
            "apiformat-anthropic-hint",
            "apiformat-responses-hint",
            "extras-picker-title",
            "extras-picker-subtitle",
            "extras-toggle-subtitle",
            "extras-on-hint",
            "extras-off-hint",
            "perm-picker-title",
            "perm-picker-subtitle",
            "perm-kind-subtitle",
            "perm-deny-hint",
            "perm-ask-hint",
            "perm-allow-hint",
            "agent-form-list-filter",
            "agent-form-list-no-match",
            // The server's pieces (design 07-12, §5 step 2). A key that made it
            // into one language only is a `{missing: …}` in the middle of
            // `/status`.
            "status-row-pieces",
            "pieces-state-on",
            "pieces-state-off",
            "pieces-state-broken",
            "pieces-state-no-key",
            "pieces-capability-coder",
            "pieces-capability-exec",
            "pieces-capability-run",
            "pieces-capability-youtube",
            "pieces-capability-storage",
            "pieces-capability-contacts",
            "pieces-capability-github",
            "pieces-capability-figma",
        ];
        for lang in [lang_es(), lang_en()] {
            for key in simple {
                let msg = t_simple(&lang, key);
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
            }
            let msg = t(&lang, "perm-kind-title", &[("rule", &"bash(cargo *)")]);
            assert!(
                !msg.starts_with("{missing"),
                "perm-kind-title missing for {lang:?}: {msg}"
            );
            // The templates of the pieces block, which take placeholders and
            // so cannot be checked as plain keys above.
            let name = "Ejecutor en jaula".to_string();
            let state = "encendida".to_string();
            let what = "el coder".to_string();
            let env = "BLAZER_X_RESTART_URL".to_string();
            let row = t(&lang, "pieces-row", &[("name", &name), ("state", &state)]);
            assert!(
                !row.starts_with("{missing") && row.contains(&name) && row.contains(&state),
                "pieces-row for {lang:?}: {row}"
            );
            let turns = t(&lang, "pieces-turns-on", &[("what", &what)]);
            assert!(
                !turns.starts_with("{missing") && turns.contains(&what),
                "pieces-turns-on for {lang:?}: {turns}"
            );
            let restart = t(&lang, "pieces-restart-unavailable", &[("env", &env)]);
            assert!(
                !restart.starts_with("{missing") && restart.contains(&env),
                "pieces-restart-unavailable for {lang:?}: {restart}"
            );
        }
        assert_eq!(t_simple(&lang_es(), "choice-current"), "en uso");
        assert_eq!(t_simple(&lang_en(), "choice-current"), "in use");
    }

    // Regression: app_server_backend.rs calls `t(&lang, "server-http-status",
    // &[("status", ...)])` at 5 call sites, but the key never made it into
    // either .ftl file — every HTTP-error path showed the literal fallback
    // text `{missing: server-http-status}` instead of a real message.
    #[test]
    fn server_http_status_key_resolves_in_both_languages() {
        for lang in [lang_es(), lang_en()] {
            let msg = t(&lang, "server-http-status", &[("status", &404u16)]);
            assert!(
                !msg.starts_with("{missing"),
                "server-http-status fell through to the missing-key fallback for {lang:?}: {msg}"
            );
            assert!(
                msg.contains("404"),
                "expected the status code in the message: {msg}"
            );
        }
    }

    // `/server link` names a project by its name AND its slug, and says where
    // the folder's link file went. A key missing from one language is a raw
    // `{missing: …}` in the message the person reads right after linking.
    #[test]
    fn link_command_keys_resolve_in_both_languages() {
        for lang in [lang_es(), lang_en()] {
            let bound = t(
                &lang,
                "link-bound-to",
                &[("slug", &"simracing"), ("path", &"/home/x/.blazer/workspaces/x/link.toml")],
            );
            assert!(
                !bound.starts_with("{missing") && bound.contains("simracing"),
                "link-bound-to for {lang:?}: {bound}"
            );
            let line = t(
                &lang,
                "link-slug-line",
                &[("name", &"Simracing"), ("slug", &"simracing"), ("mark", &"")],
            );
            assert!(
                !line.starts_with("{missing") && line.contains("Simracing") && line.contains("simracing"),
                "link-slug-line for {lang:?}: {line}"
            );
            let unknown = t(
                &lang,
                "link-unknown-project",
                &[("slug", &"nada"), ("projects", &"blog, simracing")],
            );
            assert!(
                !unknown.starts_with("{missing") && unknown.contains("blog, simracing"),
                "link-unknown-project for {lang:?}: {unknown}"
            );
            for key in [
                "link-unbound",
                "link-no-projects",
                "link-projects-available",
                "link-slug-current-mark",
                "link-usage",
                "link-cleared",
                "link-cleared-no-config",
                "link-clear-failed",
                "link-slug-invalid",
                "link-bound-saved",
                "link-saved-unchecked",
                "link-bind-failed",
                "link-list-failed",
                "link-announce-failed",
            ] {
                // A superset of what any one message uses: Fluent ignores
                // the arguments it is not asked for.
                let msg = t(
                    &lang,
                    key,
                    &[
                        ("path", &"/tmp/link.toml"),
                        ("error", &"boom"),
                        ("slug", &"blog"),
                        ("name", &"Blog"),
                        ("projects", &"blog"),
                        ("mark", &""),
                    ],
                );
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
            }
        }
    }

    // `/status` opens the session-detail modal: a missing description would
    // leave the command menu showing a raw key instead of what it does.
    #[test]
    fn status_command_keys_resolve_in_both_languages() {
        for lang in [lang_es(), lang_en()] {
            let msg = t_simple(&lang, "cmddesc-status");
            assert!(
                !msg.starts_with("{missing"),
                "cmddesc-status missing for {lang:?}: {msg}"
            );
        }
    }

    // `/skills` is the switch that blinds the agent to its own skills; a
    // missing key would leave the user staring at `{missing: ...}` at exactly
    // the moment they need to be told what just happened.
    #[test]
    fn skills_command_keys_resolve_in_both_languages() {
        let simple = [
            "cmddesc-skills",
            "cmd-skills-status-on",
            "cmd-skills-status-off",
            "cmd-skills-usage",
        ];
        for lang in [lang_es(), lang_en()] {
            for key in simple {
                let msg = t_simple(&lang, key);
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
            }
            for key in ["cmd-skills-on", "cmd-skills-off"] {
                let msg = t(&lang, key, &[("path", &"/tmp/blazer-client.toml")]);
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
                assert!(
                    msg.contains("blazer-client.toml"),
                    "{key} must interpolate $path for {lang:?}: {msg}"
                );
            }
            let msg = t(&lang, "cmd-skills-save-failed", &[("error", &"XYZ123")]);
            assert!(
                !msg.starts_with("{missing"),
                "cmd-skills-save-failed missing for {lang:?}"
            );
            assert!(
                msg.contains("XYZ123"),
                "cmd-skills-save-failed must interpolate $error"
            );
        }
    }

    /// `/skill` and `/skills` are the proposals; the switch is `/sk`. The help
    /// used to teach `/skills on|off`, which the dispatcher never sent here.
    #[test]
    fn the_skills_switch_help_names_sk_not_skills() {
        for lang in [lang_es(), lang_en()] {
            let usage = t_simple(&lang, "cmd-skills-usage");
            assert!(
                usage.contains("/sk on") && usage.contains("/sk off"),
                "the switch usage must name /sk, not /skills: {usage}"
            );
            assert!(
                !usage.contains("/skills on"),
                "the switch usage still claims /skills: {usage}"
            );
            let desc = t_simple(&lang, "cmddesc-skills");
            assert!(
                desc.contains("/sk"),
                "the command menu must show the switch as /sk: {desc}"
            );
        }
    }

    // Keys added when the last hardcoded system-message strings were migrated
    // to Fluent (2026-07-08): each must resolve in both languages, and the
    // parameterized ones must interpolate their argument.
    #[test]
    fn migrated_system_message_keys_resolve_in_both_languages() {
        let simple = [
            "user-question-need-answer",
            "context-command-usage",
            "effort-none-match-filter",
            "server-routes-header",
            "route-not-configured",
            "server-routes-unavailable",
        ];
        let with_arg: [(&str, &str); 2] =
            [("mode-changed-to", "mode"), ("goal-activated", "objective")];
        for lang in [lang_es(), lang_en()] {
            for key in simple {
                let msg = t_simple(&lang, key);
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
            }
            for (key, arg) in with_arg {
                let msg = t(&lang, key, &[(arg, &"XYZ123")]);
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
                assert!(
                    msg.contains("XYZ123"),
                    "{key} must interpolate ${arg} for {lang:?}: {msg}"
                );
            }
        }
    }

    /// `/compact` has compacted in place since July; the description kept
    /// promising a jump to a new session, so people looking for a fresh
    /// conversation used it and got their history summarized instead.
    #[test]
    fn the_compact_description_does_not_promise_a_new_session() {
        for lang in [lang_es(), lang_en()] {
            let desc = t_simple(&lang, "cmddesc-compact");
            assert!(
                !desc.contains("nueva sesión") && !desc.contains("new session"),
                "cmddesc-compact still promises a new session: {desc}"
            );
            let summary = t_simple(&lang, "help-cmd-compact-summary");
            assert!(
                !summary.contains("nueva sesión") && !summary.contains("new session"),
                "help-cmd-compact-summary still promises a new session: {summary}"
            );
            let detail = t_simple(&lang, "help-cmd-compact-detail");
            assert!(
                !detail.contains("nueva sesión") && !detail.contains("new session"),
                "help-cmd-compact-detail still promises a new session: {detail}"
            );
        }
    }

    /// A substituted value must reach the screen (and the clipboard) as typed,
    /// with no invisible isolation marks around it.
    #[test]
    fn substituted_values_carry_no_invisible_marks() {
        let text = t(
            &lang_es(),
            "probe-title",
            &[("provider", &"prima"), ("model", &"mimo")],
        );
        assert_eq!(text, "Sondeo de prima · mimo");
        assert!(!text.contains(['\u{2068}', '\u{2069}']), "{text:?}");
    }

    // Ctrl+Shift+T now recalls the queue instead of emptying it; the notice
    // must say what happened in both languages, with the count filled in.
    // Esc no longer returns the queue (lote 177) and says so in its own line.
    /// Lote 221: `/sync pull` asks in place, so the question and its three
    /// answers reach the person in the language of the screen — a missing key
    /// there is `{missing: …}` printed where the choice should be.
    #[test]
    fn the_pull_question_and_its_answers_speak_both_languages() {
        for lang in [lang_es(), lang_en()] {
            let question = t(&lang, "sync-overwrite-question", &[("count", &3u32)]);
            assert!(
                !question.starts_with("{missing") && question.contains('3'),
                "sync-overwrite-question for {lang:?}: {question}"
            );
            for key in [
                "sync-overwrite-replace",
                "sync-overwrite-rename",
                "sync-overwrite-cancel",
                "sync-overwrite-footer",
                "sync-pull-cancelled",
                "sync-pull-empty",
                "sync-pull-success",
            ] {
                // A superset of what any one message uses: Fluent ignores the
                // arguments it is not asked for.
                let msg = t(
                    &lang,
                    key,
                    &[("count", &1u32), ("slug", &"simracing"), ("ids", &"sess-a")],
                );
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
            }
        }
    }

    #[test]
    fn queue_recovery_notices_resolve_in_both_languages() {
        for lang in [lang_es(), lang_en()] {
            for key in [
                "queue-recovered-all",
                "queue-nothing-recoverable",
                "queue-goes-out",
            ] {
                let msg = if key == "queue-recovered-all" {
                    t(&lang, key, &[("count", &2u32)])
                } else {
                    t_simple(&lang, key)
                };
                assert!(
                    !msg.starts_with("{missing"),
                    "{key} missing for {lang:?}: {msg}"
                );
            }
            let msg = t(&lang, "queue-recovered-all", &[("count", &2u32)]);
            assert!(
                msg.contains('2'),
                "queue-recovered-all must interpolate $count for {lang:?}: {msg}"
            );
        }
    }

    /// The `/effort` selector and the notices around it, each in one language
    /// (lote 70, 03-12). In Spanish it read «Default · usa el valor del
    /// provider/modelo» and «none · desactiva reasoning cuando el provider lo
    /// permite». The rung values (`none`, `low`, `high`…) are what goes on the
    /// wire and stay as they are; an order (`/effort`) is a name, not a word.
    #[test]
    fn the_effort_selector_speaks_one_language_at_a_time() {
        const KEYS: &[&str] = &[
            "effort-picker-title",
            "effort-option-default",
            "effort-detail-default",
            "effort-detail-default-model",
            "effort-detail-none",
            "effort-detail-minimal",
            "effort-detail-low",
            "effort-detail-medium",
            "effort-detail-high",
            "effort-detail-xhigh",
            "effort-detail-max",
            "effort-unknown-value",
            "effort-status-server",
            "effort-picker-pair",
            "effort-picker-no-provider",
            "effort-status-direct",
            "effort-status-read-failed",
            "effort-set-server",
            "effort-set-direct",
            "effort-save-failed",
            "effort-none-match-filter",
            "effort-dropped-for-model",
            "model-active-server",
            "model-no-active-provider",
        ];
        // Words of the other language that had leaked in, whole words only.
        let foreign_in_es = ["provider", "reasoning", "default", "effort", "efforts", "server"];
        let foreign_in_en = [
            "proveedor",
            "modelo",
            "razonamiento",
            "esfuerzo",
            "servidor",
            "predeterminado",
        ];
        let args: &[(&str, &dyn std::fmt::Display)] = &[
            ("effort", &"E"),
            ("provider", &"P"),
            ("model", &"M"),
            ("path", &"F"),
            ("error", &"X"),
            ("value", &"V"),
            ("valid", &"W"),
        ];
        let mut leaks = Vec::new();
        for (lang, foreign) in [
            (lang_es(), &foreign_in_es[..]),
            (lang_en(), &foreign_in_en[..]),
        ] {
            for key in KEYS {
                let text = t(&lang, key, args).to_string();
                assert!(!text.starts_with("{missing"), "{key} missing for {lang:?}");
                let leaked: Vec<String> = text
                    .split_whitespace()
                    .filter(|word| !word.starts_with('/'))
                    .flat_map(|word| {
                        word.split(|c: char| !c.is_alphanumeric())
                            .map(str::to_lowercase)
                            .collect::<Vec<_>>()
                    })
                    .filter(|word| foreign.contains(&word.as_str()))
                    .collect();
                if !leaked.is_empty() {
                    leaks.push(format!("{lang}/{key}: {leaked:?} in «{text}»"));
                }
            }
        }
        assert!(leaks.is_empty(), "mixed languages:\n{}", leaks.join("\n"));
    }
}

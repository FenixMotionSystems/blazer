//! Linking a ChatGPT account, from the TUI in server mode.
//!
//! The same three endpoints the web panel uses, driven by the API token the TUI
//! already sends. **No OAuth happens here**: the server runs the device flow and
//! keeps the credential, so nothing but a display code crosses this wire — the
//! account belongs to the machine that will spend it.
//!
//! Which also means closing this modal does not abort a login. The server keeps
//! polling; reopening shows the same code.
//!
//! Direct mode is a different flow (browser + loopback callback) and is not this
//! module's job.

use super::*;

/// What the server says about the link, mirroring its `LinkState`.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatGptLink {
    None,
    Pending {
        user_code: String,
        verification_uri: String,
    },
    Linked,
    /// The server is on the official path and has no credential: a sign-in has
    /// to happen where the browser is (this machine) and travel with
    /// `blazer chatgpt push-login`. It exists so the modal says what to do
    /// instead of showing a device code that would do nothing.
    NeedsPush,
    Expired,
    Error {
        message: String,
    },
}

#[derive(Clone, Debug)]
pub struct ChatGptModal {
    pub link: ChatGptLink,
    /// Set while a request is in flight, so a second Enter cannot start a
    /// second device flow against the same account.
    pub busy: bool,
    /// Pending code for which desktop helpers already ran. Refreshing must not
    /// reopen the browser on every poll.
    pub assisted_user_code: Option<String>,
    pub code_copied: bool,
    pub browser_opened: bool,
}

impl ChatGptModal {
    pub fn new() -> Self {
        Self {
            link: ChatGptLink::None,
            busy: false,
            assisted_user_code: None,
            code_copied: false,
            browser_opened: false,
        }
    }
}

/// Which toast to show, and the key of its message. Keys, never text: these
/// lines used to be Spanish in the source, so an English session was told
/// «Código copiado.» in the middle of the login flow. Split out from the modal
/// so both languages can be asserted without a clipboard or a browser.
fn chatgpt_assist_toast(
    browser_opened: bool,
    code_copied: bool,
) -> (crate::tui::toast::ToastKind, &'static str) {
    use crate::tui::toast::ToastKind;
    match (browser_opened, code_copied) {
        (true, true) => (ToastKind::Success, "chatgpt-assist-done"),
        (true, false) => (ToastKind::Warning, "chatgpt-assist-no-code"),
        (false, true) => (ToastKind::Warning, "chatgpt-assist-no-browser"),
        (false, false) => (ToastKind::Error, "chatgpt-assist-nothing"),
    }
}

/// The `c` key: copying the code again, on request.
fn chatgpt_code_toast(copied: bool) -> (crate::tui::toast::ToastKind, &'static str) {
    use crate::tui::toast::ToastKind;
    if copied {
        (ToastKind::Success, "chatgpt-code-copied")
    } else {
        (ToastKind::Error, "chatgpt-code-copy-failed")
    }
}

/// The `c` key in the `needs_push` state: copying the shell order, not a code.
fn chatgpt_command_toast(copied: bool) -> (crate::tui::toast::ToastKind, &'static str) {
    use crate::tui::toast::ToastKind;
    if copied {
        (ToastKind::Success, "chatgpt-command-copied")
    } else {
        (ToastKind::Error, "chatgpt-command-copy-failed")
    }
}

/// The order the `needs_push` state tells the person to run here, copied with
/// `c` and painted by the modal: one place, so the clipboard and the screen
/// cannot disagree about what to run.
pub(super) fn chatgpt_push_command() -> String {
    format!("blazer chatgpt push-login {}", App::resolved_server_url())
}

/// The `o` key: opening the verification page again, on request.
fn chatgpt_browser_toast(opened: bool) -> (crate::tui::toast::ToastKind, &'static str) {
    use crate::tui::toast::ToastKind;
    if opened {
        (ToastKind::Success, "chatgpt-browser-opened")
    } else {
        (ToastKind::Error, "chatgpt-browser-failed")
    }
}

/// Parse the server's `LinkState` JSON. Unknown shapes become an error rather
/// than `None`: "I could not understand the server" and "nothing is linked" are
/// different answers and must not look the same.
pub fn parse_link_state(
    value: &serde_json::Value,
    lang: &unic_langid::LanguageIdentifier,
) -> ChatGptLink {
    match value.get("state").and_then(|s| s.as_str()) {
        Some("linked") => ChatGptLink::Linked,
        Some("none") => ChatGptLink::None,
        Some("needs_push") => ChatGptLink::NeedsPush,
        Some("expired") => ChatGptLink::Expired,
        Some("pending") => ChatGptLink::Pending {
            user_code: value
                .get("user_code")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            verification_uri: value
                .get("verification_uri")
                .and_then(|v| v.as_str())
                // Fallback only. `chatgpt.com/device` used to live here and
                // 403s — a server too old to send the field would have sent
                // the user to the ordinary ChatGPT chat.
                .unwrap_or(blazer_common::chatgpt_oauth::DEFAULT_VERIFICATION_URI)
                .to_string(),
        },
        Some("error") => ChatGptLink::Error {
            message: value
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| i18n::t_simple(lang, "chatgpt-error-unknown").to_string()),
        },
        _ => ChatGptLink::Error {
            message: i18n::t_simple(lang, "chatgpt-response-unrecognized").to_string(),
        },
    }
}

/// What this tab makes of a key, as a value.
///
/// Routing (which key is the modal's) is written here, apart from doing (a
/// request, a clipboard, a browser), so the legend can be checked against the
/// handler without a server or a desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChatGptKey {
    Close,
    StartLogin,
    Refresh,
    Unlink,
    CopyCode,
    OpenBrowser,
}

/// The keys the legend of this tab announces, and nothing else.
///
/// A letter with Ctrl or Alt on it is never the tab's: `Ctrl+C` is the copy
/// shortcut everywhere, and it must keep copying while the modal is open.
pub(super) fn chatgpt_key_meaning(
    modal: &ChatGptModal,
    key: &crossterm::event::KeyEvent,
) -> Option<ChatGptKey> {
    use crossterm::event::{KeyCode, KeyModifiers};
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let linked = modal.link == ChatGptLink::Linked;
    let pending = matches!(modal.link, ChatGptLink::Pending { .. });
    match key.code {
        KeyCode::Esc if plain => Some(ChatGptKey::Close),
        KeyCode::Enter if plain && !linked => Some(ChatGptKey::StartLogin),
        KeyCode::Char('r' | 'R') if plain => Some(ChatGptKey::Refresh),
        KeyCode::Char('d' | 'D') if plain && linked => Some(ChatGptKey::Unlink),
        // In `needs_push` there is no code; `c` copies the order instead (lote
        // 222, punto 6: «en la TUI, si se puede copiar con una tecla»).
        KeyCode::Char('c' | 'C') if plain && (pending || modal.link == ChatGptLink::NeedsPush) => {
            Some(ChatGptKey::CopyCode)
        }
        KeyCode::Char('o' | 'O') if plain && pending => Some(ChatGptKey::OpenBrowser),
        _ => None,
    }
}

impl App {
    /// Open the link flow. Reached from `/provider` by picking the ChatGPT
    /// entry, where every other provider would ask for an API key — there is no
    /// key to ask for here, so this stands in its place.
    ///
    /// Server mode shows a device code; direct mode runs the browser flow,
    /// because there `localhost` really is this machine.
    pub(super) fn open_chatgpt_modal(&mut self) {
        if self.resolved_connection_mode_snapshot() != "server" {
            // Direct mode gets the browser flow instead of this modal: the
            // account belongs to this machine, and here `localhost` really is
            // this machine, so there is nothing to read off a screen and retype.
            let message = self.link_chatgpt_direct();
            self.push_system_message(message);
            return;
        }
        self.modal = Some(AppModal::ChatGpt(ChatGptModal::new()));
        self.refresh_chatgpt_link();
    }

    /// One request to the server's link API.
    ///
    /// Uses the async client on the current runtime like every other
    /// server call in the TUI (`fetch_server_backend_state` sets the pattern):
    /// a blocking client inside a tokio worker would stall the whole UI thread.
    fn chatgpt_request(method: &str, path: &str) -> std::result::Result<serde_json::Value, String> {
        let base = Self::server_http_base_url(&Self::resolved_server_url());
        let url = format!("{base}{path}");
        let method = method.to_string();
        let token = Self::server_api_token();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(20))
                    .build()
                    .map_err(|e| e.to_string())?;
                let mut request = match method.as_str() {
                    "POST" => client.post(&url),
                    "DELETE" => client.delete(&url),
                    _ => client.get(&url),
                };
                if let Some(token) = token {
                    request = request.bearer_auth(token);
                }
                let response = request.send().await.map_err(|e| e.to_string())?;
                response
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())
            })
        })
    }

    /// Ask the server where the login stands.
    pub(super) fn refresh_chatgpt_link(&mut self) {
        let result = Self::chatgpt_request("GET", "/api/auth/chatgpt/status");
        self.apply_chatgpt_result(result);
    }

    pub(super) fn start_chatgpt_link(&mut self) {
        if let Some(AppModal::ChatGpt(modal)) = self.modal.as_mut() {
            if modal.busy {
                return;
            }
            modal.busy = true;
        }
        let result = Self::chatgpt_request("POST", "/api/auth/chatgpt/start");
        self.apply_chatgpt_result(result);
    }

    pub(super) fn unlink_chatgpt(&mut self) {
        let result = Self::chatgpt_request("DELETE", "/api/auth/chatgpt");
        self.apply_chatgpt_result(result);
    }

    fn apply_chatgpt_result(&mut self, result: std::result::Result<serde_json::Value, String>) {
        let pending_to_assist = if let Some(AppModal::ChatGpt(modal)) = self.modal.as_mut() {
            modal.busy = false;
            modal.link = match result {
                Ok(value) => parse_link_state(&value, &self.lang),
                Err(message) => ChatGptLink::Error { message },
            };
            match &modal.link {
                ChatGptLink::Pending {
                    user_code,
                    verification_uri,
                } if modal.assisted_user_code.as_deref() != Some(user_code.as_str()) => {
                    modal.assisted_user_code = Some(user_code.clone());
                    Some((user_code.clone(), verification_uri.clone()))
                }
                _ => None,
            }
        } else {
            None
        };

        if let Some((user_code, verification_uri)) = pending_to_assist {
            let code_copied = try_copy_to_clipboard(&user_code);
            let browser_opened = open_external(&verification_uri);
            if let Some(AppModal::ChatGpt(modal)) = self.modal.as_mut() {
                modal.code_copied = code_copied;
                modal.browser_opened = browser_opened;
            }
            let (kind, key) = chatgpt_assist_toast(browser_opened, code_copied);
            self.toasts.push(
                kind,
                tr!(self, "chatgpt-title").to_string(),
                crate::tui::i18n::t_simple(&self.lang, key).to_string(),
            );
        }
    }

    /// Whether this tab claims the key before the composer does.
    ///
    /// Its keys are the ones the line under the card announces («d desvincular ·
    /// r refrescar · esc cerrar»): Enter, Esc and the four letters. Before this, they reached the modal only through
    /// Enter's chain, so as characters they fell into the chat behind it and
    /// the letter was typed while nothing happened here (audit of 03-12).
    pub(super) fn chatgpt_takes_the_key(&mut self, key: crossterm::event::KeyEvent) -> bool {
        matches!(self.modal.as_ref(), Some(AppModal::ChatGpt(_)))
            && self.handle_chatgpt_key(key)
    }

    /// Returns true when the key was consumed by this modal.
    pub(super) fn handle_chatgpt_key(&mut self, key: crossterm::event::KeyEvent) -> bool {
        let Some(AppModal::ChatGpt(modal)) = self.modal.as_ref() else {
            return false;
        };
        let Some(meaning) = chatgpt_key_meaning(modal, &key) else {
            return false;
        };
        let pending = match &modal.link {
            ChatGptLink::Pending {
                user_code,
                verification_uri,
            } => Some((user_code.clone(), verification_uri.clone())),
            _ => None,
        };
        match meaning {
            ChatGptKey::Close => {
                self.modal = None;
            }
            // Enter starts a login, or does nothing once linked — unlinking is
            // deliberately a different key, so leaning on Enter cannot drop a
            // working credential.
            ChatGptKey::StartLogin => self.start_chatgpt_link(),
            ChatGptKey::Refresh => self.refresh_chatgpt_link(),
            ChatGptKey::Unlink => self.unlink_chatgpt(),
            ChatGptKey::CopyCode => {
                // `needs_push` has no code: the thing to copy is the order.
                let (copied, kind, key) = match pending.as_ref() {
                    Some((code, _)) => {
                        let copied = try_copy_to_clipboard(code);
                        let (kind, key) = chatgpt_code_toast(copied);
                        (copied, kind, key)
                    }
                    None if modal.link == ChatGptLink::NeedsPush => {
                        let copied = try_copy_to_clipboard(&chatgpt_push_command());
                        let (kind, key) = chatgpt_command_toast(copied);
                        (copied, kind, key)
                    }
                    None => return false,
                };
                if let Some(AppModal::ChatGpt(modal)) = self.modal.as_mut() {
                    modal.code_copied = copied;
                }
                self.toasts.push(
                    kind,
                    tr!(self, "chatgpt-title").to_string(),
                    crate::tui::i18n::t_simple(&self.lang, key).to_string(),
                );
            }
            ChatGptKey::OpenBrowser => {
                let opened = open_external(&pending.as_ref().unwrap().1);
                if let Some(AppModal::ChatGpt(modal)) = self.modal.as_mut() {
                    modal.browser_opened = opened;
                }
                let (kind, key) = chatgpt_browser_toast(opened);
                self.toasts.push(
                    kind,
                    tr!(self, "chatgpt-title").to_string(),
                    crate::tui::i18n::t_simple(&self.lang, key).to_string(),
                );
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};

    #[test]
    fn a_pending_state_carries_the_code_to_type() {
        let value = serde_json::json!({
            "state": "pending",
            "user_code": "FJKT-Q9W2",
            "verification_uri": "https://auth.openai.com/codex/device",
            "interval_secs": 5
        });
        assert_eq!(
            parse_link_state(&value, &lang_es()),
            ChatGptLink::Pending {
                user_code: "FJKT-Q9W2".into(),
                verification_uri: "https://auth.openai.com/codex/device".into(),
            }
        );
    }

    #[test]
    fn an_unrecognised_response_is_an_error_not_an_empty_state() {
        // "I could not understand the server" and "nothing is linked" are
        // different answers. Showing the second for the first would have the
        // user starting a login that is already running.
        assert!(matches!(
            parse_link_state(&serde_json::json!({ "unexpected": true }), &lang_es()),
            ChatGptLink::Error { .. }
        ));
        assert!(matches!(
            parse_link_state(&serde_json::json!({ "state": "sideways" }), &lang_es()),
            ChatGptLink::Error { .. }
        ));
    }

    #[test]
    fn the_states_that_matter_round_trip() {
        assert_eq!(
            parse_link_state(&serde_json::json!({"state": "linked"}), &lang_es()),
            ChatGptLink::Linked
        );
        assert_eq!(
            parse_link_state(&serde_json::json!({"state": "none"}), &lang_es()),
            ChatGptLink::None
        );
        assert_eq!(
            parse_link_state(&serde_json::json!({"state": "expired"}), &lang_es()),
            ChatGptLink::Expired
        );
    }

    #[test]
    fn a_new_modal_has_not_reopened_or_recopied_an_old_code() {
        let modal = ChatGptModal::new();
        assert!(modal.assisted_user_code.is_none());
        assert!(!modal.code_copied);
        assert!(!modal.browser_opened);
    }

    /// Lote 222, punto 6: the `needs_push` state shows a shell order, and `c`
    /// copies it — the same key that copies the device code when there is one.
    #[test]
    fn c_means_copy_in_the_needs_push_state_too() {
        let modal = ChatGptModal {
            link: ChatGptLink::NeedsPush,
            ..ChatGptModal::new()
        };
        let key = |c: char| {
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char(c),
                crossterm::event::KeyModifiers::NONE,
            )
        };
        assert_eq!(
            chatgpt_key_meaning(&modal, &key('c')),
            Some(ChatGptKey::CopyCode)
        );
        assert_eq!(chatgpt_key_meaning(&modal, &key('o')), None);
    }

    /// Pressing `c` there copies the order and does not fall into the pending
    /// branch, which has no code to unwrap. A test build's clipboard answers
    /// success without touching the person's real one.
    #[test]
    fn pressing_c_on_needs_push_copies_the_order_instead_of_panicking() {
        let mut app = crate::tui::App::default();
        app.lang = lang_es();
        app.modal = Some(AppModal::ChatGpt(ChatGptModal {
            link: ChatGptLink::NeedsPush,
            ..ChatGptModal::new()
        }));
        let key = crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('c'),
            crossterm::event::KeyModifiers::NONE,
        );
        assert!(app.handle_chatgpt_key(key));
        let Some(AppModal::ChatGpt(modal)) = app.modal.as_ref() else {
            panic!("the modal is gone");
        };
        assert!(
            modal.code_copied,
            "the order was copied: the test build's clipboard always answers yes"
        );
    }

    #[test]
    fn the_command_toasts_speak_the_language_of_the_session() {
        use crate::tui::i18n::t_simple;
        for (ok, es, en) in [
            (true, "Orden copiada.", "Command copied."),
            (false, "No se pudo copiar la orden.", "Could not copy the command."),
        ] {
            let (_kind, key) = chatgpt_command_toast(ok);
            assert_eq!(t_simple(&lang_es(), key), es, "key {key}");
            assert_eq!(t_simple(&lang_en(), key), en, "key {key}");
        }
    }

    #[test]
    fn the_chatgpt_toasts_speak_the_language_of_the_session() {
        use crate::tui::i18n::{lang_en, lang_es, t_simple};

        // These strings were hardcoded in Spanish, so an English interface
        // announced the link flow in the wrong language — right when the user is
        // authenticating and needs to read them.
        let assist: [((bool, bool), &str, &str); 4] = [
            (
                (true, true),
                "Navegador abierto y código copiado.",
                "Browser opened and code copied.",
            ),
            (
                (true, false),
                "Navegador abierto, pero no se pudo copiar el código. Pulsa c para reintentar.",
                "Browser opened, but the code could not be copied. Press c to retry.",
            ),
            (
                (false, true),
                "Código copiado, pero no se pudo abrir el navegador. Pulsa o para reintentar.",
                "Code copied, but the browser could not be opened. Press o to retry.",
            ),
            (
                (false, false),
                "No se pudo abrir el navegador ni copiar el código. Usa c y o para reintentar.",
                "Could not open the browser or copy the code. Use c and o to retry.",
            ),
        ];
        for ((browser_opened, code_copied), es, en) in assist {
            let (_kind, key) = chatgpt_assist_toast(browser_opened, code_copied);
            assert_eq!(t_simple(&lang_es(), key), es, "key {key}");
            assert_eq!(t_simple(&lang_en(), key), en, "key {key}");
        }

        // The two retries behind `c` and `o`, and the title every one of them
        // carries.
        for (ok, es, en) in [
            (true, "Código copiado.", "Code copied."),
            (
                false,
                "No se pudo copiar el código.",
                "Could not copy the code.",
            ),
        ] {
            let (_kind, key) = chatgpt_code_toast(ok);
            assert_eq!(t_simple(&lang_es(), key), es, "key {key}");
            assert_eq!(t_simple(&lang_en(), key), en, "key {key}");
        }
        for (ok, es, en) in [
            (true, "Navegador abierto.", "Browser opened."),
            (
                false,
                "No se pudo abrir el navegador.",
                "Could not open the browser.",
            ),
        ] {
            let (_kind, key) = chatgpt_browser_toast(ok);
            assert_eq!(t_simple(&lang_es(), key), es, "key {key}");
            assert_eq!(t_simple(&lang_en(), key), en, "key {key}");
        }
        assert_eq!(t_simple(&lang_es(), "chatgpt-title"), "ChatGPT");
        assert_eq!(t_simple(&lang_en(), "chatgpt-title"), "ChatGPT");
    }

    #[test]
    fn a_failed_assist_keeps_its_warning_and_only_a_total_failure_is_an_error() {
        use crate::tui::toast::ToastKind;
        let kinds: Vec<ToastKind> = [(true, true), (true, false), (false, true), (false, false)]
            .into_iter()
            .map(|(browser, code)| chatgpt_assist_toast(browser, code).0)
            .collect();
        assert_eq!(
            kinds,
            vec![
                ToastKind::Success,
                ToastKind::Warning,
                ToastKind::Warning,
                ToastKind::Error
            ]
        );
        // A retry that worked is a success; one that did not is an error, so the
        // user can tell "already done" from "try again".
        assert_eq!(chatgpt_code_toast(true).0, ToastKind::Success);
        assert_eq!(chatgpt_code_toast(false).0, ToastKind::Error);
        assert_eq!(chatgpt_browser_toast(true).0, ToastKind::Success);
        assert_eq!(chatgpt_browser_toast(false).0, ToastKind::Error);
    }

    /// The body of the modal, on screen, in the language of the session.
    ///
    /// Every line of it was a Spanish literal in the source: an English session
    /// that opened «Link ChatGPT» read «Vincular ChatGPT», «Sin vincular.» and
    /// «Esperando a que lo apruebes…». The toasts below had already been moved
    /// to keys; this is the rest of the same screen.
    fn render_in(lang: unic_langid::LanguageIdentifier, link: ChatGptLink) -> String {
        use crate::tui::modals::{render_chatgpt_modal, AppModal};
        use crate::tui::theme::Theme;
        use ratatui::{backend::TestBackend, Terminal};

        let mut app = App::default();
        app.lang = lang;
        app.modal = Some(AppModal::ChatGpt(ChatGptModal {
            link,
            ..ChatGptModal::new()
        }));
        let theme = Theme::default();
        let backend = TestBackend::new(100, 60);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_chatgpt_modal(f, &mut app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn pending() -> ChatGptLink {
        ChatGptLink::Pending {
            user_code: "FJKT-Q9W2".to_string(),
            verification_uri: "https://auth.openai.com/codex/device".to_string(),
        }
    }

    #[test]
    fn the_modal_body_speaks_the_language_of_the_session() {
        let states = [
            ("unlinked", ChatGptLink::None),
            ("pending", pending()),
            ("linked", ChatGptLink::Linked),
            ("expired", ChatGptLink::Expired),
        ];
        for (name, link) in states {
            let english = render_in(lang_en(), link.clone());
            assert!(
                !english.contains("{missing"),
                "the {name} state has a key with no English entry"
            );
            let spanish = render_in(lang_es(), link);
            assert!(
                !spanish.contains("{missing"),
                "the {name} state has a key with no Spanish entry"
            );
            assert_ne!(
                english, spanish,
                "the {name} state renders the same in both languages"
            );
        }

        let english = render_in(lang_en(), ChatGptLink::None);
        assert!(english.contains("Link ChatGPT"), "{english}");
        assert!(english.contains("Not linked"), "{english}");
        assert!(!english.contains("Sin vincular"), "{english}");

        let english = render_in(lang_en(), pending());
        assert!(english.contains("Waiting for you to approve"), "{english}");
        assert!(english.contains("Press c to copy"), "{english}");
        assert!(english.contains("You can close this"), "{english}");
        assert!(!english.contains("código"), "{english}");
        assert!(!english.contains("cerrar"), "{english}");
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;
    use crate::tui::modals::AppModal;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn app_with_the_tab_open(pending: bool) -> App {
        let mut app = App::default();
        let mut modal = ChatGptModal::new();
        if pending {
            modal.link = ChatGptLink::Pending {
                user_code: "FJKT-Q9W2".into(),
                verification_uri: "https://auth.openai.com/codex/device".into(),
            };
        }
        app.modal = Some(AppModal::ChatGpt(modal));
        app
    }

    /// The legend of this tab announces `r`, `d`, `c` and `o`
    /// (`modals/mod.rs`, `chatgpt-keys`). They reached the modal only through
    /// Enter's chain, so as characters they fell into the chat behind it: the
    /// letter was typed and nothing happened.
    #[test]
    fn the_letters_the_legend_names_reach_the_tab() {
        let mut app = app_with_the_tab_open(true);
        if let Some(s) = app.active_session_mut() {
            s.input = "lo que estaba escribiendo".into();
            s.input_cursor = s.input.len();
        }

        // `c` copies a code and touches no network. `r`, `d` and `o` take the
        // same route — the table below pins that each one is this tab's — and
        // they are not pressed here because they ask the server or open a
        // browser. The route is the same for all four.
        assert!(
            app.chatgpt_takes_the_key(press(KeyCode::Char('c'))),
            "the copy key is announced by the legend and must not fall to the composer"
        );
        assert_eq!(
            app.active_session().unwrap().input,
            "lo que estaba escribiendo",
            "the letter must not be typed behind the modal"
        );
    }

    /// A letter the tab does not answer is left to the composer: routing must
    /// not turn the modal into a keyboard trap.
    #[test]
    fn a_letter_the_tab_does_not_answer_is_left_alone() {
        let mut app = app_with_the_tab_open(true);
        assert!(!app.chatgpt_takes_the_key(press(KeyCode::Char('x'))));
        assert!(!app.chatgpt_takes_the_key(press(KeyCode::Char('1'))));
    }

    /// Ctrl+C is the copy shortcut, never the tab's `c`: it must keep copying
    /// while the modal is open.
    #[test]
    fn control_c_is_not_the_tabs_c() {
        let mut app = app_with_the_tab_open(true);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(
            !app.chatgpt_takes_the_key(ctrl_c),
            "Ctrl+C has to stay the copy shortcut"
        );
    }

    /// The four letters the legend names, and what each one means in the two
    /// states that have letters of their own. A key that is not in this table
    /// is the composer's.
    #[test]
    fn the_legend_and_the_handler_agree_key_by_key() {
        let pending = ChatGptModal {
            link: ChatGptLink::Pending {
                user_code: "FJKT-Q9W2".into(),
                verification_uri: "https://auth.openai.com/codex/device".into(),
            },
            ..ChatGptModal::new()
        };
        let linked = ChatGptModal {
            link: ChatGptLink::Linked,
            ..ChatGptModal::new()
        };
        let meaning = |modal: &ChatGptModal, code| chatgpt_key_meaning(modal, &press(code));

        assert_eq!(meaning(&pending, KeyCode::Char('r')), Some(ChatGptKey::Refresh));
        assert_eq!(meaning(&linked, KeyCode::Char('r')), Some(ChatGptKey::Refresh));
        assert_eq!(meaning(&linked, KeyCode::Char('d')), Some(ChatGptKey::Unlink));
        assert_eq!(meaning(&pending, KeyCode::Char('c')), Some(ChatGptKey::CopyCode));
        assert_eq!(meaning(&pending, KeyCode::Char('o')), Some(ChatGptKey::OpenBrowser));

        // What does not apply is not swallowed: `d` on a code waiting would
        // unlink nothing, and `c`/`o` with no code have nothing to offer.
        assert_eq!(meaning(&pending, KeyCode::Char('d')), None);
        assert_eq!(meaning(&linked, KeyCode::Char('c')), None);
        assert_eq!(meaning(&linked, KeyCode::Char('o')), None);
        assert_eq!(meaning(&linked, KeyCode::Char('q')), None, "q is not this tab's");

        assert_eq!(meaning(&pending, KeyCode::Enter), Some(ChatGptKey::StartLogin));
        assert_eq!(meaning(&linked, KeyCode::Enter), None, "Enter never unlinks");
        assert_eq!(meaning(&pending, KeyCode::Esc), Some(ChatGptKey::Close));

        let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        assert_eq!(
            chatgpt_key_meaning(&pending, &ctrl_r),
            None,
            "Ctrl+R belongs to the app, not to this tab"
        );
    }

    /// With the tab closed the same keys are the composer's.
    #[test]
    fn with_no_tab_open_nothing_is_claimed() {
        let mut app = App::default();
        for code in [
            KeyCode::Char('r'),
            KeyCode::Char('d'),
            KeyCode::Char('c'),
            KeyCode::Char('o'),
        ] {
            assert!(!app.chatgpt_takes_the_key(press(code)));
        }
    }
}

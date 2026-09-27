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
//! module's job — see `docs/specs/2026-08-15-chatgpt-oauth-wiring-design.md` §6.

use super::*;

/// What the server says about the link, mirroring its `LinkState`.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatGptLink {
    None,
    Pending { user_code: String, verification_uri: String },
    Linked,
    Expired,
    Error { message: String },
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

/// Parse the server's `LinkState` JSON. Unknown shapes become an error rather
/// than `None`: "I could not understand the server" and "nothing is linked" are
/// different answers and must not look the same.
pub fn parse_link_state(value: &serde_json::Value) -> ChatGptLink {
    match value.get("state").and_then(|s| s.as_str()) {
        Some("linked") => ChatGptLink::Linked,
        Some("none") => ChatGptLink::None,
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
                .unwrap_or("error desconocido")
                .to_string(),
        },
        _ => ChatGptLink::Error {
            message: "respuesta del servidor no reconocida".to_string(),
        },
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
                Ok(value) => parse_link_state(&value),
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
            let (kind, body) = match (browser_opened, code_copied) {
                (true, true) => (
                    crate::tui::toast::ToastKind::Success,
                    "Navegador abierto y código copiado.",
                ),
                (true, false) => (
                    crate::tui::toast::ToastKind::Warning,
                    "Navegador abierto, pero no se pudo copiar el código. Pulsa c para reintentar.",
                ),
                (false, true) => (
                    crate::tui::toast::ToastKind::Warning,
                    "Código copiado, pero no se pudo abrir el navegador. Pulsa o para reintentar.",
                ),
                (false, false) => (
                    crate::tui::toast::ToastKind::Error,
                    "No se pudo abrir el navegador ni copiar el código. Usa c y o para reintentar.",
                ),
            };
            self.toasts.push(kind, "ChatGPT", body);
        }
    }

    /// Returns true when the key was consumed by this modal.
    pub(super) fn handle_chatgpt_key(&mut self, key: crossterm::event::KeyEvent) -> bool {
        use crossterm::event::KeyCode;
        let Some(AppModal::ChatGpt(modal)) = self.modal.as_ref() else {
            return false;
        };
        let linked = modal.link == ChatGptLink::Linked;
        let pending = match &modal.link {
            ChatGptLink::Pending {
                user_code,
                verification_uri,
            } => Some((user_code.clone(), verification_uri.clone())),
            _ => None,
        };
        match key.code {
            KeyCode::Esc => {
                self.modal = None;
            }
            // Enter starts a login, or does nothing once linked — unlinking is
            // deliberately a different key, so leaning on Enter cannot drop a
            // working credential.
            KeyCode::Enter if !linked => self.start_chatgpt_link(),
            KeyCode::Char('r') | KeyCode::Char('R') => self.refresh_chatgpt_link(),
            KeyCode::Char('d') | KeyCode::Char('D') if linked => self.unlink_chatgpt(),
            KeyCode::Char('c') | KeyCode::Char('C') if pending.is_some() => {
                let copied = try_copy_to_clipboard(&pending.as_ref().unwrap().0);
                if let Some(AppModal::ChatGpt(modal)) = self.modal.as_mut() {
                    modal.code_copied = copied;
                }
                self.toasts.push(
                    if copied {
                        crate::tui::toast::ToastKind::Success
                    } else {
                        crate::tui::toast::ToastKind::Error
                    },
                    "ChatGPT",
                    if copied { "Código copiado." } else { "No se pudo copiar el código." },
                );
            }
            KeyCode::Char('o') | KeyCode::Char('O') if pending.is_some() => {
                let opened = open_external(&pending.as_ref().unwrap().1);
                if let Some(AppModal::ChatGpt(modal)) = self.modal.as_mut() {
                    modal.browser_opened = opened;
                }
                self.toasts.push(
                    if opened {
                        crate::tui::toast::ToastKind::Success
                    } else {
                        crate::tui::toast::ToastKind::Error
                    },
                    "ChatGPT",
                    if opened { "Navegador abierto." } else { "No se pudo abrir el navegador." },
                );
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_state_carries_the_code_to_type() {
        let value = serde_json::json!({
            "state": "pending",
            "user_code": "FJKT-Q9W2",
            "verification_uri": "https://auth.openai.com/codex/device",
            "interval_secs": 5
        });
        assert_eq!(
            parse_link_state(&value),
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
            parse_link_state(&serde_json::json!({ "unexpected": true })),
            ChatGptLink::Error { .. }
        ));
        assert!(matches!(
            parse_link_state(&serde_json::json!({ "state": "sideways" })),
            ChatGptLink::Error { .. }
        ));
    }

    #[test]
    fn the_states_that_matter_round_trip() {
        assert_eq!(
            parse_link_state(&serde_json::json!({"state": "linked"})),
            ChatGptLink::Linked
        );
        assert_eq!(
            parse_link_state(&serde_json::json!({"state": "none"})),
            ChatGptLink::None
        );
        assert_eq!(
            parse_link_state(&serde_json::json!({"state": "expired"})),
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
}

//! The notices' switch, from the terminal and from the server.
//!
//! Decision 6.4 (lote 219) puts the preference in one place that travels
//! between devices: `notify-settings.json` on the server, read and written
//! through `/api/settings/notify`. In direct mode there is no server, so the
//! same four values live in the client config's `[notify]` table and this file
//! writes them there.
//!
//! `/status notify …` is the way to change it without editing the file. In
//! server mode the answer is the server's — it is the same preference the web's
//! Ajustes writes — and the read is cached in `server_notify_switches`, because
//! the notice decision happens while drawing and cannot wait for a socket.

use super::desktop_notice::{NotifySwitches, DEFAULT_LONG_TASK_SECONDS};
use super::App;

/// The five values as the wire carries them, read from
/// `GET /api/settings/notify` and written by `POST` of the same path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NotifyWire {
    pub switches: NotifySwitches,
}

impl From<NotifyWire> for NotifySwitches {
    fn from(wire: NotifyWire) -> Self {
        wire.switches
    }
}

/// The JSON of `GET /api/settings/notify` as the switch, with the factory's
/// answer for anything the body does not say. Pure, so the fallback is testable.
pub(super) fn switches_from_body(body: &serde_json::Value) -> NotifySwitches {
    let defaults = NotifySwitches::default();
    let flag = |key: &str, fallback: bool| {
        body.get(key)
            .and_then(|value| value.as_bool())
            .unwrap_or(fallback)
    };
    NotifySwitches {
        desktop: flag("enabled", defaults.desktop),
        coder: flag("coder", defaults.coder),
        long_tasks: flag("long_tasks", defaults.long_tasks),
        permissions: flag("permissions", defaults.permissions),
        long_task_seconds: body
            .get("long_task_seconds")
            .and_then(|value| value.as_u64())
            .map(|seconds| seconds as u32)
            .filter(|seconds| *seconds > 0)
            .unwrap_or(DEFAULT_LONG_TASK_SECONDS),
    }
}

impl App {
    /// Read the server's answer, whichever task left it. Returns whether it
    /// changed anything, so the loop redraws only then.
    pub(super) fn poll_server_notify_settings(&mut self) -> bool {
        let fetched = match self.server_notify_inbox.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        let Some(switches) = fetched else {
            return false;
        };
        let changed = self.server_notify_switches != Some(switches);
        self.server_notify_switches = Some(switches);
        changed
    }

    /// Ask the server for the switch, in the background. Cheap and idempotent;
    /// called when the window is connected in server mode.
    pub(super) fn refresh_server_notify_settings(&mut self) {
        if self.resolved_connection_mode_snapshot() != "server" {
            return;
        }
        let Some(token) = self.server_api_token_snapshot() else {
            return;
        };
        let base = Self::server_http_base_url(&self.resolved_server_url_snapshot());
        let client = Self::server_http_client();
        let inbox = std::sync::Arc::clone(&self.server_notify_inbox);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let fetched = async move {
                    let res = client
                        .get(format!("{base}/api/settings/notify"))
                        .bearer_auth(token)
                        .timeout(std::time::Duration::from_secs(10))
                        .send()
                        .await
                        .ok()?;
                    if !res.status().is_success() {
                        return None;
                    }
                    let body = res.json::<serde_json::Value>().await.ok()?;
                    Some(switches_from_body(&body))
                }
                .await;
                if let (Some(switches), Ok(mut slot)) = (fetched, inbox.lock()) {
                    *slot = Some(switches);
                }
            });
        }
    }

    /// Flip one value: the server's, when there is one, and the config file's
    /// otherwise. `field` names the wire's keys; `seconds` is only used for the
    /// threshold.
    pub(super) fn set_notify_switch(
        &mut self,
        field: &str,
        on: bool,
        seconds: Option<u32>,
    ) -> String {
        if self.resolved_connection_mode_snapshot() == "server" {
            self.post_server_notify_switch(field, on, seconds);
        } else if let Err(error) = self.write_notify_switch(field, on, seconds) {
            return crate::tui::i18n::t(
                &self.lang,
                "status-notify-failed",
                &[("error", &error)],
            )
            .to_string();
        }
        let state_key = match (field, on) {
            ("long_task_seconds", _) => {
                let secs = seconds
                    .unwrap_or(DEFAULT_LONG_TASK_SECONDS)
                    .to_string();
                return crate::tui::i18n::t(&self.lang, "status-notify-seconds", &[("secs", &secs)])
                    .to_string();
            }
            (_, true) => "status-notify-state-on",
            (_, false) => "status-notify-state-off",
        };
        let state = crate::tui::i18n::t_simple(&self.lang, state_key).to_string();
        crate::tui::i18n::t(&self.lang, "status-notify-changed", &[("state", &state)]).to_string()
    }

    /// The direct-mode write: one table of this machine's client config, saved
    /// atomically like every other setting the TUI keeps there.
    fn write_notify_switch(
        &self,
        field: &str,
        on: bool,
        seconds: Option<u32>,
    ) -> std::result::Result<(), String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        let mut table = config.notify.take().unwrap_or_default();
        match field {
            "enabled" => table.desktop = Some(on),
            "coder" => table.coder = Some(on),
            "long_tasks" => table.long_tasks = Some(on),
            "permissions" => table.permissions = Some(on),
            "long_task_seconds" => table.long_task_seconds = seconds.filter(|value| *value > 0),
            _ => {}
        }
        config.notify = Some(table);
        Self::save_client_toml(&path, &config)
    }

    /// The server-mode write. The answer is the server's truth; the cached copy
    /// is refreshed once it lands, and until then the switch the TUI holds is
    /// what the person asked for.
    fn post_server_notify_switch(&mut self, field: &str, on: bool, seconds: Option<u32>) {
        let Some(token) = self.server_api_token_snapshot() else {
            return;
        };
        let base = Self::server_http_base_url(&self.resolved_server_url_snapshot());
        let client = Self::server_http_client();
        let inbox = std::sync::Arc::clone(&self.server_notify_inbox);
        let body = match (field, seconds) {
            ("long_task_seconds", Some(value)) => {
                serde_json::json!({ "long_task_seconds": value })
            }
            _ => serde_json::json!({ field: on }),
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let fetched = async move {
                    let res = client
                        .post(format!("{base}/api/settings/notify"))
                        .bearer_auth(token)
                        .timeout(std::time::Duration::from_secs(10))
                        .json(&body)
                        .send()
                        .await
                        .ok()?;
                    if !res.status().is_success() {
                        return None;
                    }
                    let body = res.json::<serde_json::Value>().await.ok()?;
                    Some(switches_from_body(&body))
                }
                .await;
                if let (Some(switches), Ok(mut slot)) = (fetched, inbox.lock()) {
                    *slot = Some(switches);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body the server wrote is the switch, and one that says nothing is the
    /// factory's: notices off. A response shape that drifted must never switch
    /// them on behind the person's back.
    #[test]
    fn the_wires_body_is_the_switch_and_nothing_in_it_means_off() {
        let empty = switches_from_body(&serde_json::json!({}));
        assert!(!empty.desktop, "no field, no yes");
        assert_eq!(empty.long_task_seconds, 60);

        let full = switches_from_body(&serde_json::json!({
            "enabled": true,
            "coder": false,
            "long_tasks": true,
            "permissions": false,
            "long_task_seconds": 120,
        }));
        assert_eq!(
            full,
            NotifySwitches {
                desktop: true,
                coder: false,
                long_tasks: true,
                permissions: false,
                long_task_seconds: 120,
            }
        );

        // Zero is a typo, not a preference: the factory's minute answers.
        let zero = switches_from_body(&serde_json::json!({ "long_task_seconds": 0 }));
        assert_eq!(zero.long_task_seconds, 60);
    }

    /// The `[notify]` table round-trips with its three boxes, and a table that
    /// says only `desktop` takes the factory's answer for the rest.
    #[test]
    fn the_client_table_carries_the_three_boxes() {
        let parsed: crate::tui::models::BlazerClientToml = toml::from_str(
            "[notify]\ndesktop = true\ncoder = false\nlong_task_seconds = 90\n",
        )
        .unwrap();
        let table = parsed.notify.expect("the table");
        assert_eq!(table.desktop, Some(true));
        assert_eq!(table.coder, Some(false));
        assert_eq!(table.long_tasks, None, "absent takes the factory's answer");
        assert_eq!(table.long_task_seconds, Some(90));
    }
}

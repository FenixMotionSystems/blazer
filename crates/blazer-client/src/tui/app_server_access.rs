//! `/server access` — the Cloudflare Access service token, for a server behind
//! the tunnel.
//!
//! The public hostname (`https://blazer.…`) is behind an Access application
//! that asks a browser to identify itself. A program cannot answer that
//! challenge with a cookie, so Cloudflare gives it a second door: a service
//! token, sent as two headers. Blazer splits the pair, because the two halves
//! are not equally public:
//!
//! - the **id** goes in `client.toml` (`[connection] access_client_id`);
//! - the **secret** goes where every other credential goes, the auth store,
//!   typed into the same masked field `/key` uses. It never reaches the config
//!   file, the transcript or a log.
//!
//! Once the pair is in place, every outbound request to the server carries it:
//! the remote link (`wss://`), the HTTP of `server_agent` and the sync calls —
//! see [`blazer_common::access`].

use super::*;
use crate::tui::app_key_entry::KeyEntryModal;

impl App {
    /// Make the pair in `connection` the one this process sends from now on.
    /// Called once at start-up and again whenever `/server access` changes it,
    /// so a change applies without a restart.
    pub(super) fn configure_access_from(connection: &BlazerClientTomlConnection) {
        blazer_common::access::configure(blazer_common::access::AccessToken::resolve(
            connection.access_client_id.as_deref(),
            connection.auth_namespace.as_deref(),
        ));
    }

    /// `/server access [<client-id> | off]`.
    pub(super) fn server_access_command(&mut self, args: &[&str]) -> String {
        match args.first().copied().map(str::trim) {
            None => self.server_access_status(),
            Some("off") | Some("no") | Some("clear") => self.server_access_clear(),
            Some(id) => self.server_access_set(id),
        }
    }

    fn server_access_status(&self) -> String {
        let configured = self
            .connection_snapshot
            .access_client_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let Some(id) = configured else {
            return crate::tr!(self, "cmd-server-access-status-off").to_string();
        };
        let key = if blazer_common::access::current().is_some() {
            "cmd-server-access-status-on"
        } else {
            "cmd-server-access-status-no-secret"
        };
        crate::tui::i18n::t(&self.lang, key, &[("id", &id)]).to_string()
    }

    /// The id goes to the config, the secret to the store: the file must not
    /// end up holding a credential.
    fn server_access_set(&mut self, id: &str) -> String {
        let id = id.trim();
        if id.is_empty() {
            return crate::tr!(self, "cmd-server-access-status-off").to_string();
        }
        let saved = self.update_client_connection(|connection| {
            connection.access_client_id = Some(id.to_string());
        });
        let path = match saved {
            Ok(path) => path,
            Err(error) => {
                return crate::tr!(self, "cmd-server-access-error", error = error).to_string()
            }
        };
        Self::configure_access_from(&self.connection_snapshot);
        // The secret is asked for in the masked field, never as an argument:
        // an argument is a line of shell history and of the transcript.
        self.modal = Some(AppModal::KeyEntry(
            KeyEntryModal::new(blazer_common::access::CLOUDFLARE_ACCESS_PROVIDER_ID)
                .with_intro("cmd-server-access-intro"),
        ));
        self.modal_scroll = 0;
        crate::tr!(self, "cmd-server-access-saved", id = id, path = path).to_string()
    }

    fn server_access_clear(&mut self) -> String {
        let saved = self.update_client_connection(|connection| {
            connection.access_client_id = None;
        });
        let namespace = self
            .connection_snapshot
            .auth_namespace
            .clone()
            .unwrap_or_else(|| "tui".to_string());
        let removed = blazer_common::remove_provider_credential(
            &namespace,
            blazer_common::access::CLOUDFLARE_ACCESS_PROVIDER_ID,
        );
        Self::configure_access_from(&self.connection_snapshot);
        match (saved, removed) {
            (Err(error), _) => crate::tr!(self, "cmd-server-access-error", error = error).to_string(),
            (Ok(_), Err(error)) => {
                crate::tr!(self, "cmd-server-access-error", error = error.to_string()).to_string()
            }
            (Ok(_), Ok(_)) => crate::tr!(self, "cmd-server-access-off").to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::config_paths::test_override::override_client_config_path;

    /// A client config in a temp file, and this thread's config lookup pointed
    /// at it: the order writes through the same path resolution the process
    /// uses, so the test must not let it write anywhere else.
    fn app_with_config(path: &std::path::Path) -> App {
        std::fs::write(path, "[connection]\nmode = \"server\"\n").expect("write");
        let mut app = App::default();
        app.connection_snapshot = App::connection_snapshot_at(path);
        app
    }

    /// The id is a setting and belongs in the file; the secret is a credential
    /// and does not. This is the whole reason the pair is split.
    #[test]
    fn the_id_goes_to_the_config_and_the_secret_never_does() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("blazer-client.toml");
        let _override = override_client_config_path(path.clone());
        let mut app = app_with_config(&path);
        app.modal = None;

        let message = app.server_access_command(&["abc123.access"]);
        assert!(message.contains("abc123.access"), "{message}");
        // The masked field is what asks for the secret.
        assert!(matches!(app.modal, Some(AppModal::KeyEntry(_))));

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("access_client_id = \"abc123.access\""), "{text}");
        assert!(app.connection_snapshot.access_client_id.is_some());
        // Nothing of the secret can be in a file that was never told it.
        assert!(!text.contains("cloudflare-access"), "{text}");
    }

    /// The secret from the store plus the id from the config is what makes the
    /// process carry the pair; without the secret there is nothing to send.
    #[test]
    fn the_token_is_in_force_only_when_both_halves_exist() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("blazer-client.toml");
        let _override = override_client_config_path(path.clone());
        let mut app = app_with_config(&path);

        blazer_common::access::configure(None);
        let message = app.server_access_command(&["abc123.access"]);
        assert!(
            message.contains("abc123.access"),
            "the order still takes the id: {message}"
        );
        assert!(
            blazer_common::access::current().is_none(),
            "an id without a secret is no token"
        );

        blazer_common::store_provider_api_key(
            "tui",
            blazer_common::access::CLOUDFLARE_ACCESS_PROVIDER_ID,
            "s3cr3t",
        )
        .expect("store the secret");
        App::configure_access_from(&app.connection_snapshot);

        let token = blazer_common::access::current().expect("the pair");
        assert_eq!(token.client_id, "abc123.access");
        assert_eq!(token.client_secret, "s3cr3t");

        // What the status line says, and then the way back out.
        let status = app.server_access_command(&[]);
        assert!(status.contains("abc123.access"), "{status}");
        let cleared = app.server_access_command(&["off"]);
        assert!(!cleared.trim().is_empty(), "{cleared}");
        assert!(blazer_common::access::current().is_none());
        assert!(app.connection_snapshot.access_client_id.is_none());
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(!text.contains("access_client_id"), "{text}");
    }

    /// Without either half the status says how to put one in place, instead of
    /// pretending the door is open.
    #[test]
    fn the_status_points_at_the_order_that_sets_it() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("blazer-client.toml");
        let _override = override_client_config_path(path.clone());
        let mut app = app_with_config(&path);
        blazer_common::access::configure(None);
        let status = app.server_access_command(&[]);
        assert!(status.contains("/server access"), "{status}");
    }
}

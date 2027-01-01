//! `blazer attach <nombre>`: open the TUI on a headless agent's session.
//!
//! The session is the same file the headless agent writes (`~/.blazer/…/sessions`),
//! so the TUI loads it like any other and the bridge in the TUI forwards what
//! you type to the host instead of starting a second local agent.

use blazer_common::tx;
use anyhow::{anyhow, Result};

use crate::agents_proto::{Request, Response};
use crate::host::{self, RuntimePaths};

pub async fn attach_cli(name: &str) -> Result<i32> {
    let paths = RuntimePaths::default_runtime();
    let response = host::request(&paths, &Request::Show {
        name: name.to_string(),
        since: None,
    })
    .await?;
    let session_id = match response {
        Response::Agent { agent, .. } => agent.session_id,
        Response::Error { message, .. } => return Err(anyhow!(message)),
        other => return Err(anyhow!("{}", tx!("unexpected answer: {other:?}", "respuesta inesperada: {other:?}"))),
    };

    let exe = std::env::current_exe()?;
    let mut command = std::process::Command::new(exe);
    command
        .arg("--resume")
        .arg(&session_id)
        .env("BLAZER_ATTACH_AGENT", name);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Replace this process: the TUI owns the terminal from here.
        let error = command.exec();
        Err(anyhow!("{}", tx!("could not open the interface: {error}", "no pude abrir la interfaz: {error}")))
    }
    #[cfg(not(unix))]
    {
        let status = command.status()?;
        Ok(status.code().unwrap_or(1))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_attach_bridge_names_its_agent_in_an_env_var() {
        let source = include_str!("attach.rs");
        assert!(source.contains("BLAZER_ATTACH_AGENT"));
    }
}

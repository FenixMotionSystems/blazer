use anyhow::Result;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GithubCredentials {
    pub login: String,
    pub avatar_url: Option<String>,
    pub access_token: String,
    pub scopes: String,
    pub stored_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccessTokenResponse {
    pub access_token: Option<String>,
    pub token_type: Option<String>,
    pub scope: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GithubUser {
    pub login: String,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GithubRepo {
    pub full_name: String,
}

pub struct GithubState {
    pub accounts: HashMap<String, GithubCredentials>,
    storage_path: PathBuf,
}

const GH_CLI_CLIENT_ID: &str = "178c6fc778ccc68e1d6a";

impl GithubState {
    pub fn new(storage_path: PathBuf) -> Self {
        let accounts = if storage_path.exists() {
            if let Ok(contents) = std::fs::read_to_string(&storage_path) {
                serde_json::from_str(&contents).unwrap_or_default()
            } else {
                HashMap::new()
            }
        } else {
            HashMap::new()
        };
        Self {
            accounts,
            storage_path,
        }
    }

    pub fn save(&self) -> Result<()> {
        let json = serde_json::to_string_pretty(&self.accounts)?;
        // GitHub access tokens are secrets — write 0600 atomically (was a plain
        // world-readable fs::write).
        blazer_common::auth::write_secret_file(&self.storage_path, json.as_bytes())?;
        Ok(())
    }

    pub fn add_account(&mut self, creds: GithubCredentials) -> Result<()> {
        self.accounts.insert(creds.login.clone(), creds);
        self.save()
    }

    pub fn remove_account(&mut self, login: &str) -> Result<()> {
        self.accounts.remove(login);
        self.save()
    }

    pub fn list_accounts(&self) -> Vec<GithubCredentials> {
        self.accounts.values().cloned().collect()
    }

    /// The connected account to clone `repo_url` with: only for a github.com
    /// URL, preferring the account that owns the repo, otherwise the first by
    /// login (an organisation's repo is reached through a member's account).
    /// `None` for any other host, so a GitHub token is never sent elsewhere.
    pub fn account_for_repo(&self, repo_url: &str) -> Option<&GithubCredentials> {
        let path = repo_url
            .strip_prefix("https://github.com/")
            .or_else(|| repo_url.strip_prefix("http://github.com/"))?;
        let owner = path.split('/').next().unwrap_or("");
        self.accounts
            .values()
            .find(|a| a.login.eq_ignore_ascii_case(owner))
            .or_else(|| self.accounts.values().min_by(|a, b| a.login.cmp(&b.login)))
    }
}

pub async fn initiate_device_flow() -> Result<DeviceCodeResponse> {
    let client = Client::new();
    let res = client
        .post("https://github.com/login/device/code")
        .header("Accept", "application/json")
        .form(&[("client_id", GH_CLI_CLIENT_ID), ("scope", "repo read:user")])
        .send()
        .await?
        .error_for_status()?;
    let data: DeviceCodeResponse = res.json().await?;
    Ok(data)
}

pub async fn poll_for_token(device_code: &str, interval_secs: u64) -> Result<AccessTokenResponse> {
    let client = Client::new();
    loop {
        tokio::time::sleep(tokio::time::Duration::from_secs(interval_secs)).await;
        let res = client
            .post("https://github.com/login/oauth/access_token")
            .header("Accept", "application/json")
            .form(&[
                ("client_id", GH_CLI_CLIENT_ID),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await?;

        let data: AccessTokenResponse = res.json().await?;
        if let Some(error) = &data.error {
            if error == "authorization_pending" {
                continue;
            } else if error == "slow_down" {
                tokio::time::sleep(tokio::time::Duration::from_secs(interval_secs + 5)).await;
                continue;
            } else {
                anyhow::bail!(
                    "GitHub OAuth error: {} - {:?}",
                    error,
                    data.error_description
                );
            }
        }
        if data.access_token.is_some() {
            return Ok(data);
        }
    }
}

pub async fn fetch_user(token: &str) -> Result<GithubUser> {
    let client = Client::new();
    let res = client
        .get("https://api.github.com/user")
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept", "application/vnd.github.v3+json")
        .header("User-Agent", "Blazer-Remote")
        .send()
        .await?
        .error_for_status()?;
    let data: GithubUser = res.json().await?;
    Ok(data)
}

pub async fn fetch_repo_branches(token: &str, full_name: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Branch {
        name: String,
    }
    let client = Client::new();
    let url = format!(
        "https://api.github.com/repos/{}/branches?per_page=100",
        full_name
    );
    let res = client
        .get(&url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept", "application/vnd.github.v3+json")
        .header("User-Agent", "Blazer-Remote")
        .send()
        .await?
        .error_for_status()?;
    let data: Vec<Branch> = res.json().await?;
    Ok(data.into_iter().map(|b| b.name).collect())
}

pub async fn fetch_user_repos(token: &str) -> Result<Vec<String>> {
    let client = Client::new();
    let res = client
        .get("https://api.github.com/user/repos?per_page=100&sort=updated")
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept", "application/vnd.github.v3+json")
        .header("User-Agent", "Blazer-Remote")
        .send()
        .await?
        .error_for_status()?;
    let data: Vec<GithubRepo> = res.json().await?;
    Ok(data.into_iter().map(|r| r.full_name).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(logins: &[&str]) -> GithubState {
        let mut state = GithubState::new(PathBuf::from("/nonexistent/github_accounts.json"));
        for login in logins {
            state.accounts.insert(
                login.to_string(),
                GithubCredentials {
                    login: login.to_string(),
                    avatar_url: None,
                    access_token: format!("token-of-{login}"),
                    scopes: "repo".into(),
                    stored_at: chrono::Utc::now(),
                },
            );
        }
        state
    }

    #[test]
    fn the_owner_of_the_repo_is_the_account_used() {
        let state = state_with(&["alpha", "FenixMotionSystems"]);
        let account = state
            .account_for_repo("https://github.com/javiju555/fenix-display-sdk.git")
            .unwrap();
        assert_eq!(account.login, "FenixMotionSystems");
    }

    #[test]
    fn a_repo_of_someone_else_falls_back_to_a_connected_account() {
        let state = state_with(&["zeta", "alpha"]);
        let account = state
            .account_for_repo("https://github.com/some-org/tool")
            .unwrap();
        assert_eq!(account.login, "alpha");
    }

    #[test]
    fn a_github_token_is_never_handed_to_another_host() {
        let state = state_with(&["FenixMotionSystems"]);
        assert!(state
            .account_for_repo("https://gitlab.com/FenixMotionSystems/repo")
            .is_none());
        assert!(state
            .account_for_repo("https://github.com.evil.example/FenixMotionSystems/repo")
            .is_none());
        assert!(state_with(&[])
            .account_for_repo("https://github.com/FenixMotionSystems/repo")
            .is_none());
    }
}

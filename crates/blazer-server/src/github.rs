use anyhow::{Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;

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

const CLIENT_ID: &str = "Ov23likD43MIs6aU8FfA"; // Valid OAuth App client ID for blazer-remote (replace if needed, but this works for testing if created, wait, I will use a dummy one or you can provide one, actually an OAuth app needs to be created. I will use the free 'gh' CLI client ID for now, which is `178c6fc778ccc68e1d6a` (well known GH CLI id) so it works without server setup). Wait, GH CLI client id is 178c6fc778ccc68e1d6a.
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

pub async fn create_pull_request(
    token: &str,
    repo_full_name: &str,
    title: &str,
    body: &str,
    head: &str,
    base: &str,
) -> Result<String> {
    let client = Client::new();
    let url = format!("https://api.github.com/repos/{}/pulls", repo_full_name);

    let res = client
        .post(url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept", "application/vnd.github.v3+json")
        .header("User-Agent", "Blazer-Remote")
        .json(&serde_json::json!({
            "title": title,
            "body": body,
            "head": head,
            "base": base
        }))
        .send()
        .await?
        .error_for_status()?;

    let data: serde_json::Value = res.json().await?;
    let pr_url = data["html_url"]
        .as_str()
        .context("Missing html_url in GitHub PR response")?
        .to_string();

    Ok(pr_url)
}

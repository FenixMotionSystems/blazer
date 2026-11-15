use anyhow::Result;
use blazer_common::remote_sign::Coauthor;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use tracing::warn;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GithubCredentials {
    pub login: String,
    /// GitHub's numeric id for the account. Kept because the person's noreply
    /// address — what a remote commit needs to credit them — is
    /// `<id>+<login>@users.noreply.github.com`. Accounts connected before it
    /// was kept load with `None` and ask `/user` for it once.
    #[serde(default)]
    pub id: Option<u64>,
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
    pub id: u64,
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

    /// The person to credit as co-author of a commit made in `repo_url`: the
    /// account the repo was cloned with, named by its noreply address.
    ///
    /// An account stored before the id was kept asks GitHub for it once, here,
    /// and the answer stays with the account — the hook that writes the trailer
    /// is a file in the clone and calls nobody. If the account cannot be asked,
    /// there is no co-author: Blazer signs alone rather than credit a stranger.
    pub async fn coauthor_for_repo(&mut self, repo_url: &str) -> Option<Coauthor> {
        let login = self.account_for_repo(repo_url)?.login.clone();
        let id = match self.accounts.get(&login)?.id {
            Some(id) => id,
            None => {
                let token = self.accounts.get(&login)?.access_token.clone();
                let user = match fetch_user(&token).await {
                    Ok(user) => user,
                    Err(e) => {
                        warn!("github: cannot ask /user for {login}'s id: {e}");
                        return None;
                    }
                };
                if let Some(account) = self.accounts.get_mut(&login) {
                    account.id = Some(user.id);
                }
                if let Err(e) = self.save() {
                    warn!("github: cannot keep {login}'s id with the account: {e}");
                }
                user.id
            }
        };
        Some(Coauthor::new(login, id))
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
                    id: None,
                    avatar_url: None,
                    access_token: format!("token-of-{login}"),
                    scopes: "repo".into(),
                    stored_at: chrono::Utc::now(),
                },
            );
        }
        state
    }

    // The person who cloned is the co-author, named with GitHub's noreply
    // address: `<id>+<login>@users.noreply.github.com`, which needs nobody's
    // real address. The id came with the account, so this asks nobody anything.
    #[tokio::test]
    async fn the_person_who_cloned_is_the_coauthor_with_the_noreply_address() {
        let mut state = state_with(&["FenixMotionSystems"]);
        state.accounts.get_mut("FenixMotionSystems").unwrap().id = Some(98765);
        let coauthor = state
            .coauthor_for_repo("https://github.com/javiju555/repo.git")
            .await
            .expect("a connected account is the co-author");
        assert_eq!(coauthor.login, "FenixMotionSystems");
        assert_eq!(
            coauthor.email(),
            "98765+FenixMotionSystems@users.noreply.github.com"
        );
    }

    // No connected account: Blazer signs the commit alone. An invented
    // co-author would credit a stranger.
    #[tokio::test]
    async fn no_connected_account_means_no_coauthor() {
        let mut state = state_with(&[]);
        assert!(state
            .coauthor_for_repo("https://github.com/a/b.git")
            .await
            .is_none());
        // Not even for a repo of another host, where no GitHub token is used.
        let mut state = state_with(&["FenixMotionSystems"]);
        assert!(state
            .coauthor_for_repo("https://gitlab.com/a/b.git")
            .await
            .is_none());
    }

    // Accounts stored before the id was kept (everyone connected so far) must
    // still load: dropping them would sign their commits with no co-author at
    // all, and re-connecting a device flow is a trip to GitHub.
    #[test]
    fn an_account_stored_before_ids_existed_still_loads() {
        let creds: GithubCredentials = serde_json::from_str(
            r#"{"login":"FenixMotionSystems","avatar_url":null,"access_token":"t","scopes":"repo",
                "stored_at":"2026-11-01T00:00:00Z"}"#,
        )
        .expect("an old account file");
        assert_eq!(creds.login, "FenixMotionSystems");
        assert_eq!(creds.id, None);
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

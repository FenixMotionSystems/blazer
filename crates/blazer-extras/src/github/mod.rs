//! Native GitHub Connector (`github_read`, `github_write`).
//!
//! Replaces the heavy 26-tool external GitHub MCP server with two focused
//! native tools (`github_read` for read-only inspection and search;
//! `github_write` for user-approved mutations like creating issues, PRs, and
//! comments).
//!
//! Authentication resolution order:
//! 1. `GITHUB_TOKEN` or `GH_TOKEN` environment variable.
//! 2. `~/.blazer/auth.json` (`BLAZER_AUTH_FILE` moves it): a `github`,
//!    `github_token` or `gh` entry in the `connectors` namespace — what
//!    `/key github` files — or in `shared`.
//! 3. `gh auth token` CLI fallback when `gh` is installed and logged in.
//! 4. Unauthenticated access (works for public repositories and public search).

use crate::ToolResult;
use anyhow::{anyhow, Context, Result};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";

fn github_api_base() -> String {
    std::env::var("BLAZER_GITHUB_API_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_API_BASE.to_string())
}

pub fn resolve_github_token() -> Option<String> {
    token_with_source().map(|(token, _)| token)
}

/// The token and where it was found, in one lookup: the card that says what the
/// connector found and the call that uses it cannot disagree about the order
/// (decision of 11-12, question 26.4). The second half is a variable name, a
/// file or a command — never the token.
fn token_with_source() -> Option<(String, &'static str)> {
    for env_key in ["GITHUB_TOKEN", "GH_TOKEN", "BLAZER_GITHUB_TOKEN"] {
        if let Ok(val) = std::env::var(env_key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some((trimmed.to_string(), env_key));
            }
        }
    }

    if let Some(token) =
        blazer_common::auth::resolve_connector_secret(&["github", "github_token", "gh"])
    {
        return Some((token, "~/.blazer/auth.json"));
    }

    if let Ok(out) = Command::new("gh").args(["auth", "token"]).output() {
        if out.status.success() {
            let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !tok.is_empty() {
                return Some((tok, "gh auth token"));
            }
        }
    }

    None
}

/// What the connector found for its card: which place the token came from, or
/// every place that was looked at and came back empty. Public tokens work, so a
/// miss is not a broken connector — it reads public repositories only.
pub fn presence() -> blazer_common::connectors::ConnectorFound {
    use blazer_common::connectors::ConnectorFound;
    match token_with_source() {
        Some((_, source)) => ConnectorFound::Found(source.to_string()),
        None => ConnectorFound::Missing(
            "GITHUB_TOKEN, GH_TOKEN, BLAZER_GITHUB_TOKEN, ~/.blazer/auth.json, gh auth token"
                .to_string(),
        ),
    }
}

/// Parse `"owner/repo"` or a full `"https://github.com/owner/repo/..."` URL
/// or `"git@github.com:owner/repo.git"` into `("owner", "repo")`.
pub fn parse_repo_slug(input: &str) -> Option<(String, String)> {
    let trimmed = input.trim().trim_end_matches('/').trim_end_matches(".git");
    if trimmed.is_empty() {
        return None;
    }

    let path_part = if let Some(rest) = trimmed.strip_prefix("git@github.com:") {
        rest
    } else if let Some(idx) = trimmed.find("github.com/") {
        &trimmed[idx + "github.com/".len()..]
    } else {
        trimmed
    };

    let mut segments = path_part
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let owner = segments.next()?;
    let repo = segments.next()?.trim_end_matches(".git");
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

pub fn detect_repo_from_git(cwd: Option<&Path>) -> Option<(String, String)> {
    let mut cmd = Command::new("git");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let out = cmd.args(["remote", "get-url", "origin"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let url = String::from_utf8_lossy(&out.stdout);
    parse_repo_slug(&url)
}

fn resolve_owner_repo(args: &Value, cwd: Option<&Path>) -> Result<(String, String)> {
    if let Some(repo_str) = args
        .get("repo")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return parse_repo_slug(repo_str).ok_or_else(|| {
            anyhow!(
                "Invalid GitHub `repo` format `{repo_str}`. Expected `owner/repo` or a GitHub URL."
            )
        });
    }
    detect_repo_from_git(cwd).ok_or_else(|| {
        anyhow!(
            "Missing `repo` argument (`owner/repo`) and could not infer a GitHub remote from current git directory."
        )
    })
}

fn build_client(token: Option<&str>, accept_diff: bool) -> Result<reqwest::Client> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static("Blazer-Agent/1.0"));
    let accept_val = if accept_diff {
        "application/vnd.github.v3.diff"
    } else {
        "application/vnd.github+json"
    };
    headers.insert(ACCEPT, HeaderValue::from_static(accept_val));
    if let Some(tok) = token {
        if let Ok(hv) = HeaderValue::from_str(&format!("Bearer {tok}")) {
            headers.insert(AUTHORIZATION, hv);
        }
    }
    reqwest::Client::builder()
        .default_headers(headers)
        .timeout(Duration::from_secs(25))
        .build()
        .context("Failed to initialize GitHub HTTP client")
}

async fn gh_get_json(url: &str, token: Option<&str>) -> Result<Value> {
    let client = build_client(token, false)?;
    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("GitHub GET request failed: {url}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!(
            "GitHub API returned HTTP {} for `{url}`: {}",
            status.as_u16(),
            text.chars().take(400).collect::<String>()
        ));
    }
    serde_json::from_str(&text).with_context(|| format!("Invalid JSON from GitHub API `{url}`"))
}

async fn gh_get_text(url: &str, token: Option<&str>, accept_diff: bool) -> Result<String> {
    let client = build_client(token, accept_diff)?;
    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("GitHub GET request failed: {url}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!(
            "GitHub API returned HTTP {} for `{url}`: {}",
            status.as_u16(),
            text.chars().take(400).collect::<String>()
        ));
    }
    Ok(text)
}

pub async fn github_read(args: &Value, cwd: Option<&Path>) -> Result<ToolResult> {
    let base = github_api_base();
    let token = resolve_github_token();
    github_read_with(args, cwd, &base, token.as_deref()).await
}

pub async fn github_read_with(
    args: &Value,
    cwd: Option<&Path>,
    base_url: &str,
    token: Option<&str>,
) -> Result<ToolResult> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("repo")
        .trim()
        .to_lowercase();
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(15)
        .clamp(1, 50) as usize;
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .unwrap_or(12_000)
        .clamp(500, 100_000) as usize;

    match action.as_str() {
        "repo" | "info" => {
            let (owner, repo) = resolve_owner_repo(args, cwd)?;
            let url = format!("{base_url}/repos/{owner}/{repo}");
            let data = gh_get_json(&url, token).await?;
            let full_name = data["full_name"].as_str().unwrap_or("");
            let desc = data["description"].as_str().unwrap_or("(no description)");
            let default_branch = data["default_branch"].as_str().unwrap_or("main");
            let stars = data["stargazers_count"].as_u64().unwrap_or(0);
            let forks = data["forks_count"].as_u64().unwrap_or(0);
            let open_issues = data["open_issues_count"].as_u64().unwrap_or(0);
            let license = data["license"]["spdx_id"].as_str().unwrap_or("none");
            let html_url = data["html_url"].as_str().unwrap_or("");

            Ok(ToolResult::ok(format!(
                "Repository: **{full_name}** ({html_url})\n\
                 Description: {desc}\n\
                 Default branch: `{default_branch}` | Stars: {stars} | Forks: {forks} | Open issues/PRs: {open_issues} | License: {license}"
            )))
        }
        "issues" => {
            let (owner, repo) = resolve_owner_repo(args, cwd)?;
            let state = args.get("state").and_then(|v| v.as_str()).unwrap_or("open");
            let url = format!(
                "{base_url}/repos/{owner}/{repo}/issues?state={state}&per_page={limit}"
            );
            let items = gh_get_json(&url, token).await?;
            let arr = items.as_array().cloned().unwrap_or_default();
            // GitHub's /issues endpoint includes PRs; filter them out unless requested
            let only_issues: Vec<&Value> = arr
                .iter()
                .filter(|item| item.get("pull_request").is_none())
                .collect();
            if only_issues.is_empty() {
                return Ok(ToolResult::ok(format!(
                    "No `{state}` issues found in `{owner}/{repo}`."
                )));
            }
            let mut out = format!(
                "Issues in `{owner}/{repo}` (state={state}, showing {}):\n",
                only_issues.len()
            );
            for item in only_issues {
                let number = item["number"].as_u64().unwrap_or(0);
                let title = item["title"].as_str().unwrap_or("");
                let user = item["user"]["login"].as_str().unwrap_or("unknown");
                let st = item["state"].as_str().unwrap_or("");
                let labels: Vec<&str> = item["labels"]
                    .as_array()
                    .map(|l| l.iter().filter_map(|x| x["name"].as_str()).collect())
                    .unwrap_or_default();
                let label_str = if labels.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", labels.join(", "))
                };
                out.push_str(&format!("\n- **#{number}** ({st}) {title}{label_str} — by @{user}"));
            }
            Ok(ToolResult::ok(out))
        }
        "issue" => {
            let (owner, repo) = resolve_owner_repo(args, cwd)?;
            let number = args
                .get("number")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| anyhow!("github_read(action='issue') requires `number`"))?;
            let issue_url = format!("{base_url}/repos/{owner}/{repo}/issues/{number}");
            let comments_url =
                format!("{base_url}/repos/{owner}/{repo}/issues/{number}/comments?per_page=30");
            let issue = gh_get_json(&issue_url, token).await?;
            let comments = gh_get_json(&comments_url, token)
                .await
                .unwrap_or_else(|_| json!([]));

            let title = issue["title"].as_str().unwrap_or("");
            let state = issue["state"].as_str().unwrap_or("");
            let author = issue["user"]["login"].as_str().unwrap_or("unknown");
            let html_url = issue["html_url"].as_str().unwrap_or("");
            let body = issue["body"].as_str().unwrap_or("(empty body)");

            let mut out = format!(
                "# Issue #{number}: {title}\nState: `{state}` | Author: @{author} | URL: {html_url}\n\n{body}\n"
            );
            if let Some(arr) = comments.as_array().filter(|a| !a.is_empty()) {
                out.push_str(&format!("\n## Comments ({})\n", arr.len()));
                for c in arr {
                    let c_user = c["user"]["login"].as_str().unwrap_or("unknown");
                    let c_date = c["created_at"].as_str().unwrap_or("");
                    let c_body = c["body"].as_str().unwrap_or("");
                    out.push_str(&format!("\n**@{c_user}** ({c_date}):\n{c_body}\n"));
                }
            }
            Ok(ToolResult::ok(out))
        }
        "prs" | "pulls" => {
            let (owner, repo) = resolve_owner_repo(args, cwd)?;
            let state = args.get("state").and_then(|v| v.as_str()).unwrap_or("open");
            let url = format!(
                "{base_url}/repos/{owner}/{repo}/pulls?state={state}&per_page={limit}"
            );
            let items = gh_get_json(&url, token).await?;
            let arr = items.as_array().cloned().unwrap_or_default();
            if arr.is_empty() {
                return Ok(ToolResult::ok(format!(
                    "No `{state}` pull requests found in `{owner}/{repo}`."
                )));
            }
            let mut out = format!(
                "Pull requests in `{owner}/{repo}` (state={state}, showing {}):\n",
                arr.len()
            );
            for pr in &arr {
                let number = pr["number"].as_u64().unwrap_or(0);
                let title = pr["title"].as_str().unwrap_or("");
                let user = pr["user"]["login"].as_str().unwrap_or("unknown");
                let head = pr["head"]["ref"].as_str().unwrap_or("");
                let base_ref = pr["base"]["ref"].as_str().unwrap_or("");
                let draft = if pr["draft"].as_bool().unwrap_or(false) {
                    " [DRAFT]"
                } else {
                    ""
                };
                out.push_str(&format!(
                    "\n- **#{number}**{draft} {title} (`{head}` -> `{base_ref}`) — by @{user}"
                ));
            }
            Ok(ToolResult::ok(out))
        }
        "pr" | "pull" => {
            let (owner, repo) = resolve_owner_repo(args, cwd)?;
            let number = args
                .get("number")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| anyhow!("github_read(action='pr') requires `number`"))?;
            let pr_url = format!("{base_url}/repos/{owner}/{repo}/pulls/{number}");
            let comments_url =
                format!("{base_url}/repos/{owner}/{repo}/issues/{number}/comments?per_page=30");
            let pr = gh_get_json(&pr_url, token).await?;
            let comments = gh_get_json(&comments_url, token)
                .await
                .unwrap_or_else(|_| json!([]));

            let title = pr["title"].as_str().unwrap_or("");
            let state = pr["state"].as_str().unwrap_or("");
            let merged = pr["merged"].as_bool().unwrap_or(false);
            let author = pr["user"]["login"].as_str().unwrap_or("unknown");
            let head = pr["head"]["ref"].as_str().unwrap_or("");
            let base_ref = pr["base"]["ref"].as_str().unwrap_or("");
            let additions = pr["additions"].as_u64().unwrap_or(0);
            let deletions = pr["deletions"].as_u64().unwrap_or(0);
            let changed_files = pr["changed_files"].as_u64().unwrap_or(0);
            let html_url = pr["html_url"].as_str().unwrap_or("");
            let body = pr["body"].as_str().unwrap_or("(empty description)");

            let mut out = format!(
                "# PR #{number}: {title}\n\
                 State: `{state}` (merged={merged}) | `{head}` -> `{base_ref}` | Author: @{author}\n\
                 Changes: +{additions} / -{deletions} across {changed_files} file(s) | URL: {html_url}\n\n\
                 {body}\n"
            );
            if let Some(arr) = comments.as_array().filter(|a| !a.is_empty()) {
                out.push_str(&format!("\n## Conversation Comments ({})\n", arr.len()));
                for c in arr {
                    let c_user = c["user"]["login"].as_str().unwrap_or("unknown");
                    let c_date = c["created_at"].as_str().unwrap_or("");
                    let c_body = c["body"].as_str().unwrap_or("");
                    out.push_str(&format!("\n**@{c_user}** ({c_date}):\n{c_body}\n"));
                }
            }
            Ok(ToolResult::ok(out))
        }
        "pr_diff" | "diff" => {
            let (owner, repo) = resolve_owner_repo(args, cwd)?;
            let number = args
                .get("number")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| anyhow!("github_read(action='pr_diff') requires `number`"))?;
            let pr_url = format!("{base_url}/repos/{owner}/{repo}/pulls/{number}");
            let diff = gh_get_text(&pr_url, token, true).await?;
            let total = diff.chars().count();
            let preview: String = diff.chars().take(max_chars).collect();
            let suffix = if total > max_chars {
                format!("\n\n... [diff truncated at {max_chars} of {total} chars]")
            } else {
                String::new()
            };
            Ok(ToolResult::ok(format!(
                "Diff for PR #{number} in `{owner}/{repo}`:\n```diff\n{preview}\n```{suffix}"
            )))
        }
        "checks" | "actions" | "workflows" => {
            let (owner, repo) = resolve_owner_repo(args, cwd)?;
            let url = format!("{base_url}/repos/{owner}/{repo}/actions/runs?per_page={limit}");
            let data = gh_get_json(&url, token).await?;
            let runs = data["workflow_runs"].as_array().cloned().unwrap_or_default();
            if runs.is_empty() {
                return Ok(ToolResult::ok(format!(
                    "No GitHub Actions workflow runs found for `{owner}/{repo}`."
                )));
            }
            let mut out = format!("Recent workflow runs in `{owner}/{repo}`:\n");
            for run in runs {
                let name = run["name"].as_str().unwrap_or("workflow");
                let status = run["status"].as_str().unwrap_or("");
                let conclusion = run["conclusion"].as_str().unwrap_or("pending");
                let branch = run["head_branch"].as_str().unwrap_or("");
                let title = run["display_title"].as_str().unwrap_or("");
                let html_url = run["html_url"].as_str().unwrap_or("");
                out.push_str(&format!(
                    "\n- **{name}** (`{branch}`): `{status}` / `{conclusion}` — {title} ({html_url})"
                ));
            }
            Ok(ToolResult::ok(out))
        }
        "file" => {
            let (owner, repo) = resolve_owner_repo(args, cwd)?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("github_read(action='file') requires `path`"))?;
            if path.split('/').any(|seg| seg == "..") || path.contains('\0') {
                return Err(anyhow!(
                    "Invalid repository file path `{path}`: parent traversal (`..`) is not allowed"
                ));
            }
            let git_ref = args.get("git_ref").and_then(|v| v.as_str()).map(str::trim);
            let url = match git_ref.filter(|s| !s.is_empty()) {
                Some(r) => format!(
                    "{base_url}/repos/{owner}/{repo}/contents/{}?ref={}",
                    path.trim_start_matches('/'),
                    urlencoding::encode(r)
                ),
                None => format!(
                    "{base_url}/repos/{owner}/{repo}/contents/{}",
                    path.trim_start_matches('/')
                ),
            };
            let data = gh_get_json(&url, token).await?;
            if let Some(arr) = data.as_array() {
                let mut out = format!("Directory `{path}` in `{owner}/{repo}`:\n");
                for entry in arr {
                    let name = entry["name"].as_str().unwrap_or("");
                    let kind = entry["type"].as_str().unwrap_or("file");
                    let size = entry["size"].as_u64().unwrap_or(0);
                    out.push_str(&format!("\n- [{kind}] `{name}` ({size} B)"));
                }
                return Ok(ToolResult::ok(out));
            }
            let encoded = data["content"].as_str().unwrap_or("").replace('\n', "");
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&encoded)
                .context("Failed to decode base64 file content from GitHub")?;
            let text = String::from_utf8_lossy(&bytes);
            let preview: String = text.chars().take(max_chars).collect();
            Ok(ToolResult::ok(format!(
                "File `{path}` in `{owner}/{repo}`:\n\n{preview}"
            )))
        }
        "search_issues" | "search_repos" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("github_read(action='{action}') requires `query`"))?;
            let endpoint = if action == "search_repos" {
                "repositories"
            } else {
                "issues"
            };
            let encoded_q = urlencoding::encode(query);
            let url = format!("{base_url}/search/{endpoint}?q={encoded_q}&per_page={limit}");
            let data = gh_get_json(&url, token).await?;
            let items = data["items"].as_array().cloned().unwrap_or_default();
            if items.is_empty() {
                return Ok(ToolResult::ok(format!(
                    "No GitHub {endpoint} matched `{query}`."
                )));
            }
            let mut out = format!("GitHub {endpoint} matching `{query}` ({}):\n", items.len());
            for item in items {
                if endpoint == "repositories" {
                    let full = item["full_name"].as_str().unwrap_or("");
                    let desc = item["description"].as_str().unwrap_or("");
                    let stars = item["stargazers_count"].as_u64().unwrap_or(0);
                    let html = item["html_url"].as_str().unwrap_or("");
                    out.push_str(&format!("\n- **{full}** (★ {stars}) — {desc} ({html})"));
                } else {
                    let title = item["title"].as_str().unwrap_or("");
                    let number = item["number"].as_u64().unwrap_or(0);
                    let state = item["state"].as_str().unwrap_or("");
                    let html = item["html_url"].as_str().unwrap_or("");
                    out.push_str(&format!("\n- **#{number}** ({state}) {title} ({html})"));
                }
            }
            Ok(ToolResult::ok(out))
        }
        other => Err(anyhow!(
            "Unknown github_read action `{other}`. Valid actions: repo, issues, issue, prs, pr, pr_diff, checks, file, search_issues, search_repos."
        )),
    }
}

pub async fn github_write(args: &Value, cwd: Option<&Path>) -> Result<ToolResult> {
    let base = github_api_base();
    let token = resolve_github_token();
    github_write_with(args, cwd, &base, token.as_deref()).await
}

pub async fn github_write_with(
    args: &Value,
    cwd: Option<&Path>,
    base_url: &str,
    token: Option<&str>,
) -> Result<ToolResult> {
    let tok = token.ok_or_else(|| {
        anyhow!(
            "GitHub write operations require authentication. Set `GITHUB_TOKEN` / `GH_TOKEN`, file a token with `/key github` (it lands in the `connectors` namespace of `~/.blazer/auth.json`), or log in via `gh auth login`."
        )
    })?;
    let client = build_client(Some(tok), false)?;
    let (owner, repo) = resolve_owner_repo(args, cwd)?;
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("create_issue")
        .trim()
        .to_lowercase();

    match action.as_str() {
        "create_issue" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("github_write(action='create_issue') requires `title`"))?;
            let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("");
            let mut payload = json!({
                "title": title,
                "body": body,
            });
            if let Some(labels) = args.get("labels").and_then(|v| v.as_array()) {
                payload["labels"] = Value::Array(labels.clone());
            }
            let url = format!("{base_url}/repos/{owner}/{repo}/issues");
            let resp = client.post(&url).json(&payload).send().await?;
            let status = resp.status();
            let data: Value = resp.json().await.unwrap_or_else(|_| json!({}));
            if !status.is_success() {
                return Err(anyhow!(
                    "Failed to create issue in `{owner}/{repo}` (HTTP {}): {}",
                    status.as_u16(),
                    data
                ));
            }
            let number = data["number"].as_u64().unwrap_or(0);
            let html_url = data["html_url"].as_str().unwrap_or("");
            Ok(ToolResult::ok(format!(
                "Created issue **#{number}** in `{owner}/{repo}`: {html_url}"
            )))
        }
        "comment" => {
            let number = args
                .get("number")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| anyhow!("github_write(action='comment') requires `number`"))?;
            let body = args
                .get("body")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("github_write(action='comment') requires `body`"))?;
            let url = format!("{base_url}/repos/{owner}/{repo}/issues/{number}/comments");
            let resp = client.post(&url).json(&json!({ "body": body })).send().await?;
            let status = resp.status();
            let data: Value = resp.json().await.unwrap_or_else(|_| json!({}));
            if !status.is_success() {
                return Err(anyhow!(
                    "Failed to comment on #{number} in `{owner}/{repo}` (HTTP {}): {}",
                    status.as_u16(),
                    data
                ));
            }
            let html_url = data["html_url"].as_str().unwrap_or("");
            Ok(ToolResult::ok(format!(
                "Posted comment on **#{number}** in `{owner}/{repo}`: {html_url}"
            )))
        }
        "create_pr" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("github_write(action='create_pr') requires `title`"))?;
            let head = args
                .get("head")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("github_write(action='create_pr') requires `head` branch"))?;
            let base_ref = args
                .get("base")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("main");
            let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("");
            let draft = args.get("draft").and_then(|v| v.as_bool()).unwrap_or(false);
            let url = format!("{base_url}/repos/{owner}/{repo}/pulls");
            let resp = client
                .post(&url)
                .json(&json!({
                    "title": title,
                    "head": head,
                    "base": base_ref,
                    "body": body,
                    "draft": draft
                }))
                .send()
                .await?;
            let status = resp.status();
            let data: Value = resp.json().await.unwrap_or_else(|_| json!({}));
            if !status.is_success() {
                return Err(anyhow!(
                    "Failed to create PR in `{owner}/{repo}` (HTTP {}): {}",
                    status.as_u16(),
                    data
                ));
            }
            let number = data["number"].as_u64().unwrap_or(0);
            let html_url = data["html_url"].as_str().unwrap_or("");
            Ok(ToolResult::ok(format!(
                "Created pull request **#{number}** in `{owner}/{repo}`: {html_url}"
            )))
        }
        "close_issue" | "reopen_issue" => {
            let number = args
                .get("number")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| anyhow!("github_write(action='{action}') requires `number`"))?;
            let new_state = if action == "reopen_issue" {
                "open"
            } else {
                args.get("state").and_then(|v| v.as_str()).unwrap_or("closed")
            };
            let url = format!("{base_url}/repos/{owner}/{repo}/issues/{number}");
            let resp = client
                .patch(&url)
                .json(&json!({ "state": new_state }))
                .send()
                .await?;
            let status = resp.status();
            if !status.is_success() {
                return Err(anyhow!(
                    "Failed to update state of #{number} in `{owner}/{repo}` (HTTP {})",
                    status.as_u16()
                ));
            }
            Ok(ToolResult::ok(format!(
                "Updated issue **#{number}** in `{owner}/{repo}` to state `{new_state}`."
            )))
        }
        other => Err(anyhow!(
            "Unknown github_write action `{other}`. Valid actions: create_issue, comment, create_pr, close_issue."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_slug_parses_shorthand_https_and_ssh() {
        assert_eq!(
            parse_repo_slug("octocat/blazer"),
            Some(("octocat".into(), "blazer".into()))
        );
        assert_eq!(
            parse_repo_slug("https://github.com/espressif/esp-idf/issues/123"),
            Some(("espressif".into(), "esp-idf".into()))
        );
        assert_eq!(
            parse_repo_slug("git@github.com:octocat/blazer.git"),
            Some(("octocat".into(), "blazer".into()))
        );
    }

    #[tokio::test]
    async fn github_read_and_write_roundtrip_over_http() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");

                let (status, body) = if first_line.starts_with("GET /repos/octocat/blazer ") {
                    (
                        "200 OK",
                        r#"{"full_name":"octocat/blazer","description":"Blazer AI coding agent","default_branch":"main","stargazers_count":42,"forks_count":3,"open_issues_count":2,"language":"Rust","html_url":"https://github.com/octocat/blazer"}"#,
                    )
                } else if first_line.starts_with("GET /repos/octocat/blazer/contents/README.md") {
                    (
                        "200 OK",
                        r#"{"type":"file","name":"README.md","size":16,"content":"IyBCbGF6ZXIgQWdlbnQK"}"#,
                    )
                } else if first_line.starts_with("POST /repos/octocat/blazer/issues ") {
                    (
                        "201 Created",
                        r#"{"number":77,"html_url":"https://github.com/octocat/blazer/issues/77"}"#,
                    )
                } else {
                    ("404 Not Found", r#"{"message":"Not Found"}"#)
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let base_url = format!("http://{addr}");

        // 1. repo info
        let repo_res = github_read_with(
            &json!({"action": "repo", "repo": "octocat/blazer"}),
            None,
            &base_url,
            Some("ghp_test"),
        )
        .await
        .unwrap();
        assert!(repo_res.output.contains("octocat/blazer"));
        assert!(repo_res.output.contains("Blazer AI coding agent"));

        // 2. file content (base64 decoded)
        let file_res = github_read_with(
            &json!({"action": "file", "repo": "octocat/blazer", "path": "README.md"}),
            None,
            &base_url,
            Some("ghp_test"),
        )
        .await
        .unwrap();
        assert!(file_res.output.contains("# Blazer Agent"));

        // 3. traversal in file path is rejected before hitting HTTP
        let bad_path = github_read_with(
            &json!({"action": "file", "repo": "octocat/blazer", "path": "../secret"}),
            None,
            &base_url,
            Some("ghp_test"),
        )
        .await;
        assert!(bad_path.is_err());

        // 4. create_issue
        let issue_res = github_write_with(
            &json!({
                "action": "create_issue",
                "repo": "octocat/blazer",
                "title": "Test native connector",
                "body": "Body"
            }),
            None,
            &base_url,
            Some("ghp_test"),
        )
        .await
        .unwrap();
        assert!(issue_res.output.contains("#77"));

        server.abort();
    }

    #[tokio::test]
    #[ignore]
    async fn live_github_read_on_the_blazer_repo() {
        let cwd = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_res = github_read(&json!({"action": "repo"}), Some(cwd))
            .await
            .expect("live github_read(action='repo') failed");
        println!("LIVE REPO:\n{}", repo_res.output);
        assert!(repo_res.output.contains("octocat/blazer"));

        let file_res = github_read(
            &json!({"action": "file", "path": "Cargo.toml", "max_chars": 400}),
            Some(cwd),
        )
        .await
        .expect("live github_read(action='file') failed");
        println!("LIVE FILE:\n{}", file_res.output);
        assert!(file_res.output.contains("[workspace]"));
    }

    /// The store is where Blazer keeps credentials, and a `github` entry under
    /// a namespace is what `/key github` and a hand-written file both produce.
    /// The connector used to look for a bare `"github"` at the root of
    /// `auth.json`, a shape the store never writes, so a filed token was
    /// invisible and every call failed as if there were none.
    #[test]
    fn the_token_comes_from_the_credential_store() {
        let _guard = crate::test_env::lock();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        // SAFETY: the tests that touch the process environment share a lock.
        unsafe {
            std::env::set_var("BLAZER_AUTH_FILE", &path);
            for env_key in ["GITHUB_TOKEN", "GH_TOKEN", "BLAZER_GITHUB_TOKEN"] {
                std::env::remove_var(env_key);
            }
        }

        let mut store = blazer_common::auth::AuthStore::default();
        store.set_api_key(
            blazer_common::auth::CONNECTORS_NAMESPACE,
            "github",
            "ghp-in-the-store",
        );
        store.save().unwrap();

        let resolved = resolve_github_token();

        // SAFETY: the tests that touch the process environment share a lock.
        unsafe {
            std::env::remove_var("BLAZER_AUTH_FILE");
        }
        assert_eq!(
            resolved.as_deref(),
            Some("ghp-in-the-store"),
            "a token filed in the credential store must be found"
        );
    }
}

/// What this connector teaches the model when it is on.
pub const GUIDE: &str = include_str!("guide.md");

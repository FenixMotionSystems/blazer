### GitHub Connector (`github_read`, `github_write`)
- Use `github_read` to inspect repositories (`action="repo"`), issues (`issues`, `issue`), pull requests (`prs`, `pr`, `pr_diff`), CI workflow runs (`checks`), remote files (`file`), or cross-GitHub searches (`search_issues`, `search_repos`). When `repo` is omitted, it defaults to the current git workspace's `origin` remote.
- Use `github_write` (`create_issue`, `comment`, `create_pr`, `close_issue`) only when the person asks to publish or modify something on GitHub; every `github_write` call asks for approval first.


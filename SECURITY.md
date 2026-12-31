# Security

## Reporting a vulnerability

Use **Report a vulnerability** in the Security tab of this repository. It is
private. Do not open a public issue.

Say which part is affected, how to reproduce it and what somebody could do with
it. Leave out real keys and personal data. This is a one-person project: there
is no guaranteed response time and no bounty.

Only the latest version of `main` gets fixes.

## What to know before you install it

- Blazer runs commands and edits files that a model asks for. What it may do and
  when it asks is in [docs/permissions.md](docs/permissions.md).
- The first visitor of a new server creates the admin account. Do it before
  opening the port to a network.
- Do not publish the server to the internet without HTTPS in front.
- Keys live in `~/.blazer/auth.json` or in environment variables, never in the
  repository.

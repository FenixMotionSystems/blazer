# Install, update and uninstall

Blazer is two things you install separately:

| What | How you get it | This page |
|---|---|---|
| **`blazer`**, the terminal UI | a prebuilt binary from the releases page, or from source | everything below |
| **`blazer-server`**, the web app behind it | Docker (`deploy/server/`) or from source | [The server](#the-server) |

If you want to work on Blazer itself rather than use it, the
[README](../README.md#quickstart) and [`QUICKSTART.md`](QUICKSTART.md) build
everything with `cargo`. This page is for installing something that runs.

Releases are **drafts** until a person publishes them. A version with a suffix,
like `v0.1.0-beta.1`, is a beta. The installers take the newest finished
version; while there is none, they take the newest beta and say so. An installer
that says *there is no release yet* usually means *nothing has been published
yet*, not that the network is broken.

Downloading a release needs no token. `BLAZER_GITHUB_TOKEN` is only for a
private fork that publishes its own.

## Install the terminal UI

### Linux and macOS

```bash
curl -fsSL https://raw.githubusercontent.com/FenixMotionSystems/blazer/main/install.sh | sh
```

Or from a clone:

```bash
git clone <this-repo> blazer && cd blazer
sh install.sh
```

The script:

- reads the newest **published** release (or `BLAZER_VERSION`, if you set one);
- downloads the asset that matches the machine: `blazer-linux-x86_64` or
  `blazer-windows-x86_64.exe` today, and `blazer-darwin-x86_64` /
  `blazer-darwin-aarch64` once the macOS job is switched on. A release that
  does not carry your machine's file installs nothing and says so: there is no
  Linux ARM64 binary yet — the release workflow builds the Linux one for
  `x86_64` only — so an `aarch64` box builds from source with
  `sh install.sh` in a clone;
- checks it against the `SHA256SUMS` the release ships and **installs nothing**
  if the hash does not match or the file is missing;
- runs it once before putting it in place: if it cannot start on your machine it
  installs nothing, keeps the version you had, and says what is missing and how
  to get it;
- puts it in `~/.local/bin/blazer`, executable, by writing beside it and
  renaming — never over a file that is being executed;
- tells you if `~/.local/bin` is not in your `PATH`, with the line to add, or if
  another Blazer comes before it and would open instead. It never deletes that
  one.

It never runs `sudo` and writes nowhere else except a temporary directory.

macOS binaries are prepared in the release workflow but not built yet: there is
no Mac runner. Until there is, build from source on a Mac.

### Windows

In PowerShell:

```powershell
irm https://raw.githubusercontent.com/FenixMotionSystems/blazer/main/install.ps1 | iex
```

Or from a clone:

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
```

Same steps as the shell script, with two differences: it installs `blazer.exe`
in `%LOCALAPPDATA%\Programs\Blazer`, and it adds that folder to your **user**
`PATH`, in front, if it is not there, so `blazer` works as soon as it ends. Set
`BLAZER_NO_MODIFY_PATH=1` first if you would rather do that part yourself. It
never asks for administrator rights.

### Options

Both scripts read the same environment variables. Nothing here is required.

| Variable | Default | What it does |
|---|---|---|
| `BLAZER_VERSION` | the latest release | tag to install, e.g. `v0.1.0` |
| `BLAZER_REPO` | `FenixMotionSystems/blazer` | where the releases live (a fork or a mirror). `blazer update` reads this same name |
| `BLAZER_INSTALL_DIR` | `~/.local/bin` (`%LOCALAPPDATA%\Programs\Blazer` on Windows) | where the binary goes |
| `BLAZER_NO_MODIFY_PATH` | unset | Windows only: with any value, the script leaves `PATH` alone and only warns |
| `BLAZER_LANG` | the system's language | `es` or `en`: the language of the messages |
| `BLAZER_API_BASE` | `https://api.github.com` | release metadata; only for mirrors and the tests |
| `BLAZER_RELEASE_BASE` | `https://github.com/<repo>/releases/download` | where the assets are; only for mirrors and the tests |
| `BLAZER_GITHUB_TOKEN` | unset | a GitHub token, only for a private repository: without one GitHub answers 404 and the script cannot tell that from "no release yet" |

`blazer update` reads `BLAZER_REPO` too, so a fork sets one variable and both
the installer and the updater use it. `BLAZER_UPDATE_REPO` is the name the
updater read before this; it is still honoured, and `BLAZER_REPO` wins when both
are set.
Every other variable Blazer reads is in [`environment.md`](environment.md).

### Check the download yourself

Every release carries a `SHA256SUMS` file next to the binaries:

```bash
sha256sum -c SHA256SUMS --ignore-missing    # Linux
shasum -a 256 -c SHA256SUMS                 # macOS
Get-FileHash -Algorithm SHA256 .\blazer-windows-x86_64.exe   # Windows
```

`blazer update`, `install.sh` and `install.ps1` read that same file. The
release workflow's asset names and that manifest are a contract kept honest by
a test in `crates/blazer-client/src/update.rs`.

### About the Linux binary

It needs glibc 2.35 or newer: Ubuntu 22.04, Debian 12 and anything later. It also
needs four libraries that a desktop already has and a bare server may not. The
installer tells you which ones are missing. By hand, on Debian and Ubuntu:

```bash
sudo apt install libasound2 libgbm1 libwayland-client0 libxcb1
```

(In Ubuntu 24.04 and Debian 13 the first one is called `libasound2t64`.)

### Building the terminal UI on Linux

`cargo build --release -p blazer-client` needs the headers of the microphone and
screen-capture libraries. On Debian 12, Ubuntu 24.04 or newer:

```bash
sudo apt install build-essential pkg-config libclang-dev libasound2-dev \
  libwayland-dev libpipewire-0.3-dev libgbm-dev libegl-dev
```

Other distributions have the same libraries under their own names. Ubuntu 22.04
runs the binary but cannot build it: its PipeWire is too old.

Without ALSA's headers, `cargo build --no-default-features -p blazer-client`
still builds everything except the microphone, and its footer says so. The
server needs none of this.

### What it looks for at runtime

The binary installs alone; it uses these if the machine has them, and says so
when one is missing.

| What | For | Without it |
|---|---|---|
| `bwrap` (bubblewrap), Linux | the jail that `auto` runs shell commands in: your folder writable, the home read-only, the credential stores hidden, your other processes out of reach when the machine allows a PID namespace | `auto` works and runs commands unsandboxed; the session says it once and `/status` keeps it visible. Install it with `apt install bubblewrap`, `dnf install bubblewrap` or `pacman -S bubblewrap`. Inside a container, user namespaces have to be allowed, or the jail will not come up and `auto` says so |
| a Chromium-based browser | `/tools browser` | the browser tools have nothing to open; every other tool works |
| `speech` (speech.cpp) and a Parakeet GGUF, under `$BLAZER_HOME/dictation/` or wherever `[dictation]` says | `Ctrl+Space`, `/dictation` | the dictation says which file is missing and starts nothing; every other key works. `blazer doctor` lists the same four pieces |
| an X11 or Wayland session | `/tools computer-use` | the computer-use tools have no screen to look at |

The jail comes up by itself in `auto` when `bwrap` is there; the browser and
computer-use tools do not: they are switched on per session. See
[`permissions.md`](permissions.md) and
[`guides/power-users/browser-drivers.md`](guides/power-users/browser-drivers.md).

## Update

```bash
blazer update --check   # is there something newer?
blazer update           # install it
```

`blazer update` reads the newest published release, downloads the asset named
after this platform, compares it with `SHA256SUMS`, and replaces the binary it
is running from — by rename, so a Blazer that is open does not see a corrupted
file. Close and reopen it to use the new one. If the release carries no
manifest, nothing is installed: a download nobody can vouch for is not worth
the convenience.

Running `install.sh` / `install.ps1` again does the same thing and is safe on
both: the new file is staged beside the old one and renamed over it, so a run
that dies halfway leaves the binary that worked. On Windows the last step is the
one the system refuses — a program that is running cannot be renamed over — so
close Blazer first; the old `blazer.exe` is left whole and the installer says
how to finish.

Only what is **published** is visible: a draft does not exist as far as `update`
is concerned. A beta is offered newer betas and the finished version when it
comes; a finished version is never offered a beta.

## When something fails

```bash
blazer report
```

It prints, and saves under `~/.blazer/reports/`, one file to attach to an issue:
the build, the system, the processor, the terminal, and a table of the failures
this machine has seen, each once with a counter. Starts that never reached the
first screen are in it too, with the step where they stopped.

It is built from a fixed list of facts, not by cleaning the log, so it has no
keys, paths, names, addresses, messages or conversations. It sends nothing.

It covers the terminal interface. Agents without a screen and the server are not
counted yet.

## Uninstall

```bash
rm ~/.local/bin/blazer
```

```powershell
Remove-Item "$env:LOCALAPPDATA\Programs\Blazer" -Recurse
```

On Windows, take that folder out of your `PATH` too: *Edit environment variables
for your account*, in the Start menu. Nothing else is installed: no service, no
shell hook.

What is **left behind**, on purpose, because it is your work and not the
program:

| Where | What |
|---|---|
| `~/.blazer/` (or `$BLAZER_HOME`) | `client.toml`, the credential store, the provider catalog, sessions, memory and the agent profiles |
| `.blazer/` inside a project | that project's `permissions.json`, `providers.json` and its agents |
| where the server keeps its data | see [The server](#the-server) |

Delete those folders only if you mean to delete the conversations, keys and
memory inside them.

## The server

The web app is served by `blazer-server`. Two ways to run it:

### From source

```bash
cp examples/server.example.toml blazer-server.toml   # point [providers.*] at your model
cd web && bun install && bun run build && cd ..
cargo build --release -p blazer-server
./target/release/blazer-server                       # → http://localhost:8080
```

Secrets come from `api_key_env` or `~/.blazer/auth.json`, never from the file.
`examples/server.example.toml`, `examples/client.example.toml` and the
`examples/*.example.json` files are the commented starting points; copy them and
edit, do not edit them in place.

### With Docker

`deploy/server/` is the production example: a `docker-compose.yml` for the
server, the runner sidecar and a snippet runner, plus `.env.example`.

Needs Docker 28 or later. The images are not published anywhere: build them
first, from the root of the repository.

```bash
docker build -f deploy/Dockerfile.blazer-server  -t blazer/blazer-server:latest  .
docker build -f deploy/Dockerfile.blazer-runner  -t blazer/blazer-runner:latest  .
docker build -f deploy/Dockerfile.blazer-browser -t blazer/blazer-browser:latest .

cd deploy/server
cp .env.example .env.local        # fill BLAZER_RUNNER_TOKEN: openssl rand -hex 32
sudo mkdir -p /opt/blazer/config
sudo cp blazer-server.toml /opt/blazer/config/   # edit it: your model
# create the volumes and the network compose declares external, once:
docker volume create blazer_blazer-sessions
docker volume create blazer_blazer-shadow-git
docker volume create blazer_blazer-worktrees
docker volume create blazer_blazer-home
docker volume create blazer-workspaces
docker network create blazer-net
docker compose --env-file .env.local up -d
```

Then open `http://localhost:8181` on that machine and create the admin account
before anything else can reach the port.

- The real `blazer-server.toml` is **not** in this repository: the compose file
  mounts it read-only from `/opt/blazer/config` on the host, and the copy in
  `deploy/server/` is only a placeholder example.
- The compose file declares its volumes `external`, so they keep their names
  wherever you run it from, and a restart or an image update never deletes the
  sessions, workspaces or the coder's git repos.
- The health endpoint is `GET /health`; the container listens on `127.0.0.1:8181`
  by default, meant to sit behind a reverse proxy.

`deploy/README.md` covers building the images, and `deploy/server/README.md` the
full production setup: volumes, provider configuration, secrets and backup.

## Troubleshooting

| What you see | What it means |
|---|---|
| a 404 from the releases API (`I could not read the releases…` in `install.sh`, `todavía no tiene releases publicadas` in `blazer update`) | nothing is published: the release is still a draft |
| `sha256 mismatch … Nothing was installed` | the download is not the published file. Try again; do not force it |
| `the release vX has no blazer-<os>-<arch>` | that platform was not built for that release (macOS today) |
| `blazer: command not found` after installing | the install folder is not in `PATH`; on Linux the script printed the line to add, on Windows open a new terminal |
| `failed to run custom build command` on an old distribution | glibc too old for the prebuilt binary; build from source |

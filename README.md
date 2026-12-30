<p align="center">
  <img src="docs/img/orrerix-logo.png" alt="Orrerix" width="400">
</p>

# Orrerix

**A native terminal multiplexer for AI coding agents.**

Run Claude Code, Copilot CLI, Codex and other agent CLIs side by side, each in a
pane you can read, type into and restore. Split the window, name the panes, group
them in project tabs, and pick up exactly where you left off after a restart.

[![CI](https://github.com/willem445/orrerix/actions/workflows/ci.yml/badge.svg)](https://github.com/willem445/orrerix/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/docs-github%20pages-blue)](https://willem445.github.io/orrerix/)

![An orrerix window: agent panes in a split grid, with the git view and file explorer docked on the right](docs/img/sample.jpg)

It started as a terminal. I tried every multiplexer I could find and each one
had a quirk I couldn't live with, so I built the one I wanted — a native desktop
terminal for Windows, macOS and Linux with instant matrix splits, nameable panes,
project tabs and session restore — and kept building. Today it is everything I
need in one window: terminals, SSH, git, a file explorer and editor, and the
agents themselves. It has replaced VS Code for me.

Every prompt goes *into a pane you can read*, so you can steer any agent
mid-task by just typing, or take the keyboard entirely. Orrerix does not run
agents for you and does not merge anything: your agent CLI does the work, and
the merge button stays yours.

The name comes from the **orrery**: a desk-sized geared model of the solar
system where every planet and moon runs its own track at its own period, like the
Whipple Museum's [Grand Orrery](https://www.whipplemuseum.cam.ac.uk/explore-whipple-collections/astronomy/grand-orrery). That is the product: agents each working
their own track in their own pane.

## Quickstart

```sh
npx orrerix            # Node 18+, any platform — downloads and launches
npm install -g orrerix # …or install it and just run `orrerix`
```

Then, in the app: open a pane → **Agent** → pick a folder, an agent CLI and a
model. You'll need an agent CLI such as `claude` or `copilot` on `PATH`, and an
authenticated `gh` for the issue/PR view. Full walkthrough in [Getting started](https://willem445.github.io/orrerix/getting-started).

<details>
<summary>Other install paths — Windows / macOS / Linux one-liners, release assets, betas, upgrading from Loomux</summary>

**Windows**

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/willem445/orrerix/main/install.ps1 | iex"
```

**macOS / Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/willem445/orrerix/main/install.sh | sh
```

Or grab an installer from the
[latest release](https://github.com/willem445/orrerix/releases/latest) (`.exe`/`.msi`,
`.dmg`, `.AppImage`/`.deb`/`.rpm`).

`npx orrerix` and both one-liners always resolve the latest **stable**
release — beta/RC builds are published as GitHub prereleases only, so grab those
from [the releases page](https://github.com/willem445/orrerix/releases) directly.

Builds are unsigned for now — on macOS, if the app is reported as damaged, run
`xattr -cr /Applications/Orrerix.app` (the install script does this for you).

**Coming from Loomux?** Orrerix installs beside your old Loomux app rather than
over it, and `loomux-desktop` is off npm with no shim. The uninstall commands and
what carries over are in
[Getting started → Upgrading from Loomux](https://willem445.github.io/orrerix/getting-started#upgrading-from-loomux).

</details>

## One board per repository, if you want it

Tick **Orrerix tools** on an agent pane and that agent gets a task board, a
decision inbox and your to-do list over MCP. Every pane in the same repository —
worktrees included — shows the same board, and it is stored on disk. The agent
can put a question to you and carry on; you answer in the pane's **Decisions**
panel. The box is off by default. The agent is still one agent in one pane, with
no workers behind it: for delegation, use your CLI's own subagents. See
[Orrerix tools](https://willem445.github.io/orrerix/features/orrerix-tools).

## Why orrerix over…

- **tmux / zellij / [herdr](https://github.com/ogulcancelik/herdr)** — they
  multiplex your terminals; orrerix is built for agent CLIs: it knows when a pane
  needs you, restores agent sessions, and shows what each prompt costs.
- **IDE-shaped agent platforms** — orrerix is still a terminal: lightweight,
  native, and it opens *your* editor instead of embedding one.
- **Unattended fleets you can't see** — every agent here works in a pane you can
  read and interrupt mid-task, and the merge button stays human.

## What else is in the box

- **Agent-aware panes** — alert chips when a CLI needs you, an Agents tab that
  lists every pane and its state, and a session browser that restores Claude
  Code / Copilot CLI sessions straight back into a pane.
- **Restart it and pick up exactly where you left off** — tabs, splits and
  resumable agent sessions come back, with the conversation history. Crash logs
  and startup breadcrumbs ship in every build.
- **A prompt-cache age chip and a prompt cost estimate** — see whether an agent's
  cache is still warm before you send, and what the next prompt will cost.
- **Channels between panes** — connect two agent panes so one can send to the
  other.
- **A real terminal underneath** — WezTerm's PTY layer and xterm.js, so escape
  sequences, colors and wide characters render like a native terminal. Panes
  never resize for a UI feature.
- **SSH panes** — a remote shell, or an agent CLI on a remote host, over your own
  ssh client.
- **Git, issues, files, to-do, voice** — a git view, GitHub issues, a file
  editor, a file explorer, a to-do pane and push-to-talk voice prompts, each one
  keystroke away. Float them over the terminal, or **dock** up to three of them
  beside it (left, right, bottom) with a draggable divider.

## Documentation

**User docs → <https://willem445.github.io/orrerix/>**

- [Getting started](https://willem445.github.io/orrerix/getting-started) — install, first launch, first agent pane
- [Core concepts](https://willem445.github.io/orrerix/core-concepts) — pane kinds, the split grid, the shortcut table
- [Orrerix tools](https://willem445.github.io/orrerix/features/orrerix-tools) — the per-repository task board and decision inbox
- [Troubleshooting](https://willem445.github.io/orrerix/troubleshooting) — whisper DLLs, `gh` auth, mic permission, disk

The site is built from Markdown under [`docs/`](docs/) and published on each
release by [`.github/workflows/docs.yml`](.github/workflows/docs.yml).

## Develop

Rust + [Tauri 2](https://tauri.app) + [`portable-pty`](https://crates.io/crates/portable-pty)
on the back end; [xterm.js](https://xtermjs.org) + vanilla TypeScript + Vite on the
front end, no UI framework.

```sh
npm install          # once
npm run tauri dev    # develop (hot-reloads the UI)
npm run tauri build  # produce a distributable app / installer
npm test             # frontend unit tests (Node's built-in runner)
```

Backend checks (what CI gates on) run from the repo root: `cargo check --locked
--workspace` and `cargo test --locked --workspace`.

- **[`CLAUDE.md`](CLAUDE.md)** — hard constraints and code conventions. Read it
  before changing code.
- **[`docs/design/architecture.md`](docs/design/architecture.md)** — the source tree,
  module by module, and the extension seams.
- **[`docs/design/`](docs/design/)** — per-feature design notes: *why* each subsystem
  is built the way it is.
- **E2E** (experimental, `e2e-windows` CI job) — Playwright over CDP against the
  real WebView2 webview: [`docs/design/e2e-testing.md`](docs/design/e2e-testing.md).
- `ORRERIX_DATA_DIR` redirects the **entire** app-data root to an absolute path,
  for a fully isolated second profile (the E2E harness uses it). Without it the
  root is `<platform data dir>/orrerix`. A repo's committed config lives in
  `.orrerix/` (`lessons.md`; older `workflow.yml` files are ignored).
- **The Loomux → Orrerix rename** — the one-time data-dir move, the `LOOMUX_*`
  env-var and `.loomux/` config fallbacks, the protocol strings agents match on
  (one spelling emitted, every spelling accepted), and the npm/app/asset
  identities are each specified in their own note:
  [`rebrand-filesystem.md`](docs/design/rebrand-filesystem.md),
  [`rebrand-protocol.md`](docs/design/rebrand-protocol.md),
  [`rebrand-external.md`](docs/design/rebrand-external.md).

The Windows installer ships one prebuilt, MIT-licensed runtime — a modern ConPTY
host (`conpty.dll` + `OpenConsole.exe`, committed in
`src-tauri/resources/conhost/`) for clean terminal resize; see
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md). Voice input's whisper.cpp
runtime is **not** shipped — it's an opt-in download.

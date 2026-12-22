---
title: Home
layout: default
nav_order: 1
---

<p align="center">
  <img src="{{ site.baseurl }}/img/orrerix-logo.png" alt="Orrerix" width="400">
</p>

# Orrerix documentation
{: .no_toc }

A native terminal multiplexer for AI coding agents.
{: .fs-6 .fw-300 }

Run Claude Code, Copilot CLI, Codex and other agent CLIs side by side, each in a
pane you can read, type into and restore. Split the window, name the panes, group
them in project tabs, and pick up exactly where you left off after a restart.

[Get started](getting-started.html){: .btn .btn-primary .fs-5 .mb-4 .mb-md-0 .mr-2 }
[Download the latest release](https://github.com/willem445/orrerix/releases/latest){: .btn .fs-5 .mb-4 .mb-md-0 }

---

The name comes from the **orrery**: a desk-sized geared model of the solar
system where every planet and moon runs its own track at its own period, and the
whole model stays in phase because one mechanism drives all of it — like the
Whipple Museum's [Grand Orrery](https://www.whipplemuseum.cam.ac.uk/explore-whipple-collections/astronomy/grand-orrery), George Adams, London, c. 1750. Here it is
a matrix of terminal panes, each carrying an agent (or just a shell).

Orrerix gives you Windows Terminal–class smoothness with the multiplexing
features it lacks: instant matrix splits, nameable panes, a native session
browser that restores Claude Code, GitHub Copilot CLI, and OpenCode sessions
straight into a pane, and an optional per-repository task board and decision
inbox for a single agent.

![An orrerix window with several agent panes]({{ site.baseurl }}/img/sample.jpg)

## What's here

- **[Getting started](getting-started.html)** — install, first launch, first agent pane.
- **[Core concepts](core-concepts.html)** — panes, the split grid, and the full
  keyboard-shortcut table.
- **[Orrerix tools](features/orrerix-tools.html)** — the optional task board and
  decision inbox an agent pane can use.
- **Feature pages** — [git view](features/git-view.html),
  [GitHub issues view](features/github-issues.html),
  [voice prompts](features/voice-prompts.html),
  the [session browser & editor launch](features/session-browser.html), the
  [side dock](features/side-dock.html), and the
  [to-do pane](features/todo-pane.html).
- **[Troubleshooting](troubleshooting.html)** — the classics: whisper DLLs, `gh`
  auth, mic permission, disk.

## For contributors

This site is the **user** guide. If you want to build on orrerix, the developer
docs stay in the repository:

- [`README.md`](https://github.com/willem445/orrerix/blob/main/README.md) — the
  pitch, the stack, and the build/run commands.
- [`docs/design/architecture.md`](https://github.com/willem445/orrerix/blob/main/docs/design/architecture.md)
  — the source tree, module by module, and the extension seams.
- [`CLAUDE.md`](https://github.com/willem445/orrerix/blob/main/CLAUDE.md) — the
  hard constraints and code conventions for working in this codebase.
- [`docs/design/`](https://github.com/willem445/orrerix/tree/main/docs/design) —
  per-feature design notes (why things are built the way they are).

> This documentation describes only what ships on `main` today. Where a feature
> is still in flight, the page says so rather than describing something that
> isn't there yet.

# Installation & Troubleshooting

Wayfinder ships as a single native binary with no runtime, no daemon, and no external database.
This page covers platform requirements, installer flags, building from source, and common
troubleshooting steps.

## Platform support & Linux `glibc`

Prebuilt binaries are published for **macOS 11+** and **Linux**, on both `arm64` (`aarch64`) and
`x86_64`, and for **Windows 11 / Server 2022+** on `x86_64`. Windows on ARM is not supported yet.

| Platform | Architectures | Requirement |
|---|---|---|
| macOS | `arm64`, `x86_64` | macOS 11+ |
| Linux (v0.1.6+) | `arm64`, `x86_64` | **glibc 2.28+** (Ubuntu 20.04+, Debian 10+, RHEL 8+) |
| Linux (v0.1.5 and earlier) | `arm64`, `x86_64` | **glibc 2.39+** (built on newer runners) |
| Windows 11 / Server 2022+ | `x86_64` | None — no administrator rights required |
| Alpine (`musl`), older Linux | Any supported by Rust | Build from source with `cargo` |

### `version 'GLIBC_2.39' not found` on Linux

If you see a dynamic linker error mentioning `GLIBC_2.39`, you are either running v0.1.5 or
earlier, or your distribution predates `glibc 2.28`. Upgrade to v0.1.6+ (`wayfinder --upgrade` or
re-run the installer), or build from source on that machine. Note that v0.1.5 and v0.1.6
both print `wayfinder 0.1.4`, because their version carriers were not bumped, so
`--version` cannot distinguish those builds; re-run the installer and check
`wayfinder --version` to confirm you are on v0.1.7 or later.

## Installation options

### Python installer (`uv` / `pip`)

```bash
uv tool install wayfinder-memory     # isolated, placed on your PATH
pip install wayfinder-memory         # into the current Python environment
```

Both commands install the same prebuilt native binary—the Python package is a distribution
wrapper, not a Python SDK. Both work unchanged on Windows: the wheel ships `wayfinder.exe`
there, and the console script launches it.

### Shell installer

```bash
curl -fsSL https://raw.githubusercontent.com/zaterka/wayfinder/main/scripts/install.sh | bash
```

The script downloads the release archive for your OS and architecture, verifies its SHA-256
checksum against the published `.sha256` file, and installs into `~/.local/bin`.

Environment variables recognized by `install.sh`:

| Variable | Default | Purpose |
|---|---|---|
| `WAYFINDER_REPO` | `zaterka/wayfinder` | GitHub repository to download from |
| `WAYFINDER_VERSION` | latest release | Pin a specific release tag (e.g. `WAYFINDER_VERSION=v0.1.7`) |
| `WAYFINDER_INSTALL_DIR` | `~/.local/bin` | Target directory for the installed binary |
| `WAYFINDER_BASE_URL` | GitHub Releases URL | Override the release host for mirrors or air-gapped tests |

If `~/.local/bin` is not on your `PATH`, add it to your shell profile:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

### PowerShell installer (Windows)

```powershell
irm https://raw.githubusercontent.com/zaterka/wayfinder/main/scripts/install.ps1 | iex
```

The script downloads `wayfinder-windows-x86_64.tar.gz`, verifies its SHA-256 checksum against the
published `.sha256` file, and installs into `%USERPROFILE%\.local\bin`, adding that directory to
the *user* `PATH` when absent. No administrator rights are required; open a new terminal for the
`PATH` change to take effect.

Environment variables recognized by `install.ps1` (same names and precedence as `install.sh`):

| Variable | Default | Purpose |
|---|---|---|
| `WAYFINDER_REPO` | `zaterka/wayfinder` | GitHub repository to download from |
| `WAYFINDER_VERSION` | latest release | Pin a specific release tag (e.g. `WAYFINDER_VERSION=v0.1.7`) |
| `WAYFINDER_INSTALL_DIR` | `%USERPROFILE%\.local\bin` | Target directory for the installed binary |
| `WAYFINDER_BASE_URL` | GitHub Releases URL | Override the release host for mirrors or air-gapped tests |

### Building from source

Requires **Rust 1.89+** (`cargo`). SQLite is bundled at compile time, so no system database
libraries are needed:

```bash
cargo install --git https://github.com/zaterka/wayfinder wayfinder
```

## Upgrading & update checks

Upgrade an existing installation in place (with SHA-256 checksum verification):

```bash
wayfinder --upgrade
```

Wayfinder checks for a newer release at most once per day, caches the result under
`~/.cache/wayfinder/`, and prints a single notice line when an update is available. To disable
the check (for example in CI or air-gapped environments):

```bash
export WAYFINDER_NO_UPDATE_CHECK=1
```

## Windows

### Installing and upgrading

`uv tool install wayfinder-memory` and `pip install wayfinder-memory` work unchanged (in a venv
or with `--user`), as does the PowerShell installer above, and `wayfinder --upgrade` replaces a
user-installed `wayfinder.exe` in place. The upgrade stages the downloaded image first, renames
the running binary aside as `wayfinder.old`, and renames the staged one into place, retrying
briefly when a transient file lock — a Defender scan, an editor, or an indexer holding a handle —
makes a rename fail. If the replacement fails, the previous binary is restored; a stale
`wayfinder.old` or `wayfinder.new` is removed on the next CLI run.

### Administrator rights

Nothing writes outside the user profile and the repository, so none of the paths above needs an
elevated prompt. Administrator rights are needed only for machine-wide installs (for example into
`C:\Program Files`), editing the machine `PATH`, `pip install` into a machine-wide Python under
`C:\Program Files` without `--user`, or building from source with the default `msvc` toolchain
(the VS Build Tools C++ workload installs machine-wide). A user-space alternative for building
from source is the `x86_64-pc-windows-gnu` target with a user-space mingw-w64 and
`-C target-feature=+crt-static`.

### SmartScreen and organisation policy

An archive downloaded through a browser carries Mark-of-the-Web, and the extracted
`wayfinder.exe` may raise a SmartScreen prompt; the scripted install paths (`install.ps1`,
`--upgrade`) do not set Mark-of-the-Web, so they do not prompt. Organisational WDAC/AppLocker or
Defender policies can block an unsigned binary outright — that is IT policy, not a Windows
privilege question. Code signing is not yet available.

### Cross-platform pools

A pool works across Windows and macOS/Linux: anchor digests fold line endings, so a repository
checked out with `core.autocrlf=true` still verifies, and anchor paths are stored POSIX-separated
and root-relative whenever they point inside the pool, so `--anchor src\limiter.rs` is accepted
and normalized. An absolute anchor outside the pool root is deliberately kept absolute, so
verification can report it. A pool written on Windows and cloned on Linux — or the reverse —
reports anchors `fresh`.

One expected wrinkle when a pool meets a release that carries the Windows fixes: the frontmatter
quoting and anchor-separator normalization may re-render an existing page's frontmatter or
`path:` subject once, which changes its `rev`. That is a one-time normalization, not drift — save
over the page once and the `rev` stays put.

## Troubleshooting

### Corrupt or out-of-sync SQLite index

The Markdown files in `.wayfinder/memory/<id>.md` are the sole source of truth;
`.wayfinder/index.db` is a derived SQLite database (FTS5 + graph edges). If the index is ever
corrupted or out of sync with the working tree:

```bash
wayfinder reindex
```

Or delete `.wayfinder/index.db` directly—Wayfinder rebuilds it automatically on the next read
or search.

### Revision mismatch (`--expected-rev`) when saving

When two agents race to update the same page, the second writer receives a revision mismatch
naming the current `rev` hash on disk. This is an intentional fence against lost updates: re-read
the page (`wayfinder read <id>`), merge the new findings, and save with the updated revision.

### Resolving `.wayfinder/` across git worktrees and subdirectories

Wayfinder resolves the pool root in this order:
1. `--root <path>` CLI flag
2. `WAYFINDER_ROOT` environment variable
3. Nearest ancestor directory containing `.wayfinder/` or `.git/`

Because `.git` resolution works across linked git worktrees, branches and worktrees share one
memory pool instead of forking it. If an agent runs from a directory outside the repository,
pass `--root` or set `WAYFINDER_ROOT`.

### Updating or removing harness configuration

`wayfinder install <harness>` merges its configuration idempotently:
- Existing MCP servers in `.mcp.json`, `.cursor/mcp.json`, `.vscode/mcp.json`,
  `.gemini/settings.json`, or `~/.codex/config.toml` are preserved.
- Instruction blocks in `CLAUDE.md`, `AGENTS.md`, `GEMINI.md`, `.cursor/rules/wayfinder.mdc`, or
  `.github/copilot-instructions.md` sit between markers so re-running `wayfinder install` updates
  the block in place without touching your own instructions.
- The MCP entry records the absolute path of the binary that ran the install — for a `uv`/`pip`
  install that is the `wayfinder` found on `PATH`, not the copy inside the tool's venv.
  `--command <PATH>` overrides what is recorded, and changing an entry that is already there needs
  `--force`.

### The harness cannot find or start the MCP server

A session without wayfinder tools is rarely a broken pool. Start with what is not a fault: there is
no daemon. The MCP server is a stdio child of the harness: the harness starts it when a session
begins and stops it when the session ends, so an empty process list in a new terminal is expected.
Four failures do happen:

The first cause is an entry that names a bare binary, which reports
`ENOENT: Executable not found in $PATH: "wayfinder"`. A harness resolves the entry's `command`
against its own process environment, not your interactive shell's, so an entry naming a bare
`wayfinder` works from a terminal and fails when the harness was launched from a GUI — the VS Code
extension host, the Dock, Spotlight — because `~/.local/bin` is added by a shell profile the
harness never reads. Compare the two:

```bash
claude mcp list
# wayfinder: wayfinder mcp - Connected

env -i HOME=$HOME PATH=/usr/bin:/bin:/usr/sbin:/sbin claude mcp list
# wayfinder: wayfinder mcp - Failed to connect
#   ENOENT: Executable not found in $PATH: "wayfinder"
```

`wayfinder install <harness>` now records the absolute path of the binary that ran it, so the entry
resolves in any launch context. An entry written by an older version is left alone and reported with
a note until you re-run the install with `--force`. `--command wayfinder` opts back into `PATH`
lookup.

A second cause is a committed `.mcp.json`: the absolute path is specific to one machine. For a
shared project config, either record `--command wayfinder` or install user-level with `--global`.
`--global` only moves the configuration where the harness has a user-level one (`claude`,
`cursor`, `gemini`); Copilot always writes the project's `.vscode/mcp.json` and Codex always
writes `~/.codex/config.toml`. The recorded command is executed directly by the harness, with no
shell expansion.

The third cause is approval. A `.mcp.json` server is approved per project: Claude Code keeps the
approval in `.claude/settings.local.json` under `enabledMcpjsonServers`, and that file is often
gitignored, so a fresh clone or a new worktree asks again even when the entry and the binary are
both fine.

The fourth cause is `no wayfinder pool here (…)`: the session started in a directory with no
`.wayfinder/` ancestor holding a pool. Run `wayfinder init` from that directory, or start the
session inside the repository, or set `WAYFINDER_ROOT`. The server now starts anyway and reports the
reason on every tool call instead of exiting, so the harness shows a readable cause rather than a
generic connection failure. A fresh clone or worktree needs `.wayfinder/` too — `.mcp.json` and
`CLAUDE.md` alone are not enough, and `.wayfinder/memory/` is the part to commit.


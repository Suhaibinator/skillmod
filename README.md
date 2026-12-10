# skillmod

Skillmod treats Agent Skills like dependencies. A skill lives in an ordinary
Git repository, is pinned to an immutable tag or commit, is fetched once into a
user cache (in the manner of Go modules), and is linked into the skill
directories that coding agents already read. A repository declares the skills
its team shares; each person can add personal skills on top without committing
them; and a user layer supplies personal skills in every repository.

The question Skillmod answers is: **for this repository and this agent, which
skills will the agent see, and where does each one come from?**

The authoritative format and behavior contract is
[`docs/design.md`](docs/design.md). The crate layout is described in
[`docs/architecture.md`](docs/architecture.md), and the desktop app's UX
specification is in [`docs/ux/spec.md`](docs/ux/spec.md).

> **Status: alpha.** Skillmod has been rewritten in Rust; the earlier Go
> implementation and its web UI are in the Git history.

## Components

Skillmod is a Rust workspace:

| Crate | What it is |
|---|---|
| `skillmod-store` | Manifests, checksums, version resolution, Git access, the snapshot cache, layer merging |
| `skillmod-project` | `SKILL.md` validation, the agent table, settings, projection and link ownership, the effective view |
| `skillmod-core` | The operations facade that both front ends call; there is one core method per command and app action |
| `skillmod-cli` | The `skillmod` command, a thin front end for scripting, CI and agents |
| `skillmod-app` | The Skillmod desktop app, a native [GPUI](https://www.gpui.rs) front end over the same core |

There is no Node.js dependency, HTTP server, daemon, or registry service.

## Build

Requirements: Rust 1.98.1 (pinned in `rust-toolchain.toml`; rustup installs it
on first use) and Git. On macOS, only the Xcode
Command Line Tools are needed: GPUI is built with its `runtime_shaders` feature,
so the offline Metal shader compiler (full Xcode) is not required.

On Linux, the desktop app also needs a C compiler, `pkg-config`, and three
development packages to build (Debian/Ubuntu names; the CLI needs none of
them):

```sh
sudo apt-get install libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
```

To run it, it also needs a Vulkan driver (`libvulkan1` and
`mesa-vulkan-drivers` or your GPU vendor's), `libfontconfig1` and a font,
and an X11 or Wayland session (`libwayland-client0` on Wayland). See
`docs/architecture.md` ("Linux") for why, and for what has and hasn't been
checked. Building the app on Windows is not supported yet.

```sh
cargo build --release -p skillmod-cli          # target/release/skillmod
cargo build --release -p skillmod-app          # target/release/skillmod-app
```

A plain `cargo build` or `cargo test` builds the default members only, which
leave out the GPUI app so CLI and library work stays fast. Use `--workspace`
to include it.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

The tests create real Git repositories with tags in temporary directories and
point `HOME`, `SKILLMODCACHE`, `SKILLMODCONFIG` and `SKILLMODSTATE` at them,
so they never touch your own configuration. The app tests drive GPUI windows
headlessly with `TestAppContext`.

GPUI is pinned to `gpui = "=0.2.2"` with `gpui-component = "=0.5.1"`. gpui
0.3.0 waits for a gpui-component release built on it; see
`docs/architecture.md` ("Toolchain and GPUI pin").

## Quick start

An exporting repository needs nothing special: any layout, no `skill.mod`.

```text
https://github.com/acme/tools
└── skills
    ├── review/SKILL.md      (name: review)
    └── lint/SKILL.md        (name: lint)
```

In the consuming repository:

```sh
skillmod init github.com/acme/product
skillmod get github.com/acme/tools@latest \
  --git https://github.com/acme/tools.git --skill review
skillmod sync
```

`skill.mod` is now:

```text
module github.com/acme/product
skillmod 1

repo github.com/acme/tools v1.2.0 from git "https://github.com/acme/tools.git"

map github.com/acme/tools "skills/review"
```

and `skill.sum` holds one checksum line for `github.com/acme/tools v1.2.0`.
Commit both. `sync` links `review` into the skill directories your enabled
agents read (for Claude Code and Codex, `.claude/skills/review` and
`.agents/skills/review`) and adds those links to `.git/info/exclude`.

A skill's name always comes from the `name` field of its `SKILL.md`; there are
no aliases, and Skillmod never rewrites upstream content. `--skill NAME`
selects by name from a scan of the snapshot; `--map DIR` (or
`skillmod map <repo> <dir>`) selects by directory.

To see what an agent will actually load here, including skills Skillmod does
not manage:

```sh
skillmod view --agent claude
```

## Layers

| Layer | Manifest | Checksums | Committed | Projected into |
|---|---|---|---|---|
| Repository | `<repo>/skill.mod` | `<repo>/skill.sum` | yes | repository skill directories |
| Local | `<repo>/skill.local.mod` | `<repo>/skill.local.sum` | no | repository skill directories |
| User | `<config>/skill.mod` | `<config>/skill.sum` | n/a | user skill directories |

- The repository and local layers merge into one repository view, and the local
  layer wins. A local `map` adds a personal skill; `skillmod disable <name>
  --local` turns a committed skill off just for you. Skillmod adds
  `skill.local.mod`, `skill.local.sum`, and every link it creates to
  `.git/info/exclude`; it never edits `.gitignore`.
- The user layer (`--user`) is independent. It is projected into the agents'
  user-level directories (`~/.claude/skills`, `~/.agents/skills`, ...), so its
  skills are available in every repository. When a user skill and a repository
  skill share a name, `view` reports the clash and how each agent resolves it.
- A checksum authenticates only declarations from its own layer.
  `--frozen` refuses to accept remote content without the owning layer's sum.

For local development against a working tree:

```sh
skillmod replace github.com/acme/tools '=>' local ../tools --local
```

## Versions

`get` accepts a canonical semantic tag (`v1.4.0`), any other exact tag or a
full commit ID (both recorded as Go-style `v0.0.0-<time>-<revision>`
pseudo-versions), `latest` (greatest stable tag, then greatest prerelease,
then `HEAD` as a pseudo-version), or `none` (remove the declaration). Branches
and abbreviated commits are rejected. `update` advances semantic pins within
their major; commit and non-semantic-tag pins advance to the highest stable
tag. Repository identities are not Go module paths: an identity ending in
`/v1` is ordinary.

## Commands

```text
skillmod init [module-path]
skillmod get <repo>@<tag|commit|latest|none> [--git URL] [--skill NAME]... [--map DIR]... [--local|--user]
skillmod map <repo> <dir> [--local|--user]
skillmod map --remove <name> [--local|--user]
skillmod disable <name> [--local]
skillmod sync [--repo-only] [--frozen] [--offline] [--agent NAME]... [--json]
skillmod download [--repo-only] [--frozen] [--offline]
skillmod update [repo ...] [--dry-run]
skillmod replace <repo> => local <dir> [--local|--user]
skillmod replace --remove <repo> [--local|--user]
skillmod list [--repos] [--json] [--repo-only] [--offline]
skillmod skills <repo>@<version> [--json]
skillmod view [--agent NAME] [--json]
skillmod diff <repo>@<to> | <repo>@<from> <repo>@<to> [--git URL] [--offline] [--content=false]
skillmod verify [--agent NAME]...
skillmod tidy [--local|--user]
skillmod agents [--enable NAME]... [--disable NAME]...
skillmod hooks install|remove|status
skillmod cache gc [--delete]
skillmod env [--json]
skillmod app [path]
```

Exit codes: `0` success, `1` failure or problems found, `2` usage error, `130`
interrupted. Errors print a `hint:` line when one is available.

## Agents

Agents are described by a versioned data table in `skillmod-project`
(`agents.rs`): project and user skill directories in precedence order, whether
the agent walks parent directories, how it resolves same-name skills, whether
it follows symlinks, and other sources it reads. Facts the spec does not state
are recorded as unknown and shown as caveats in `view`. The initial table
covers Claude Code, Codex, Gemini CLI, GitHub Copilot and Cursor. **No fact has
yet been re-verified against the agents' current documentation; that is
required before release.**

Which agents receive links is stored in `<config>/settings.toml`. On first
use, Skillmod enables the agents whose user configuration directory exists
(`~/.claude`, `~/.codex`, ...) and saves that choice. If none exists, the list
starts empty and `sync` warns. Change it with `skillmod agents`. Use
`--agent` to override it for one `sync`.

## Desktop app

`skillmod app [path]` (or `skillmod-app [path]`) opens the Skillmod desktop
app. It manages any number of repositories plus the user layer ("Me
everywhere"), and remembers them in user state. The home screen of each
repository is the effective view for the selected agent. From it you can add
skills by name, change versions and review the differences, turn a team skill
off for yourself, move skills between Team and Only me here, adopt unmanaged
skills, and fix clashes. Edits are written immediately and can be undone with
⌘Z. The app never overwrites a file that changed since it was read. It
watches manifests and re-syncs after `git pull` or a branch switch, but
automatic syncs never record new team checksums; a missing checksum waits for
you to trust it explicitly, one source at a time. The app can also change a
source's Git URL (only after checking that the new URL serves the same
content), preview the repository as a teammate would get it from the
committed `skill.mod` and committed folders, turn the Git hooks on and off,
and keep placing the other sources when one can't be reached. Its known gaps
are listed in `crates/skillmod-app/README.md`.

`skillmod app` looks for `skillmod-app` in `$SKILLMOD_APP`, next to the
`skillmod` executable, on `PATH`, and in a macOS app bundle.

## Fresh clones and Git hooks

Links point into a per-machine cache and are not committed, so a fresh clone
has no skills until `skillmod sync` runs (as a Go checkout needs
`go mod download`). The desktop app syncs watched repositories automatically.
`skillmod hooks install` adds a marked block to `post-checkout` and
`post-merge` that runs `skillmod sync`; `skillmod hooks remove` removes only
that block, leaving the rest of an existing hook byte for byte as it was, and
`skillmod hooks status` reports whether the hooks are installed, partly
installed, or not installed. The hook runs a plain `skillmod sync`, which
(unlike the desktop app's automatic syncs) records the checksum of any
team source that doesn't have one yet.

## Integrity and safety

- Git trees are archived with bounded size and file-count limits, rejected if
  they contain symlinks, submodules or unsafe paths, hashed, made read-only,
  and installed atomically into the cache.
- A cached version is accepted only when its tree hash and source URL binding
  both match. A moved tag or a changed source cannot silently replace an
  authenticated snapshot.
- Mapping directories must stay inside the repository, contain no symlinks,
  and contain a `SKILL.md` valid under the Agent Skills specification.
- Link reconciliation records ownership under the state directory, refuses
  symlinked projection parents and unmanaged collisions, stages changes before
  committing them, and removes only links Skillmod created. `verify` rechecks
  everything without modifying anything.

## Directories

| | Override | macOS | Linux | Windows |
|---|---|---|---|---|
| cache | `SKILLMODCACHE` | `~/Library/Caches/skillmod` | `$XDG_CACHE_HOME/skillmod` | `%LOCALAPPDATA%\skillmod\cache` |
| config | `SKILLMODCONFIG` | `~/Library/Application Support/skillmod` | `$XDG_CONFIG_HOME/skillmod` | `%APPDATA%\skillmod` |
| state | `SKILLMODSTATE` | `~/Library/Application Support/skillmod/state` | `$XDG_STATE_HOME/skillmod` | `%LOCALAPPDATA%\skillmod\state` |

`skillmod env` prints the active paths. The cache is read-only by design, so
remove it with `skillmod cache gc --delete` (or `chmod -R u+w` first) rather
than `rm -rf`.

CI builds and tests the CLI and libraries on macOS, Linux, and Windows, and
the desktop app on macOS and Linux. On Linux the app has only been run under
Xvfb, where its window opened but drew nothing visible, so rendering there is
unverified. The app is not built on Windows.

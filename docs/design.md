# skillmod format and behavior

This document defines the alpha compatibility contract for `skillmod 1`. The
format is still alpha: it is revised in place, and there is deliberately no
legacy registry, dependency-manifest, or alias behavior.

## Purpose

Skillmod treats Agent Skills like dependencies. A skill lives in an ordinary
Git repository, is pinned to an immutable tag or commit, is fetched once into a
user cache in the manner of Go modules, and is linked into the skill
directories that coding agents already read. A repository declares the skills
its team shares; each person can add personal skills on top without committing
them; and a user layer supplies personal skills in every repository.

Sharing and forking need no special support. A fork is just another Git
repository: fork it on the Git host, tag it, and declare it like any other
source.

The product's primary question is: **for this repository and this agent, which
skills will the agent see, and where does each one come from?** The desktop app
is built around answering it (see *Effective view*).

## Components

Skillmod is a Rust workspace:

- a core library that owns manifests, checksums, version resolution, the
  snapshot cache, Git access, projection, agent rules, and the effective view;
- the `skillmod` CLI, a thin front end for scripting, CI, and agents;
- the Skillmod desktop app, a GPUI front end over the same library.

Neither front end contains domain logic the other lacks. There is no Node.js
dependency, HTTP server, daemon, remote listener, or registry service.

## Consumer-owned model

An exporting Git repository is an ordinary repository. Skillmod does not
require, discover, or interpret an upstream `skill.mod`, and there is no
transitive skill dependency graph. A consumer owns:

1. a stable logical repository identity;
2. an explicit Git source URL;
3. an immutable semantic or pseudo-version;
4. the selected skill directories in that snapshot.

The manifest is shaped as follows:

```text
module github.com/acme/product
skillmod 1

repo github.com/acme/tools v1.2.0 from git "https://github.com/acme/tools.git"
map github.com/acme/tools "skills/review"
replace github.com/acme/tools => local "../tools"
disable personal-notes
```

`repo`, `map`, `replace`, and `disable` also support parenthesized blocks.
Formatting is canonical and sorts repositories by identity and mappings by
skill name.

## Directives

- `module <path>` optionally names the consumer repository. It is informational
  and affects no behavior.
- `skillmod 1` selects this format and is required.
- `repo <path> <version> from git <url>` binds an identity and immutable
  version to one Git source.
- `map <repo> <directory>` selects one skill directory from a declared
  repository.
- `replace <repo> => local <directory>` redirects a repository's mappings to a
  working tree.
- `disable <name>` suppresses a mapping of that skill name from a lower layer.

## Skill names

A selected skill is identified by the `name` field of its `SKILL.md`, and that
name is the directory name it is projected under. This satisfies the Agent
Skills requirement that `name` match the skill's parent directory. Skillmod has
no aliases and never rewrites upstream content.

A mapping directory is relative, may not escape the repository root, may not
contain symlinks, and must contain a `SKILL.md` that is valid under the Agent
Skills specification:

- `name`: 1–64 characters of `a-z`, `0-9`, and `-`; no leading, trailing, or
  consecutive hyphens;
- `description`: 1–1024 characters.

Other frontmatter fields are preserved and ignored. Within one projection
target, effective skill names must be unique; a collision is an error that
names both sources.

Selecting by name is a front-end convenience. Front ends may scan a snapshot
for `SKILL.md` files (skipping `.git/`, bounded in depth and directory count)
and let the user choose skills by name; the manifest always records the
directory. A name that occurs at more than one directory in a snapshot must be
selected by directory.

## Version resolution

Canonical semantic tags remain literal versions. Exact non-semantic tags and
full commit IDs resolve to canonical `v0.0.0-<time>-<revision>` Go-style
pseudo-versions. Their fixed base keeps a commit lock independent of later tag
creation or deletion. Module path-major rules do not apply: a repository is
not a Go module, an identity ending in `/v1` is ordinary, and a repository may
move from `v1` to `v2` without changing its logical path.

`latest` selects the greatest stable semantic tag, then the greatest
prerelease, and finally `HEAD` as a pseudo-version when no semantic tag exists.
Only this explicit query operation may inspect `HEAD`; manifests never retain
branches, abbreviated commits, or floating names. `update` advances semantic
pins within their current major; a commit or non-semantic-tag pin can advance
to the repository's highest stable semantic tag.

## Layers

There are three layers, each a manifest with its own checksum file:

| Layer | Manifest | Checksums | Committed | Projected into |
|---|---|---|---|---|
| Repository | `<repo>/skill.mod` | `<repo>/skill.sum` | yes | repository skill directories |
| Local | `<repo>/skill.local.mod` | `<repo>/skill.local.sum` | no | repository skill directories |
| User | `<config>/skill.mod` | `<config>/skill.sum` | n/a | user skill directories |

**Repository and local layers** merge into one effective repository view. The
local layer has higher priority. Repositories are keyed by path, mappings and
disables by skill name, and replacements by repository path. A local `map`
re-enables a name; a local `disable` removes a committed mapping. Skillmod adds
`skill.local.mod`, `skill.local.sum`, and every link it creates inside a
repository to that repository's `.git/info/exclude`, so personal configuration
is never committed by accident and the team's `.gitignore` is never edited.

**The user layer** is independent. It is not merged into any repository's
view, and it is projected into the agents' user-level skill directories, so its
skills are available in every repository, including repositories without a
`skill.mod`. A repository cannot `disable` a user skill, because agents read
user directories directly. When a user skill and a repository skill share a
name, Skillmod reports the clash and how each enabled agent resolves it (see
*Effective view*); it does not resolve the clash itself. `disable` has no
effect in the user layer, which has nothing beneath it.

Every repository declaration in a view can be listed and downloaded even before
it has a mapping. `sync` validates those declared snapshots and projects only
the mapped directories. `tidy` removes declarations not referenced by a mapping
in the same view.

## Cache and checksums

A remote cache entry is keyed by repository identity and canonical version and
contains the extracted regular-file tree plus metadata recording revision,
origin, source binding, time, and tree hash. Installation validates a bounded
archive in a private staging directory, makes it read-only, and atomically
renames it into place. An existing identity/version is accepted only when its
tree hash and source binding agree.

Each checksum file has exactly one line per authenticated snapshot:

```text
github.com/acme/tools v1.2.0 h1:...
```

The checksum belongs to the layer that supplied the effective `repo`
declaration: repository declarations use `skill.sum`, local declarations use
`skill.local.sum`, and user declarations use the user `skill.sum`. A checksum
from another layer never authenticates a declaration. Frozen resolution
requires the matching owning-layer sum before remote content is accepted. Local
replacements bypass the immutable cache and sums but receive the same mapping
and skill validation.

## Agents

Agents are described by a versioned data table in the core library, not by
code paths. Each entry records the agent's identifier and display name, the
project-level and user-level skill directories it reads in precedence order,
whether it walks parent directories, how it resolves same-name skills, whether
it follows symlinks, any additional sources it reads (plugins, system or
managed directories), and the source and date each fact was verified. Unknown
facts are recorded as unknown, never guessed. Adding an agent is a data change.

The table also records how an agent that walks parent directories treats
same-name skills at different depths, whether it searches skill directories
recursively (category folders), and entry names it never loads as skills.

The table covers the following agents. Each fact must be re-verified against
the agent's current documentation before release; the facts below were last
verified on 2026-12-09, and the table in `skillmod-project` records the source
of each one.

| Agent | Project directories | User directories | Notes |
|---|---|---|---|
| Claude Code | `.claude/skills` (and parents up to the repository root, or the worktree root in a linked worktree) | `~/.claude/skills` | enterprise skills in the managed settings directory (`/Library/Application Support/ClaudeCode/.claude/skills`, `/etc/claude-code/.claude/skills`, `C:\Program Files\ClaudeCode\.claude\skills`); enterprise beats personal beats project on clash; same-name skills at different depths both load; plugin, bundled, MCP and claude.ai-synced skills (`~/.claude/skills/synced`, never a skill itself); `synced` and `anthropic-skills` are reserved names; follows symlinks |
| Codex | `.agents/skills` (and parents up to the repository root) | `~/.agents/skills` | admin skills under `/etc/codex/skills`; bundled system skills; plugin skills; shows both on clash; follows symlinks |
| Gemini CLI | `.agents/skills`, `.gemini/skills` | `~/.agents/skills`, `~/.gemini/skills` | workspace beats user beats extension beats built-in; `.agents` beats `.gemini` within a tier; follows symlinks (`gemini skills link` creates them); parent directories not documented |
| GitHub Copilot | `.github/skills`, `.agents/skills`, `.claude/skills` | `~/.copilot/skills`, `~/.agents/skills` | locations and clash behavior vary by surface; Copilot CLI uses that order, first found wins, and also reads parent `.github/skills`; plugin, bundled and organization skills; symlinks not documented |
| Cursor | `.agents/skills`, `.cursor/skills`, `.claude/skills`, `.codex/skills` | `~/.agents/skills`, `~/.cursor/skills`, `~/.claude/skills`, `~/.codex/skills` | searches skill directories recursively; skills in nested project folders apply only to files there; built-in and plugin skills; clash rule not documented; symlink support reported unreliable (community reports, not documentation) |

An agent's user configuration directory indicates that it is installed:
`~/.claude`, `~/.codex`, `~/.gemini`, `~/.copilot` (Copilot CLI), and
`~/.cursor`.

Which agents receive projections is a per-user setting stored in
`<config>/settings.toml`. On first use it defaults to the agents whose user
configuration directories exist, and it is persisted so the result never
changes silently between runs or teammates' machines. The CLI accepts
`--agent` to override it for one invocation.

## Projection

Projection is separate from download and validation. For each scope
(repository or user), Skillmod chooses the smallest set of skill directories
that every enabled agent reads, breaking ties by table order, and creates one
link per effective skill in each chosen directory. With Claude Code and Codex
enabled, for example, that is `.claude/skills` and `.agents/skills`. When an
enabled agent reads more than one chosen directory and would see a skill twice,
the effective view reports it.

Links are symlinks, or directory junctions on Windows, pointing into the
read-only cache or a local replacement. An ownership file under the user state
directory records exactly which paths Skillmod manages for each repository and
for the user scope. Reconciliation rejects symlinked projection parents and
unmanaged collisions, stages link updates before committing them, and prunes
only previously owned links. Verification rechecks sums, cache trees, mapped
skill metadata, ownership state, and link targets without modifying anything.

Links point into a per-machine cache and are not committed, so a fresh clone
has no skills until `sync` runs, in the same way a Go checkout needs
`go mod download`. The desktop app syncs watched repositories automatically,
and `skillmod hooks install` adds optional `post-checkout` and `post-merge`
Git hooks that run `skillmod sync`.

## Effective view

For a repository and an agent, the effective view lists every skill the agent
will load there, whether or not Skillmod manages it. It is computed from the
agent table without running the agent, and it never modifies anything.

Each entry records:

- **name** and **description** from `SKILL.md`;
- **origin**: repository layer, local layer, user layer, unmanaged project
  directory, unmanaged user directory, parent directory, plugin, or other
  agent-specific source;
- **location**: the directory the agent reads and, for links, the target,
  repository, and version;
- **status**: active; shadowed (naming the winning entry and the rule
  applied); duplicate (seen more than once by this agent); broken link; or
  invalid (with the specific specification violations, since agents may still
  load skills that break the specification);
- **context cost**: an estimate of the tokens the name and description add to
  every session, labeled as an estimate.

The view also totals the active skills and their estimated startup context
cost, and lists sources the agent may load that Skillmod cannot inspect, such
as built-in or organization-managed skills, as unknown rather than omitting
them.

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
skillmod hooks install|remove
skillmod cache gc [--delete]
skillmod env [--json]
skillmod app [path]
```

`--skill` selects skills by `SKILL.md` name from a scan of the snapshot;
`--map` selects by directory. `skills` lists the skills a snapshot contains.
`view` prints the effective view. `sync` reconciles the current repository's
view and the user layer. `--frozen` refuses missing checksum entries.
`--offline` uses only the snapshot and VCS caches. `--repo-only` reads only the
committed layer. `app` opens the desktop app, focused on a repository if one is
given. `SKILLMODCACHE`, `SKILLMODCONFIG`, and `SKILLMODSTATE` override the
platform default directories.

## Desktop app

The desktop app is a native GPUI application. It manages any number of
repositories plus the user layer, independent of the directory it was launched
from. The user adds repositories, and the app remembers them in user state.

Its primary screen for a repository is the effective view for a selected
agent. Every management action starts from there: add skills from a repository
by name, change a version, show a version diff, move a skill between the
committed and local layers, disable a committed skill for oneself, adopt an
unmanaged skill into a manifest, and fix clashes, duplicates, broken links, and
invalid skills.

The app watches the manifests of its repositories and the user layer, and it
re-syncs when they change, including after `git pull` or a branch switch. Edits
made in the app write the manifest immediately and can be undone in the app.
Before writing, the app confirms that the file has not changed since it was
read; it never overwrites an external edit. Network and mutating operations run
in the background, are cancellable, and report failures in context. A sync
failure leaves the valid manifest written and marks the repository unsynced so
the operation can be retried. The CLI and the app use the same core
operations.

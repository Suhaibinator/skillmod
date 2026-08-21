# skillmod

`skillmod` installs Agent Skills from immutable Git repository snapshots. The
repository that contains a skill does not need to know about Skillmod: the
consumer declares each Git source, version, source directory, and local alias
in `skill.mod`.

The workflow is intentionally Go-module-shaped. `skill.mod` is committed
policy, `skill.sum` authenticates downloaded trees, immutable snapshots are
stored once in a user cache, and `sync` projects selected skills into the
standard agent directories with symlinks (or Windows directory junctions).

## Build

Go 1.26 and Node.js 24 or newer are required to build Skillmod. The Next.js
application is exported first and embedded into the Go binary; Node.js is not
required to run the resulting executable.

```sh
npm ci --prefix web
npm run build --prefix web
go build -o bin/skillmod ./cmd/skillmod
go test ./...
```

## Quick start

An upstream repository can use any layout and does not need a `skill.mod`:

```text
https://github.com/acme/quality-tools
└── agent-content
    ├── review/SKILL.md
    └── repair/SKILL.md
```

Initialize a consumer and add one tagged snapshot:

```sh
skillmod init github.com/acme/product
skillmod get github.com/acme/quality-tools@v1.4.0 \
  --git https://github.com/acme/quality-tools.git \
  --map code-review=agent-content/review \
  --map repair=agent-content/repair
skillmod sync --agent codex
```

The resulting `skill.mod` is:

```text
module github.com/acme/product
skillmod 1

repo github.com/acme/quality-tools v1.4.0 from git "https://github.com/acme/quality-tools.git"

map github.com/acme/quality-tools "agent-content/review" as code-review
map github.com/acme/quality-tools "agent-content/repair" as repair
```

Mappings can also be edited independently:

```sh
skillmod map github.com/acme/quality-tools agent-content/review as code-review
skillmod map --remove code-review
```

The alias controls the projection path. It may differ from the `name` field in
the upstream `SKILL.md`; Skillmod never rewrites upstream content. Two selected
skills may not expose the same `SKILL.md` name, because agent hosts identify
skills by that metadata.

## Git versions

New repositories require an explicit stable Git URL. HTTPS, SSH, SCP-style SSH,
`file://`, and absolute filesystem repositories are supported; private sources
use the user's normal Git credential helper, SSH agent, and SSH configuration.
An update in the same layer, or an overlay of a known lower-layer repository,
reuses its declared source when `--git` is omitted. `<repo>@none` removes that
layer's declaration and mappings.

`get` accepts:

- a canonical semantic-version tag such as `v1.4.0`;
- any other exact tag, normalized to a Go-style pseudo-version;
- a full 40- or 64-character commit object ID, normalized to a pseudo-version;
- `latest`, which selects the highest stable semantic tag, then the highest
  prerelease, and finally snapshots `HEAD` when no semantic tag exists.

Branches and abbreviated commits are rejected. `skill.mod` always records a
resolved semantic or pseudo-version, never a floating ref. `update` advances
semantic pins within their current major; a commit or non-semantic-tag pin can
advance to the repository's highest stable semantic tag.

Logical repository identities use portable slash-separated paths, but they are
not Go module import paths: names such as `github.com/acme/tools/v1` are valid,
and Git tag majors never require changing the identity.

## Configuration layers

Effective configuration is layered deterministically:

```text
user defaults (<config>/skill.mod)
        + committed repository policy (skill.mod, higher priority)
        + repository-local overrides (skill.local.mod, highest priority)
```

Repositories are overridden by logical path, mappings by alias, and local
replacements by repository path. `disable <alias>` suppresses a lower-layer
mapping. The corresponding checksum files stay isolated as `skill.sum`, the
user `skill.sum`, and `skill.local.sum`. A repository is authenticated only by
the checksum file belonging to the layer that declared its effective version;
a personal checksum never authenticates committed policy.

For local development:

```sh
skillmod replace github.com/acme/quality-tools \
  '=>' local ../quality-tools --local
```

Mapping directories are interpreted relative to the replacement checkout.
Local replacements are not checksummed.

## Commands

```text
skillmod init [module-path]
skillmod get <repo>@<tag|commit|latest|none> [--git URL] [--map alias=path] [--local|--user]
skillmod map <repo> <path> as <alias> [--local|--user]
skillmod map --remove <alias> [--local|--user]
skillmod sync [--repo-only] [--frozen] [--offline] [--agent NAME] [--json]
skillmod download [--repo-only] [--frozen] [--offline]
skillmod update [repo ...] [--dry-run]
skillmod replace <repo> => local <dir> [--local|--user]
skillmod replace --remove <repo> [--local|--user]
skillmod list [--repos] [--json] [--repo-only] [--offline]
skillmod diff <repo>@<to> | <repo>@<from> <repo>@<to> [--git URL] [--offline] [--content=false]
skillmod verify [--agent NAME]
skillmod tidy
skillmod cache gc [--delete]
skillmod env [--json]
skillmod ui [--port 7545] [--no-open]
```

`--frozen` refuses missing checksum entries. `--offline` uses only the
repository snapshot and VCS caches. `--repo-only` does not read user or local
configuration. Declared repositories may be downloaded and listed before they
are mapped; `tidy` removes declarations unused by committed or effective maps.

Codex, Cursor, Gemini CLI, and GitHub Copilot project into `.agents/skills`;
Claude Code projects into `.claude/skills`. With no `--agent`, Skillmod detects
installed executables and repository configuration, falling back to Codex.

## Local UI

Run `skillmod ui` anywhere inside an initialized workspace to open the embedded
skill manager. It serves only on `127.0.0.1`, manages the current workspace and
its committed, local, and user layers, and stops when the CLI process exits.

The UI keeps one in-memory draft per layer. Applying a draft atomically updates
that manifest and immediately queues a sync. If sync fails, the valid manifest
remains applied and the UI reports the workspace as unsynced so the operation
can be retried. External manifest changes are detected before an apply and are
never overwritten.

The default URL is `http://127.0.0.1:7545/`. Use `--port` if that port is in
use, or `--no-open` to print the URL without launching a browser. The UI server
has no Node.js runtime dependency and does not expose a non-loopback mode.

## Integrity and safety

- Git trees are archived with bounded file-count and size limits, hashed, and
  installed atomically into read-only cache directories.
- Existing sums are checked before mapped content is accepted. A moved tag or
  changed source cannot silently replace an authenticated snapshot.
- Source URLs are bound to cache entries, so one logical repository identity
  cannot silently switch origins.
- Mapping paths must remain inside the repository and contain a valid
  `SKILL.md`. Git symlinks are rejected from portable snapshots.
- Link reconciliation records ownership outside the repository, refuses
  unmanaged collisions, and removes only links created by Skillmod.

Use `skillmod env` to see the active paths. `SKILLMODCACHE`,
`SKILLMODCONFIG`, and `SKILLMODSTATE` override their platform defaults.

## Development

```sh
npm ci --prefix web
npm run lint --prefix web
npm run typecheck --prefix web
npm test --prefix web
npm run build --prefix web
go test ./...
go test -race ./...
go vet ./...
go build -o bin/skillmod ./cmd/skillmod
npm exec --prefix web -- playwright install chromium
npm run test:e2e --prefix web
```

The end-to-end tests create real Git repositories without upstream manifests,
start the compiled binary with a runtime `PATH` that contains Git but not Node,
drive the embedded UI in Chromium, recover from a failed sync, compare tagged
versions, update a local overlay, and verify the projected links.

# skillmod

`skillmod` is Go-module-style dependency management for Agent Skills. A
repository declares versioned skill modules in `skill.mod`; `skillmod` resolves
their transitive requirements with minimal version selection, authenticates
them with `skill.sum`, stores each immutable version once in the user's cache,
and projects only the selected skills into the repository with symlinks (or
Windows directory junctions).

A server is optional. Git tags, commits, SSH, and existing Git credentials are
enough for the normal workflow. The `skillmodd` server is available when a
skill has no Git home, or when a team wants a private registry and Go-shaped
module proxy.

## Build

Go 1.26 or newer is required.

```sh
go build -o bin/skillmod ./cmd/skillmod
go build -o bin/skillmodd ./cmd/skillmodd
```

## Direct Git quick start

An author can put several skills in one Git repository:

```text
# skill.mod in https://github.com/acme/quality-skills
module github.com/acme/quality-skills
skillmod 1
source git "https://github.com/acme/quality-skills.git"

skill review "./skills/review"
skill repair "./skills/repair"

require github.com/acme/git-skills v1.4.0 from git "https://github.com/acme/git-skills.git"
depends review github.com/acme/git-skills/operations
```

Each exported directory must contain a `SKILL.md` whose frontmatter `name`
matches the export. Publish a release by tagging the repository, for example
`v1.0.0`. A module in a Git subdirectory uses tags such as
`path/to/module/v1.0.0`.

In a consuming repository:

```sh
skillmod init github.com/acme/product
skillmod get github.com/acme/quality-skills/review@v1.0.0 \
  --git https://github.com/acme/quality-skills.git
skillmod sync --agent codex
```

This writes a minimum requirement and a `use` directive to `skill.mod`, records
content hashes in `skill.sum`, downloads the module into the user cache, and
creates a link similar to:

```text
repo/.agents/skills/review
  -> <user-cache>/skillmod/mod/github.com/acme/quality-skills/@v/v1.0.0/files/skills/review
```

Use `skillmod env` to print the actual cache, configuration, and state paths on
the current operating system. `SKILLMODCACHE`, `SKILLMODCONFIG`, and
`SKILLMODSTATE` override them.

Private Git repositories work through the user's normal Git credential helper,
SSH agent, and SSH configuration. Remote HTTP is rejected; use HTTPS or SSH
(plain HTTP is allowed only for loopback development sources). Filesystem Git
locators must be absolute so their source binding is stable in the global
cache; use `replace ... => local ...` for relative development checkouts.

## Version and dependency semantics

`skill.mod` is policy, while `skill.sum` records observed immutable content.
Requirements are minimum versions, as in Go modules:

```text
require github.com/acme/quality-skills v1.2.0 from git "https://github.com/acme/quality-skills.git"
use github.com/acme/quality-skills/review
pin github.com/acme/quality-skills v1.4.1
exclude github.com/acme/quality-skills v1.4.0
replace github.com/acme/quality-skills => local "../quality-skills"
```

The resolver:

- selects one version per module path using minimal version selection;
- uses `/v2`, `/v3`, and so on for incompatible majors;
- supports canonical semantic versions, Git revisions, and canonical Go-style
  pseudo-versions;
- recursively activates `depends` edges but exposes only skills reachable from
  a `use` directive;
- rejects module-source conflicts, dependency cycles, disabled transitive
  skills, and duplicate effective skill names;
- applies root `pin`, `exclude`, and `replace` policy without allowing a
  dependency to impose it on consumers.

Before an upgrade, `skillmod diff` can show bounded, terminal-safe changes to
the immutable files. A typical update is:

```sh
skillmod update github.com/acme/quality-skills --dry-run
skillmod diff github.com/acme/quality-skills@v1.2.0 \
  github.com/acme/quality-skills@v1.4.1 \
  --git https://github.com/acme/quality-skills.git
skillmod update github.com/acme/quality-skills
skillmod sync
```

## Repository, user, and local scopes

The effective configuration is layered deterministically:

```text
user defaults (<config>/skill.mod)
        + committed repository policy (skill.mod, higher priority)
        + repository-local overrides (skill.local.mod, highest priority)
```

The corresponding checksum files are isolated: committed dependencies write
only `skill.sum`, user additions write the user `skill.sum`, and local additions
write `skill.local.sum`. A personal checksum can never authenticate the
committed graph.

Examples:

```sh
# Personal default available across repositories
skillmod get github.com/alice/debug-skills/kubernetes@v1.3.0 \
  --git https://github.com/alice/debug-skills.git --user

# Repository-local opt-out; skill.local.mod is gitignored
skillmod disable github.com/acme/quality-skills/repair

# Work on a dependency without changing team policy
skillmod replace github.com/acme/quality-skills \
  '=>' local ../quality-skills --local
```

## Commands

```text
skillmod init [module-path]
skillmod get <module>/<skill>@<version> [--git URL|--registry URL] [--local|--user]
skillmod sync [--repo-only] [--frozen] [--offline] [--agent NAME]
skillmod download [--repo-only] [--frozen] [--offline]
skillmod update [module-or-skill ...] [--dry-run]
skillmod pin|unpin <module>@<version> [--local|--user]
skillmod exclude <module>@<version> [--remove] [--local|--user]
skillmod replace <module> [=>] local <dir> [--local|--user]
skillmod disable <module>/<skill> [--enable] [--local|--user]
skillmod list [--modules] [--json] [--repo-only] [--offline]
skillmod diff <module>@<from> <module>@<to> [--git URL|--registry URL]
skillmod graph
skillmod why <module-or-skill>
skillmod verify [--agent NAME]
skillmod tidy
skillmod cache gc [--delete]
skillmod publish <version> --registry URL [--namespace NAME] [--private]
skillmod search <query> --registry URL
skillmod auth login <registry> --token-stdin
skillmod auth logout <registry>
skillmod env [--json]
```

`sync --frozen` refuses missing sums, `--offline` uses only the local module and
VCS caches, and `--repo-only` ignores personal overlays. `verify` checks every
applicable checksum, cached tree, manifest, ownership record, and projected
link. `cache gc` is a dry run unless `--delete` is explicit and fails closed if
global reachability cannot be established.

Codex, Cursor, Gemini CLI, and GitHub Copilot use `.agents/skills`; Claude Code
uses `.claude/skills`. With no `--agent`, installed executables and repository
configuration directories are detected, falling back to Codex. The linker
records ownership outside the repository, refuses unmanaged collisions, and
updates `.git/info/exclude` instead of committing generated links.

## Optional registry and proxy

Run a loopback development registry with a strong bootstrap token:

```sh
export SKILLMODD_BOOTSTRAP_TOKEN='replace-with-a-long-random-secret'
skillmodd serve \
  --db ./skillmod.db \
  --addr 127.0.0.1:8787 \
  --public-url http://127.0.0.1:8787
```

Internet-facing deployments must put `skillmodd` behind HTTPS and set
`--public-url` to the exact external base URL. The canonical URL determines
registry-native module names: `https://skills.example.com` with namespace
`acme` owns `skills.example.com/acme/...`; a public URL with `/modules` owns
`skills.example.com/modules/acme/...`. When a base path is configured, the
reverse proxy must preserve that path when forwarding requests to `skillmodd`.

Bootstrap the namespace and create a scoped publisher token:

```sh
curl -fsS -X POST https://skills.example.com/api/v1/namespaces \
  -H "Authorization: Bearer $SKILLMODD_BOOTSTRAP_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"name":"acme"}'

curl -fsS -X POST https://skills.example.com/api/v1/tokens \
  -H "Authorization: Bearer $SKILLMODD_BOOTSTRAP_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"namespace":"acme","role":"publisher"}'

# Copy the one-time `secret` field from that response.
export PUBLISHER_TOKEN='...'
printf '%s\n' "$PUBLISHER_TOKEN" |
  skillmod auth login https://skills.example.com --token-stdin
```

For content with no Git repository, declare the registry as its source and
upload it directly:

```text
module skills.example.com/acme/quality
skillmod 1
source registry "https://skills.example.com"

skill review "./skills/review"
```

```sh
skillmod publish v1.0.0 --registry https://skills.example.com --namespace acme
```

Publishing includes `skill.mod` and only declared export directories. For a
skill exported from the module root (`skill name .`), the safe publish surface
is `SKILL.md` plus `scripts/`, `references/`, and `assets/`; repository control
files, local overlays, environment files, and unrelated working-tree files are
never uploaded.

A registry can also ingest a registry-native module backed by a public HTTPS
Git repository. In that case `publish` creates the Git module and queues a
bounded, SSRF-resistant server-side fetch of the requested tag or
pseudo-version. Git ingestion currently requires `skill.mod` at the repository
root; direct Git clients support subdirectory modules without this limitation.

The read side implements Go-proxy-shaped `@v/list`, `@latest`, `.info`, `.mod`,
and `.zip` endpoints. Set a comma-separated `SKILLPROXY`, for example
`SKILLPROXY=https://skills.example.com,direct`, to try a proxy before the
manifest's Git source. `SKILLPROXY=off` disables source access.

For CI, an environment token is sent only when its intended origin is explicit:

```sh
export SKILLMOD_REGISTRY=https://skills.example.com
export SKILLMOD_TOKEN="$PUBLISHER_TOKEN"
```

The server stores metadata and content-addressed immutable artifact blobs in
SQLite, supports public/private ACLs, scoped and revocable tokens, OIDC
authorization-code login with PKCE, asynchronous Git ingestion, migrations,
and online backups:

```sh
skillmodd migrate --db ./skillmod.db
skillmodd backup --db ./skillmod.db --out ./skillmod-backup.db
```

## Integrity and safety

- Archives have one canonical module/version root and may contain only bounded
  regular files with portable, non-colliding paths.
- `skill.mod` must match the archive, and exported `SKILL.md` frontmatter is
  validated before installation or registry publication.
- Cache entries are source-bound, content-addressed by normalized `h1` hashes,
  installed atomically, made read-only, and never changed in place.
- Projection operations are repository-root-relative and reject symlinked or
  reparse-point parents, preventing a repository from redirecting link changes
  elsewhere on the filesystem.
- Registry bearer tokens are origin-scoped, registries require HTTPS outside
  loopback development, and server-side Git ingestion pins a public DNS result
  while disabling redirects, credentials, and unsafe Git transports.

See [docs/design.md](docs/design.md) for the version-1 format and protocol
contract.

## Development

```sh
go test ./...
go test -v ./integration
go test -race ./...
go vet ./...
go build ./cmd/skillmod ./cmd/skillmodd
```

The `integration` package builds both binaries and exercises a serverless
direct-Git install through frozen/offline reuse, SQLite migration and backup,
and the real `skillmodd` HTTP lifecycle on platforms that support process
interrupts.

Licensed under MIT.

# skillmod format and behavior

This document defines the alpha compatibility contract for `skillmod 1`.
There is deliberately no legacy registry or dependency-manifest behavior.

## Consumer-owned model

An exporting Git repository is an ordinary repository. Skillmod does not
require, discover, or interpret an upstream `skill.mod`, and there is no
transitive skill dependency graph. The consuming repository owns four pieces
of information:

1. a stable logical repository identity;
2. an explicit Git source URL;
3. an immutable semantic or pseudo-version;
4. mappings from directories in that snapshot to local projection aliases.

The committed file is shaped as follows:

```text
module github.com/acme/product
skillmod 1

repo github.com/acme/tools v1.2.0 from git "https://github.com/acme/tools.git"
map github.com/acme/tools "skills/review" as review
replace github.com/acme/tools => local "../tools"
disable personal-notes
```

`repo`, `map`, `replace`, and `disable` also support parenthesized blocks.
Formatting is canonical and sorts repositories by identity and mappings by
alias.

## Directives

- `module <path>` identifies the consumer repository.
- `skillmod 1` selects this format.
- `repo <path> <version> from git <url>` binds an identity and immutable
  version to one Git source.
- `map <repo> <directory> as <alias>` selects one skill directory and its
  projection alias.
- `replace <repo> => local <directory>` redirects mappings to a working tree.
- `disable <alias>` suppresses a mapping from a lower configuration layer.

Aliases use lowercase letters, digits, and single hyphens. Mapping directories
are relative, may not escape the repository root, and must contain a valid
`SKILL.md` when resolved. The alias may differ from the frontmatter `name`, but
effective frontmatter names must remain unique.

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
branches or floating names.

## Layers and selection

User defaults are merged below committed repository policy, and the local
overlay is merged above it. Repositories are keyed by path, maps and disables
by alias, and replacements by repository path. A higher map re-enables its
alias; a higher disable removes the lower map.

Every repository declaration in the effective view can be listed and
downloaded, even before it has a mapping. `sync` validates those declared
snapshots and projects only the mapped directories. `tidy` removes committed
declarations that are not referenced by a committed or effective map.

## Cache and checksums

A remote cache entry is keyed by repository identity and canonical version and
contains the extracted regular-file tree plus metadata recording revision,
origin, source binding, time, and tree hash. Installation validates a bounded
archive in a private staging directory, makes it read-only, and atomically
renames it into place. An existing identity/version is accepted only when its
tree hash and source binding agree.

`skill.sum` has exactly one line per authenticated snapshot:

```text
github.com/acme/tools v1.2.0 h1:...
```

The checksum belongs to the layer that supplied the effective `repo`
declaration: committed declarations use `skill.sum`, user declarations use the
user checksum file, and local declarations use `skill.local.sum`. A checksum
from another layer never authenticates it. Frozen resolution requires the
matching owning-layer sum before remote content is accepted. Local
replacements bypass the immutable cache and sums but receive the same mapping
and skill validation.

## Projection

Each effective mapping becomes an alias-to-directory pair. Projection is
separate from download and validation. The linker creates links beneath each
selected agent's standard skill root, while an ownership file under the user
state directory records exactly which paths Skillmod manages.

Reconciliation rejects symlinked projection parents and unmanaged collisions,
stages link updates before committing them, and prunes only previously owned
links. Verification rechecks sums, cache trees, mapped skill metadata,
ownership state, and link targets without modifying the repository.

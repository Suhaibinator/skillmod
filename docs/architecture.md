# Skillmod architecture (Rust + GPUI)

This document describes how the Rust workspace implements
[`design.md`](design.md), which remains the product contract. If the two
disagree, `design.md` wins and this document is wrong.

The Go implementation and its Next.js UI were removed after the port. The
"Go reference" columns below name the files each module was ported from;
they can be read in the Git history before that removal.

## Crate graph

```text
                 skillmod-cli (bin: skillmod)     skillmod-app (bin: skillmod-app)
                          \                         /        \
                           \                       /      gpui 0.2.2, gpui-component 0.5.1
                            v                     v
                              skillmod-core
                             /             \
                            v               v
                  skillmod-store       skillmod-project
                  (no dependency between these two)
```

| Crate | Kind | Owns | Must not |
|---|---|---|---|
| `skillmod-store` | lib | `skill.mod` grammar and revision-checked writes, `skill.sum`, tree hashes, versions and queries, Git access, the snapshot cache and leases, the repository+local merge, user directories | know about agents, links, or `SKILL.md` beyond the name syntax rule |
| `skillmod-project` | lib | `SKILL.md` validation, snapshot scanning, the agent table, `settings.toml`, projection planning, the linker and ownership records, `.git/info/exclude`, the effective view | depend on `skillmod-store`; it takes plain inputs (names, directories, strings) |
| `skillmod-core` | lib | every operation both front ends call; composition of store and project; edit receipts and undo; sync status; watcher; app repository list | contain UI or terminal formatting |
| `skillmod-cli` | bin `skillmod` | clap grammar, human and `--json` output, Ctrl-C, exit codes | contain domain logic |
| `skillmod-app` | bin `skillmod-app` | GPUI windows, view state, background-task plumbing | contain domain logic |

`skillmod-core` re-exports both libraries (`skillmod_core::store`,
`skillmod_core::project`), so front ends depend only on core.

`default-members` excludes `skillmod-app`, so `cargo build` and `cargo test`
at the root do not compile GPUI. Use `--workspace` or `-p skillmod-app` to
include it.

## Module ownership

Each module has one owner. Every module is implemented; the signatures and
doc comments are the contract. Change a public signature only in
coordination with its consumers (core for store/project; CLI and app for
core).

### skillmod-store

| Module | Responsibility | Go reference |
|---|---|---|
| `repo_path` | `RepoPath`: portable identity, `!`-escaping | `internal/repopath` |
| `version` | `Version` (canonical semver / pseudo), `CommitId`, `Timestamp`, `VersionQuery`, `ResolvedVersion`, `select_latest`, `select_update`, `split_repo_query` | `internal/source/git.go` (resolution), `golang.org/x/mod/semver` |
| `manifest` (`mod`, `parse`, `format`, `validate`, `document`) | `Manifest` and its directives, `SkillDir`, diagnostics with positions, canonical format, `Revision`, `read_manifest`, `write_manifest`, `write_raw_if_unchanged` | `internal/modfile` |
| `sum` | `SumFile`, `SumEntry`, `SumCheck` | `internal/sumfile` |
| `hash` | `TreeHash` (`h1:`), `hash_files`, `hash_dir` — same algorithm as Go so existing sums stay valid | `internal/modcache/hash.go` |
| `git` | `GitUrl` validation and redaction, `GitSource` (mirror, list, `list_tags` with `TagInfo` for every commit tag, resolve, bounded `git archive`), `Snapshot`, `infer_module_path`, `work_tree_root` | `internal/source` |
| `cache` | `SnapshotCache`, `CacheEntry`, `Limits`, `CacheLease` (shared/exclusive, cross-process via `std::fs::File::lock`), `rebind`/`undo_rebind` (`CacheRebind`), `entries_of`, `versions_dir` | `internal/modcache` |
| `layers` | `Layer`, `LayerFiles`, two-phase merge (`merge_declarations`, `merge_mappings`), replacement path resolution | `internal/engine/layers.go` |
| `store` | `Store::ensure` (cache + Git + owning-layer checksum policy; proven-identical rebinding of a copy cached from another URL), `fetch_unpinned`, `list_tags` | `internal/engine/loader.go` |
| `dirs` | `UserDirs` and the `SKILLMOD*` overrides | `internal/config`, `internal/modcache/dirs.go` |
| `task` | `CancelToken`, `TaskContext`, `StoreProgress` | — |
| `error` | `StoreError` | — |

### skillmod-project

| Module | Responsibility | Go reference |
|---|---|---|
| `skill` | `SkillName`, `SkillDoc` (all violations), `SkillMetadata`, `SpecViolation`, `read_skill_dir`, `validate_mapping_dir` | `internal/skill` |
| `scan` | `scan_skills` (bounded, skips `.git`), `SnapshotScan::select_by_name` | `internal/app/operations.go` (`DiscoverSkills`) |
| `agents` | `AGENTS` data table (`AGENT_TABLE_VERSION` 3), `AgentSpec`, `Fact<T>`, `ClashRule`, `ExtraSourceKind` (incl. `AccountSynced`, `Mcp`), `resolve_agents` | `internal/linker` (`DetectAgents`, roots) — replaced by data |
| `settings` | `Settings` (`settings.toml`), first-use detection | — (new) |
| `projection` | `plan_projection` (minimum covering set), `Linker` (`reconcile`, `verify`, ownership), link primitives | `internal/linker` |
| `git_exclude` | the managed block in `.git/info/exclude` | `internal/linker/linker.go` (`updateGitExclude`) |
| `view` | `compute_view`, `compute_teammate_view` (`TeammateViewInputs`, `TeammateView`) and the effective-view data model | — (new) |

### skillmod-core

| Module | Responsibility |
|---|---|
| `skillmod` | `Skillmod` handle; `init`, `env`, `agents`, `cache_gc`, watched repositories |
| `workspace` | `Workspace`, `WorkspaceSnapshot`, `LayerState`, `revisions`, `sync_status`, `watch_paths`, `undo` |
| `ops::get` / `map` / `disable` / `replace` / `update` / `tidy` | manifest edits (each returns an `EditBatch`) |
| `ops::sync` | `sync`, `download`; per-repository `RepoOutcome`, `Connectivity` |
| `ops::list` / `skills` / `view` / `diff` / `verify` | read-only queries (`skills` also has `versions`, `version_catalog` and `resolve_commit` for the app's picker) |
| `ops::source` | `change_url`: move a declaration to a new Git URL after proving the same content |
| `ops::trust` | `untrusted_sources`, `trust`: per-source checksum recording |
| `ops::preview` | `teammate_preview`: the committed layer and committed folders only |
| `ops::layers` / `adopt` | app-only actions: move a skill between committed and local, adopt an unmanaged skill |
| `ops::hooks` | `post-checkout` / `post-merge` hook blocks; `hooks_status` |
| `repo_view` | `RepoView` (effective view + `EntryAction`s), `UserRepoClash`, `ViewOutcome` |
| `edit` | `Preconditions`, `EditBatch`, `FileEdit` |
| `status` | `WorkspaceRevisions`, persisted `SyncStatus` |
| `watch` | debounced `Watcher` over `notify` |
| `registry` | watched-repository list and GC reachability records (internal) |
| `task` | `Task`, `ProgressEvent`, `spawn_operation` |
| `error` | `CoreError`, serializable `ErrorReport` / `ErrorKind` (incl. `Auth`) |

### Command → method map

See the table at the top of `crates/skillmod-core/src/ops/mod.rs`. Every
command in `design.md` and every desktop action has exactly one core method.

## Key types and flows

**Manifests.** `Manifest` holds directives for one `Layer`. Reads return a
`ManifestDocument` carrying the raw text and a `Revision` (`sha256` of the
bytes, or `absent`); a file that fails to parse is still returned, with its
diagnostics, so the app can show them in place. Writes go through
`write_manifest(path, manifest, expected_revision)`, which refuses with a
conflict if the file changed. Core turns this into `Preconditions` on every
mutating request and an `EditBatch` (exact previous bytes) on every result,
which `Workspace::undo` restores under the same revision check.

**Two-phase merge.** Mappings are keyed by skill name, and names live in
`SKILL.md` inside snapshots. So `layers::merge_declarations` merges `repo`
and `replace` declarations (offline, by identity), core ensures each
snapshot and reads each mapped `SKILL.md` name via
`project::skill::validate_mapping_dir`, then `layers::merge_mappings`
merges by name (local beats committed; a local `map` re-enables a name; a
local `disable` removes a committed mapping). Same-layer name collisions are
errors that name both sources.

**Checksums.** `MergedRepo::owner` is the layer that supplied the effective
declaration; only that layer's `SumFile` is passed to `Store::ensure`.
`--frozen` turns an absent entry into `MissingChecksum` before remote content
is accepted. Replacements bypass cache and sums but get the same mapping and
skill validation.

**Sync** (`ops::sync`), per scope (repository view, then user view):
read layers → merge declarations → `Store::ensure` each declared repository
(validating all, mapped or not) → record new checksums in the owning layer →
validate mapped skills and merge by name → `plan_projection` for the enabled
agents → `Linker::reconcile` → refresh `.git/info/exclude` → persist
`SyncStatus` with the input revisions. A failure in one scope is reported in
`SyncOutcome` and recorded as `SyncStatus::Failed`; manifests are never
rolled back by a failed sync. With `SyncRequest::isolate_sources` a
repository that fails to download or name its skills is reported on its own
(`RepoOutcome::Offline` / `Failed`) while the others are placed; the scope
is then `SyncStatus::PartlyFailed` (see "Per-source outcomes" below).

**Effective view.** `project::view::compute_view` takes the agent's
`AgentSpec`, home and repository directories, the managed skills core derived
from the merged manifests, and the ownership records. It reads the
directories the agent reads, attributes owned links to their layer, applies
the agent's `ClashRule`, and returns `EffectiveView` (entries with origin,
location, status, `Loaded`, `TokenEstimate`; totals; unknown sources;
caveats for unknown agent facts, unreadable directories and reserved
names; pending managed skills). Agents that walk parent directories are
read up to the Git work-tree root (the nearest `.git` directory or file),
even above a nested `skill.mod` root. An unreadable `SKILL.md` is an invalid
entry (`SpecViolation::Unreadable`), never a failed view. Core wraps it in
`RepoView` with per-entry `EntryAction`s; the first action of a non-active
entry is the suggested fix.

**Agent table.** `project::agents::AGENTS` is data. Unknown facts are
`Fact::Unknown`, never defaults; every entry's `Verification` currently says
"not yet verified", and must be updated as facts are checked against each
agent's documentation before release.

## Threading model for the GUI

- Core is synchronous. Every operation is `fn(&self, Request, &Task) ->
  Result<Outcome>` and may block on disk or on a `git` child process.
- `Skillmod`, `Workspace`, `Task`, and `ErrorReport` are `Send + Sync`
  (enforced by a compile-time assertion in `skillmod-core/src/lib.rs`), and
  `Skillmod`/`Workspace` are cheap `Clone`s.
- The app never calls core on the UI thread. Pattern:

  ```rust
  let task = Task::new().with_progress(move |e| { let _ = progress_tx.send(e); });
  let cancel = task.cancel_token();        // stored on the view for a Cancel button
  let ws = self.workspace.clone();
  let job = cx.background_spawn(async move { ws.sync(SyncRequest::default(), &task) });
  cx.spawn(async move |this, cx| {
      let result = job.await;
      this.update(cx, |view, cx| { view.apply_sync_result(result); cx.notify(); })
  }).detach();
  ```

  Progress events arrive on the worker thread; forward them through a
  channel (or `cx.spawn` polling) and update entities on the foreground.
- Cancellation: `CancelToken::cancel()` makes the operation return
  `CoreError::Cancelled` at its next checkpoint; running `git` processes are
  killed. Manifests are only written at the end of an operation, after all
  validation, so a cancelled edit writes nothing.
- Concurrency: core serializes mutations per repository within the process.
  The app should still queue operations per repository (one mutation at a
  time, latest-wins for syncs) so the UI state is predictable.
- Watching: create one `core::Watcher` for the app; `watch(Repository(root))`
  for each watched repository and `watch(User)`. Its callback runs on the
  watcher thread; forward events to the UI, then compare
  `Workspace::revisions()` with `Workspace::sync_status()` via
  `SyncStatus::needs_sync` and queue a sync if needed. This also covers
  `git pull` and branch switches, which rewrite `skill.mod`.
- Edits: build `Preconditions` from the `WorkspaceSnapshot` the user was
  looking at; on `CoreError::Conflict`, reload the snapshot and tell the user
  the file changed outside the app. Keep returned `EditBatch`es on an undo
  stack; `Workspace::undo` returns the inverse for redo. After each edit the
  app runs a sync; a sync failure marks the repository unsynced with a retry
  action, and the edit stays written.

## Teams and hand-off

- **Core team** implements `skillmod-store`, `skillmod-project`,
  `skillmod-core`, and `skillmod-cli` against these signatures.
- **UX team** writes screen specs for the desktop app from `design.md`,
  using the data the core API exposes (`WorkspaceSnapshot`, `ViewOutcome`,
  `RepoView`, `EntryAction`, `ErrorReport`, `SyncStatus`, progress events).
  If a screen needs data the API does not provide, the UX team files the
  request with the core team rather than having the app compute it.
- **App team** implements `skillmod-app` from the UX specs, using
  gpui-component for standard controls.

## Testing strategy

**Unit tests** live next to the code (`#[cfg(test)]`) or in each crate's
`tests/`. Port the Go tests module by module, dropping alias-specific cases
(aliases no longer exist) and adding cases for the new rules:

| Go tests | Rust home |
|---|---|
| `internal/modfile/*_test.go` | `skillmod-store` `manifest` (parse, format round-trip, validate per layer, positions) |
| `internal/sumfile/*_test.go` | `skillmod-store` `sum` |
| `internal/repopath/*_test.go` | `skillmod-store` `repo_path` |
| `internal/source/archive_test.go`, `git_test.go`, `source_additional_test.go` | `skillmod-store` `git`, `hash`, `version` |
| `internal/modcache/*_test.go` | `skillmod-store` `cache` (install, idempotence, mismatch, read-only, leases across threads and processes) |
| `internal/engine/engine_test.go` | `skillmod-store` `layers`, `skillmod-core` sync |
| `internal/skill/*_test.go` | `skillmod-project` `skill`, `scan` |
| `internal/linker/*_test.go` | `skillmod-project` `projection`, `git_exclude` (Windows junction tests under `cfg(windows)`) |
| `internal/config/config_test.go` | `skillmod-store` `dirs` |
| `internal/app/manager_test.go` | `skillmod-core` ops |
| `cmd/skillmod/*_test.go` | `skillmod-cli/tests/` (spawn the built binary) |
| `internal/webui/*`, `web/` | not ported; replaced by the GPUI app |

New unit tests to write: version ordering and `select_latest` /
`select_update` tables; pseudo-version construction and parsing;
`merge_mappings` (local map re-enables, local disable removes, same-layer
collision, unused disables); `plan_projection` for every agent combination;
`compute_view` against fixture directories for each clash rule, broken links,
invalid skills, double reads, and unknown sources; `git_exclude::render`.

**Integration tests** build real Git repositories in temporary directories
(`tempfile`) with the system `git`: write `SKILL.md` files, commit, create
semantic and non-semantic tags, move a tag, and use `file://` or absolute-path
sources. Each test sets `SKILLMODCACHE`, `SKILLMODCONFIG`, `SKILLMODSTATE`,
and a fake `HOME` inside its temp directory (or passes `UserDirs`
explicitly via `EnvOptions`) so nothing touches the developer's real
configuration. Run Git with a fixed author, committer date, and
`GIT_CONFIG_NOSYSTEM=1`. Put shared helpers in a `tests/support` module per
crate. Scenarios to cover end to end: `init` → `get --skill` → `sync` →
links exist and are excluded; `--frozen` with and without sums; offline after
a warm cache; a moved tag is rejected; local overlay map/disable; user layer
projected into a fake home; `update` within major and from a pseudo-version;
`tidy`; `verify` detecting each problem kind; `cache gc` dry run and
`--delete`; hooks install/remove preserving foreign hook content; manifest
conflict detection and `undo`.

**App tests.** Keep view logic in plain Rust (view models built from core
types) and unit-test it without a window. GPUI's `test-support` feature can
drive entities headlessly when needed.

**CI.** `.github/workflows/test.yml`, every job on the toolchain from
`rust-toolchain.toml` (`rustup toolchain install --no-self-update`):
- `core`: `cargo fmt --check`, `cargo clippy --all-targets`, and
  `cargo test` for the default members (everything but the app) on macOS,
  Linux, and Windows.
- `app-macos`: clippy and tests for the whole workspace, app included. On
  macOS without full Xcode, GPUI builds because the `runtime_shaders` feature
  is enabled.
- `app-linux`: build, clippy, and tests for `skillmod-app` on Ubuntu, with
  the packages listed under "Linux" below.
- The app is not built on Windows; that's out of scope for now (see
  "Linux" below).

## Toolchain and GPUI pin

- Rust: `rust-toolchain.toml` pins **1.98.1** with `clippy` and `rustfmt`
  (minimal profile). rustup picks it up in the checkout, so `cargo`,
  `cargo clippy`, and `cargo fmt` all use it; CI installs it with
  `rustup toolchain install --no-self-update`, which reads the same file.
  Moving from 1.96 to 1.98.1 needed no code changes: the workspace was already
  clippy-clean under 1.98.1 and every test passes. The code still builds on
  1.96, but 1.96 is no longer what CI checks. Change the pin deliberately
  (and fix new lints in the same change); don't let CI float on `stable`.
- GPUI: `gpui = "=0.2.2"` from crates.io with the `runtime_shaders` feature,
  so Metal shaders compile at runtime and the offline `metal` compiler (full
  Xcode) is not needed. `gpui-component = "=0.5.1"` is the newest
  gpui-component release built on the `gpui` crate 0.2.x.
- Why not gpui 0.3.0 yet (checked 2026-12-09): gpui 0.3.0 (published
  2026-12-09) builds only on a newer compiler than 1.96 (it uses
  `str::trim_prefix` and `drop_guard`), which the 1.98.1 pin now provides.
  The blocker is gpui-component: **no released gpui-component depends on
  `gpui` 0.3.0.** Releases 0.6.0 through 0.13.0 (2026-12-07) depend on
  `gpui-pre`, a separately published snapshot of Zed's GPUI with its own types,
  not on `gpui`. The gpui-component repository (now `longbridge/gpui-kit`)
  moved to `gpui = "=0.3.0"` and `gpui_platform = "=0.3.0"` (with
  `runtime_shaders`) on its main branch in commit `8ee238fc` ("build: migrate
  the default runtime to official standalone GPUI", #4576) after the 0.13.0
  release; that isn't released. Upgrading means waiting for the first
  gpui-component release that contains it, then moving both pins together, adding `gpui_platform` with `runtime_shaders`,
  and migrating the app across eight gpui-component releases of API changes.
  Depending on the unreleased Git commit is possible but not chosen: it would
  pin the app to an unreviewed, moving API.
- Accessibility: gpui 0.2.2 has **no** accessibility API (no AccessKit, no
  roles, labels, or announcements), so screen-reader support isn't possible
  on the current pin; see `crates/skillmod-app/README.md`. gpui 0.3.0 adds
  one, built on AccessKit 0.24, with adapters on all three platforms
  (`accesskit_macos`, `accesskit_windows`, `accesskit_unix` through
  `gpui_platform_*`). Elements opt in through `StatefulInteractiveElement`:
  `.role(accesskit::Role)`, `.aria_label`, `.aria_description`,
  `.aria_value`, `.aria_orientation`, `.aria_numeric_value`, and
  `.aria_min_numeric_value` / `.aria_max_numeric_value` (enough for the
  dividers' separator role, orientation, label, value, and range in spec
  §4.1.4), `.aria_selected`, `.aria_expanded`, `.on_a11y_action`, and
  `.a11y_synthetic_children` for raw `accesskit::Node` edits. A node exists
  only for an element with an element ID **and** a role. There is no
  dedicated announcement call; announcements (spec §4.1.4, §13.4) would go
  through a live-region node set up with raw `accesskit::Node` properties,
  which hasn't been tried. `Window::is_a11y_active` reports whether assistive
  technology is connected, and `Application::new_inaccessible` turns it off.
  Using it requires the gpui 0.3.0 upgrade above, so it's blocked on the
  same gpui-component release.
- Future-incompatibility warnings: the build reports `block v0.1.6` (macOS,
  through gpui 0.2.2) and, on 1.98.1, `proc-macro-error2 v2.0.1` (through
  gpui 0.2.2's `stacksafe`; re-exports the private `proc_macro` crate,
  rust-lang/rust#127909). Both are in dependencies, not our code, and are
  harmless today; the gpui 0.3.0 upgrade is the expected fix.

## Linux

The app builds, passes clippy, and passes all of its headless tests on
Linux (checked 2026-12-10 in an Ubuntu 24.04 container, arm64, on the pinned
toolchain: 128 app tests, and every core and CLI test). CI runs the same on
`ubuntu-latest`, x86_64, which has not been seen running yet. gpui 0.2.2
compiles both its X11 and Wayland back ends (its default features); the app
doesn't change that.

- **To build and test** (Debian/Ubuntu package names), besides a C compiler
  and `pkg-config`: `libxcb1-dev`, `libxkbcommon-dev`,
  `libxkbcommon-x11-dev`. These are the only system libraries the app links:
  libxcb (x11rb's XCB connection) and libxkbcommon/libxkbcommon-x11
  (keyboard). Nothing else is needed at build time: Wayland
  (`wayland-sys`), fontconfig (`source-fontconfig-dlopen`), and Vulkan
  (`ash`) are loaded at run time, and FreeType is compiled from source by
  `freetype-sys` when no system copy is found (`libfreetype-dev` makes it
  use the system one). The tests use GPUI's test platform, so they need no
  display server, GPU, or fonts.
- **To run the app**, additionally: a Vulkan loader and driver (`libvulkan1`
  plus `mesa-vulkan-drivers` or the GPU vendor's), `libfontconfig1` and at
  least one font, `libwayland-client0` on Wayland, and an X11 or Wayland
  session. In the container, under Xvfb with Mesa's llvmpipe Vulkan driver,
  the app starts and maps its 1280×800 `Skillmod` window and keeps running,
  but the captured window was black: rendering on Linux hasn't been seen
  working yet, on real hardware or otherwise.
- **libc cap.** gpui 0.2.2 depends on `xattr` 0.2.3 (through
  `gpui_http_client` → `zed-async-tar`), which uses `libc::ENOATTR`. libc
  0.2.190 removed that constant on Linux, so with a newer libc the app
  doesn't compile there (macOS still has the constant). `skillmod-app`
  therefore declares `libc = ">=0.2.183, <0.2.190"` for Linux. Cargo
  resolves one libc 0.2.x for the whole lockfile and every target, so the cap
  holds libc at 0.2.189 everywhere, and with it `mio` at 1.2.4 and
  `getrandom` 0.4 at 0.4.3 (their newer releases need libc 0.2.190). Remove
  the cap when the gpui upgrade drops `xattr` 0.2.
- **Shortcuts.** `actions::bind_keys` binds the "⌘" shortcuts to Ctrl off
  macOS. Tests that type shortcuts must use GPUI's `secondary-` modifier
  (⌘ on macOS, Ctrl elsewhere), not `cmd-`, or they fail on Linux. The
  app's tests all use `secondary-` (including `alt-secondary-` and
  `ctrl-secondary-`); keep it that way in new tests.
- **Tests as root.** A few tests make a directory read-only to force a write
  failure; root ignores that, so run the app tests as a normal user (as CI
  does) when testing in a container.
- Linking the debug test binaries with GNU `ld` (the default on arm64 Linux)
  can take several GB of memory each; in an 8 GB container, use
  `cargo test --jobs 1` for `skillmod-app` (with `--jobs 2` the linker was
  killed for lack of memory on 2026-12-10). x86_64 Linux links with
  `rust-lld` by default and uses less.

**Windows.** The app has not been built on Windows, and CI doesn't try;
Windows app support is out of scope for now. The core and CLI are built and
tested on Windows by the `core` job.

## Decisions taken where design.md is silent

These are the conservative choices the API encodes. Each is also listed as
an open question for the spec owner.

- Every layer's manifest requires `skillmod 1`; `module` is accepted only in
  the committed `skill.mod`.
- `disable` has no effect in the user layer. The CLI offers no `--user` for
  `disable`, and `Workspace::disable` with `Layer::User` is refused with
  `InvalidRequest`. A `disable` line written by hand into the user
  `skill.mod` is parsed and ignored with a warning. A `disable` that matches nothing is
  reported as unused. A layer may not both map and disable the same name:
  `map`/`disable` refuse rather than silently removing the other line.
- `Manifest::format` sorts mappings by `(repo, dir)` because names are not in
  the manifest; core writes with `format_with_names` (name order) when every
  mapping's name is known from the cache, and falls back to `(repo, dir)`
  otherwise.
- `get` downloads the snapshot and records its checksum in the target layer's
  sum file, as `go get` does. `<repo>@none` removes the layer's declaration,
  mappings, and replacement, and adds no `disable` lines.
- `update` with no layer flags updates each declaration in the layer that
  declares it (repository and local inside a repository; user outside one).
- On first use, if no agent's user configuration directory exists, the
  enabled-agent list is persisted empty and sync reports that no agents are
  enabled. Nothing is guessed.
- Relative `replace` paths are relative to the manifest's directory.
- `tidy` on the committed layer keeps a declaration that only a local
  mapping uses, because both belong to the same view.
- Hooks: skillmod adds or removes only its own marked block in an existing
  hook script; it never replaces a foreign hook. The block goes at the end,
  or just before a final `exec cmd ...`/`exit` line that would keep it from
  running. Install refuses (`InvalidRequest`, both hooks untouched) a hook
  whose shebang names something other than a POSIX shell (Python, Node,
  ...; no shebang counts as `sh`) and a hook that is a symbolic link without
  the block; remove edits a linked hook's target and keeps the link.
  Installing over a hook that has the block but lost its executable bit
  restores the bit (`HookChange::MadeExecutable`).
- Adopting an unmanaged skill never deletes it; with `move_aside` the copy is
  moved to `<state>/backups/<workspace>/<timestamp>/<name>` (outside every
  directory an agent reads) so the managed link can take its place. Across
  volumes the folder is copied next to the backup path and the original
  removed only after the copy is complete; if the move fails, the manifest
  and sum edits are undone before the error is returned.
- macOS directories: cache `~/Library/Caches/skillmod`, config
  `~/Library/Application Support/skillmod`, state
  `~/Library/Application Support/skillmod/state`.
- Context cost: `ceil((bytes(name) + bytes(description) + 16) / 4)` tokens,
  always labelled as an estimate.
- `get` and `map` record checksums in the sum file of the layer that owns the
  declaration. `--frozen` checks only that owning layer's sums; another
  layer's sum for the same version neither satisfies nor vetoes it.
- The user layer is independent and does not inherit a `--git` source from
  the repository layers; `get --user` without `--git` for a repository the
  user layer does not declare fails with `GitUrlRequired`. `get --local`
  inherits the committed declaration's source.
- `<repo>@none` leaves the layer's sum lines in place; `tidy` prunes them.
- `sync` with no enabled agents warns and removes previously owned links
  instead of failing.
- `sync` skips a scope that has no manifests and owns no links, so running
  it in an unrelated repository writes nothing (not even
  `.git/info/exclude`).
- `skillmod init` writes `skill.mod` in the current directory.
  `Skillmod::open` walks up from the start directory to the first
  `skill.mod` (never treating the config directory as a project), stopping
  at the Git work-tree root; without Git it walks to `/`. Without a
  `skill.mod` it uses the work-tree root, else the user layer only.
- `cache gc` treats as reachable: every owned link target, every root in
  ownership records, `*.reach.json` records, watched repositories, and the
  user manifest. Roots that no longer exist are skipped. Any unreadable
  record blocks `--delete` with `UnsafeCacheDeletion`. Operations that
  ensure snapshots and then write manifests, links or the reachability
  record (`sync`/`download`, `get`, `map`, `update`, `trust`, `change_url`)
  hold a shared cache lease until that record is written, so a
  concurrent `--delete` (exclusive lease) never removes what they just
  ensured. Acquiring the exclusive lease also removes `.install-*` staging
  directories left by killed installs.
- Snapshots are the committed bytes: before `git archive`, every mirror gets
  `info/attributes` = `* -export-subst -export-ignore -filter -text -eol
  -ident -working-tree-encoding`, which overrides the repository's
  `.gitattributes` and the user's `core.attributesFile` (no LFS or other
  filter drivers, no ref-dependent `export-subst`, no `export-ignore`).
- Mirrors: stale `*.lock` files left in a mirror by a killed Git are removed
  under the mirror lock before each fetch (automatic maintenance runs in the
  foreground, under that lock). Clone staging directories are named
  `.<mirror>-clone-*`, and the next clone of that source removes leftovers.
  Waiting for the mirror lock or a cache lease stops when the task is
  cancelled.
- The hook block runs `skillmod sync` only when `skillmod` is on `PATH`, and
  never fails the Git operation (`|| echo ... >&2`).
- A repository that fails during an isolated sync keeps its links from the
  previous sync (they still point at its old cached version); new mappings
  of that repository are not placed until it syncs.
- Changing a URL only rebinds the shared cache entry; another repository or
  layer still declaring the old URL rebinds it back on its next online sync
  (same content, so harmless), and fails offline with `SourceMismatch`.
- Adopt's move-aside copy is renamed `<dir>.skillmod-adopted-<unix-ts>`
  next to the original, i.e. still inside the agent's skills directory;
  agents may see it as a second skill until the user deletes it.

## Implementation notes (core and CLI)

API additions beyond the original sketch, all additive:

- `Workspace::is_git()`, `Workspace::replacement_dir_for(layer, typed, cwd)`
  (the path a `replace` line would store: relative to the root for
  repository-scoped layers, absolute for the user layer).
- `Skillmod::git_program()`, `Skillmod::limits()`; `Watcher::debounce()`.
- Every edit outcome (`GetOutcome`, `MapOutcome`, `DisableOutcome`,
  `ReplaceOutcome`, `UpdateOutcome`, `TidyOutcome`, `MoveOutcome`,
  `AdoptOutcome`) derives `Serialize` for `--json`.

Internals the app can rely on:

- Mutations on one workspace are serialized by a per-root lock (plus a
  `user` key for the user layer and a `watched` key for the watched list); a
  mutation touching both takes the root key first. Each key is an
  in-process lock plus, best effort, an OS file lock on
  `<state>/locks/<sha256(key)[..32]>.lock`, so the CLI and the app (or two
  terminals) syncing one repository do not race on its ownership record.
  Revision preconditions still detect edits made by anything else.
- A multi-file edit (manifest plus sums) is written file by file with
  revision checks; on any failure the files already written are restored
  and the error is returned. Edits to `skill.local.mod` refresh the
  `.git/info/exclude` block immediately.
- `.git/info/exclude` patterns are anchored at the Git work-tree root and
  the file is shared by linked worktrees. A skillmod root at the top of the
  main worktree uses the plain `# BEGIN skillmod` block; a root below the
  work-tree root or in a linked worktree gets its own block labeled with its
  absolute path (`# BEGIN skillmod /abs/root`), whose entries carry the
  root's prefix. Other roots' labeled blocks are kept; one whose root no
  longer exists is dropped on the next write.
- Reachability records keep the Go format:
  `<state>/projects/<sha256(root)>.reach.json` =
  `{"version":1,"repo_root":"...","links":{}}`. Sync status lives at
  `<state>/app/sync/<sha256(root or "user")>.json`; watched repositories at
  `<state>/app/repositories.json`.

CLI:

- Exit codes: 0 success, 1 failure or problems found (`sync`/`verify`),
  2 usage error, 130 interrupted. Errors print `skillmod: <message>` and a
  `hint:` line from `ErrorReport` when there is one.
- Ctrl-C cancels the running task; a second Ctrl-C exits at once (Unix:
  a `SIGINT` handler; Windows: a console control handler that also treats
  Ctrl-Break this way and leaves close/logoff/shutdown to the default).
- `skillmod app [path]` launches `skillmod-app`, found via `SKILLMOD_APP`
  (an override added for tests and packaging), next to the `skillmod`
  executable, on `PATH`, or in a macOS app bundle.
- `replace` accepts `=>` as a separate argument or attached
  (`=>local`, `"=> local"`).
- End-to-end tests live in `crates/skillmod-cli/tests/` (`e2e.rs`,
  `go_ported.rs`, shared `support/`); core-level app flows
  (preconditions, undo/redo, move, adopt, versions, sync status,
  cancellation) in `crates/skillmod-core/tests/ops.rs`, and the next app
  features (URL change, teammate preview, trust, per-source sync, hooks
  status, version catalog, commit pins) in
  `crates/skillmod-core/tests/app_features.rs`. Both share the fixture in
  `crates/skillmod-core/tests/support/mod.rs`.

## Core support for the next app features

All additive unless marked **changed**. Each item names what it is for.
The app uses `change_url`, `teammate_preview`, `untrusted_sources`/`trust`,
`hooks_status`, `isolate_sources` (every sync), `frozen_committed` (every
sync; an edit to the team's declarations records its own checksum when it
writes `skill.mod`),
`DiffRequest::from_git`, and `ErrorReport::git`. It does **not** use
`version_catalog` or `resolve_commit` yet: its version picker still lists
versions with `Workspace::versions`, so it has no "Other tags" section and
no commit pin (see `crates/skillmod-app/README.md`).

**Errors.** `ErrorKind::Auth` (**changed**): Git authentication failures
(`GitFailure::Auth`) now report `Auth` instead of `Network`; host-key
failures stay `Network`. New `CoreError::UrlContentMismatch` and
`CoreError::NoRecordedChecksum` report `ErrorKind::Checksum` with no
`layer`, so they are not mistaken for a missing checksum that "trust" can
fix. `ErrorReport::git: Option<GitAccess>` (omitted from JSON when absent,
so older reports still deserialize) refines a Git failure from Git's own
output: `RepositoryNotFound`, `SignInNeeded`, `Refused`, `UnknownHost`,
`HostKeyChanged`, `HostKey`, `Unreachable`, `Other`. A local path that holds
no repository (`repository '...' does not exist`) is `RepositoryNotFound`
and kind `NotFound`, not a retryable network error. Git prints the same text
for a refused SSH key and for no key loaded, so those are both `Refused`.

**Diff across URLs** (Change Git URL review). `DiffRequest::from_git`
gives the base its own Git URL (the declared URL) while `git` is the new
URL, so the review compares the current version at the old URL with the
chosen version at the new one. `from: Some(VersionQuery::None)` diffs
against an empty base: every file and skill of `to` is added, and the
result's `from` repeats `to` (used when the old URL can't be reached, and
for a new source's Trust review).

**Change a Git URL** (`ops::source`, UX §8.8). `Workspace::change_url(
ChangeUrlRequest { repo, layer, git, offline, expect })` keeps the pinned
version and moves the layer's declaration to the new URL only if the new URL
serves exactly the recorded tree:

1. the expected hash comes from the layer's sum file, else from a cached
   copy bound to the old URL (`ChecksumProof::SumFile` / `DownloadedCopy`);
   with neither it is `NoRecordedChecksum` and nothing is fetched;
2. the version is resolved on the new URL (same tag, or the pseudo-version's
   commit) and fetched; a different tree hash is `UrlContentMismatch` and
   nothing changes (manifest, sums and cache);
3. the merged view is checked with the new declaration, the sum is recorded
   when the proof was the downloaded copy, the cache entry is rebound
   (`SnapshotCache::rebind`), and the manifest is written under the
   preconditions; a failed write undoes the rebind.

`ChangeUrlOutcome` reports the proof, the `CacheBinding` (`Rebound`,
`Installed`, `Unchanged`), the other layers still declaring the old URL
(`still_on_old_url`) and the `EditBatch` for undo. `get <repo>@<current
version> --git <new URL>` with no skills or dirs delegates here and returns
`RepoChange::SourceChanged { from }`.

The cache binds each `(repo, version)` to one URL. When a declaration's URL
differs from the cached copy's (after an undo, a teammate's URL change, or
another repository still on the old URL), `Store::ensure` (**changed**) now,
online only, fetches the version from the declared URL and rebinds the
cached copy if the trees are identical (`Ensured::rebound`,
`ContentSource::Cache { rebound }`). Offline, or with different content, it
is still `SourceMismatch`.

**Teammate preview** (`ops::preview`, UX §5.4.1).
`Workspace::teammate_preview(TeammatePreviewRequest { agents })` returns one
`project::view::TeammateView` per agent: an `EffectiveView` built from the
committed layer only (no local or user layer, no user-level directories,
extra sources listed as unknown) plus the folders committed to Git at
`HEAD` (`git ls-tree`). Managed skills appear as planned entries at the
project directories a teammate's sync would link; a committed folder at a
planned path is reported in `collisions` and wins. Untracked folders and
links owned by this machine's other layers are listed in `left_out`;
committed skills not yet downloaded in `not_downloaded`. `tracked_known`
is false outside Git or before the first commit; then no folder is shown.

**Per-source trust** (`ops::trust`). `Workspace::untrusted_sources()`
(offline, no writes) lists each declared repository whose owning layer has
no checksum line, with the hash of an already downloaded copy if there is
one, its mapped skill names and its URL. `Workspace::trust(TrustRequest {
repo, layer, offline, expect })` records that one repository's checksum
(from the cached copy, else downloading) and nothing else; `recorded` is
false if a line was already there.

**Per-source outcomes** (offline and partial-failure banners, §9.1).
`SyncRequest` gained `isolate_sources` and `frozen_committed` (both default
false, so existing callers keep the old behavior; the CLI sets
`isolate_sources`). Each `SyncedRepo` has a `RepoOutcome`: `Ok { source }`,
`Offline { failure }` (kind `Offline`, or retryable `Network`) or
`Failed { failure }`; `RepoFailure` carries the `ErrorReport`, the mapped
dirs that were skipped, and `kept`: skill names whose links from the
previous sync were left in place (still existing, owned, pointing into that
repository's cache or replacement). Unused-`disable` warnings are
suppressed while a repository failed. `SyncOutcome::failed_repos()`,
`connectivity()` (`Online` if anything was fetched, `Offline` if a source
was unreachable and nothing was fetched, else `Unknown`) and
`ScopeSync::is_partial()` summarize it. The persisted status is
`SyncStatus::PartlyFailed { at, failures: Vec<SourceFailure>, revisions }`.
`frozen_committed` makes only repository-owned declarations frozen, so an
automatic sync never trusts a teammate's new source silently while the
user's own layers keep recording sums. `UpdateOutcome::failed` lists
sources whose versions could not be listed during a dry run; applying an
update still fails as a whole.

**Hooks toggle.** `Workspace::hooks_status()` → `HooksStatus { state:
Installed | PartlyInstalled | NotInstalled, foreign, dir, hooks:
Vec<HookFile> }`; each `HookFile` says whether it exists, has skillmod's
block, has other content, and is executable. CLI: `skillmod hooks status`.
Install then remove is byte-identical: when an existing hook lacks a final
newline, install adds one and marks it in the block's first line
(`# BEGIN skillmod (added a newline above)`), and remove takes that newline
away with the block.

**Version picker** (§8.2/§8.3). `Workspace::version_catalog(
VersionCatalogRequest { repo, git, offline, filter })` lists every commit
tag as a `VersionChoice { tag, kind: Stable | PreRelease | OtherTag, pin,
current, other_major }` (other tags pinned as pseudo-versions), filtered by
`VersionFilter { search, kinds }` (search matches tag, version, or a commit
prefix of 4+ hex digits; `total` is the unfiltered count). `latest` says
which rule chose it (`NewestStable`, `NewestPreRelease`, `Head`);
`update_candidate` is what `update` would pick. `Workspace::resolve_commit(
CommitPinRequest { repo, git, commit, offline })` turns a full 40- or
64-digit commit ID into a pin, looking in the snapshot cache, then the local
mirror, then (online) the source (`PinSource`); short IDs are refused.
`VersionsRequest` is unchanged because the app builds it literally.

**Agent table v3.** `ExtraSourceKind::AccountSynced` (Claude's
account-synced skills, previously `Managed`) and `ExtraSourceKind::Mcp`
(Claude's MCP skills, previously `Plugin`); Copilot's "VS Code extensions or
MCP servers" entry is split into a `Plugin` and an `Mcp` entry.

**Store.** `GitSource::list_tags` / `Store::list_tags` → `TagInfo { name,
semantic, pin }` for every tag on a commit except pseudo-version-shaped
ones, sorted by name; `list_versions` is its semantic subset, newest first.
Offline, a version or commit missing from the local mirror is
`StoreError::Offline` (**changed**, was `NotFound`), since the source may
have it. `SnapshotCache::rebind(snapshot)` installs, or rebinds an existing
entry with an identical tree to the snapshot's URL (rewriting only
`metadata.json`), or fails with `ChecksumMismatch`; `undo_rebind` restores
the previous binding.

**CLI output changes.** `sync --json`: each repository is now
`{ repo, owner, version, outcome: { state: "ok" | "offline" | "failed", ... } }`
(**changed**; was `source` at the top level). Text `sync` prints `could not
reach` / `could not sync <repo> <version>` with the reason and any kept
links, and exits 1. `update --dry-run` prints sources it could not check.
`get` prints `changed the Git URL of ...` for a URL change.

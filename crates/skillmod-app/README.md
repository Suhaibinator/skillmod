# skillmod-app

The Skillmod desktop app: a GPUI front end (gpui 0.2.2, gpui-component 0.5.1)
over `skillmod-core`. The UX contract is [`docs/ux/spec.md`](../../docs/ux/spec.md).

```sh
cargo run -p skillmod-app -- [path]
cargo test -p skillmod-app        # unit tests and headless GPUI window tests
```

## Resizable panes

The sidebar, the inspector (docked or slide-over), and the review's file list
and diff are separated by dividers (spec §4.1.1–§4.1.5). There is one divider
component, `divider.rs`. Its arithmetic is in `layout.rs`: fitting the panes to
the window, the squeeze order, limits, snapping, collapsing, keyboard steps,
and the saved layout. That file has no GPUI dependency and is unit-tested.
`tests/panes.rs` drives real pointer, key, and window-resize events through a
headless window and checks the laid-out pane bounds (checklist items 3 and
72–88).

The layout is one value for the whole app. It is stored in the app's user state
(`<state>/app/ui.json`, key `layout`), together with the window frame. It is
never written to `skill.mod`, `skill.local.mod`, any `skill.sum`, or
`settings.toml`.

## Settings window (§16, §16.1)

Settings is its own window, not a sheet: Skillmod ▸ Settings… (`⌘,`), the
palette's `Settings…`, and the deep links (a repository's `Repository
Settings…`, an agent's ⓘ, `Clean Up Downloads…`) all open it.
`settings.rs` holds it. There is only ever one: opening it again brings the
same window forward on the requested tab (`SettingsState::window`,
`SettingsState::opened` counts real opens for the tests). It is 680×560, not
resizable and not minimizable (GPUI's `is_resizable`/`is_minimizable`
window options; the platform decides how the title bar shows that, and it
hasn't been looked at on screen). It opens centred over the main window, a
third of the way down, then where it was last left (`settings_origin` in
`<state>/app/ui.json`, kept on screen). The last tab is kept there too
(`settings_tab`). Closing it (`⌘W` or the close button) keeps nothing open;
`Esc` closes only a confirmation on it.

The window renders from the same app entity as the main window, so both
always show the same state. The main window is never covered or dimmed.
Workspace shortcuts (`⌘R`, `⌘N`, …) don't run while Settings is the key
window; `⌘,`, `⌘O`, `⇧⌘R`, and `⌘K` do (`⌘O` and `⌘K` bring the main
window forward first). Confirmations raised from Settings (an agent's F15
confirmation, deleting downloads) are sheets on Settings
(`SettingsState::sheet`). A failed save shows `Couldn't save settings:
{reason}` with Try Again at the top, and `settings.toml` changed outside
Skillmod shows the reload strip.

Limits: GPUI 0.2.2 can't put a check mark on a menu item, so the
Repository menu's hooks item reads `Sync After Git Checkout and Pull: Turn
On`/`Turn Off`, and `Repair Git Hooks` when only some hooks have
Skillmod's lines. On opening, keyboard focus is on the window itself (so its
shortcuts work at once, and `Tab` moves to the tab bar), not on the tab's
first control.

## Preview as a teammate (§5.4.1)

`preview.rs`. View ▸ Preview as a Teammate (`⌥⌘P`), the scope menu, or the
palette start it on the Skills tab of a repository. It uses core's
`teammate_preview`: only `skill.mod` and `skill.sum` as they are on disk and
committed skill folders, nothing from Only me here, skill.local.mod, or
untracked folders. Skills a teammate would need that aren't in the download
cache are downloaded into the cache only (`download` with `frozen`,
`repo_only`, `skip_user`, `isolate_sources`); no file in the repository or
the agents' folders is written, which `tests/batch2.rs` checks by bytes and
modification times. Offline, they show as `Not downloaded yet`. The screen
is read-only: no ⋯ or context menu, no Add Skills, no fix buttons, no
checksum banner, and the inspector shows only the status card, Who gets it,
and Comes from, ending with `Actions are off while you preview.` `Esc`,
`⌥⌘P`, Stop Preview, the Sources tab, and switching workspace stop it and
restore the scope and selection. Agent tab counts follow the preview; the
sidebar indicator doesn't.

## Git hooks toggle (§16.2)

`hooks.rs`. Each repository in Settings ▸ Repositories has a `Sync after git
checkout and git pull` checkbox (mixed when only one hook has Skillmod's
lines, with Repair), and Repository ▸ / the palette have the same toggle for
the current repository (with a toast). It calls core's `hooks`, which adds
or removes only the `# BEGIN skillmod` … `# END skillmod` block. The other
lines of an existing hook are kept byte for byte: if that hook didn't end in
a newline, core adds one and marks it (`# BEGIN skillmod (added a newline
above)`), and removing the block takes that newline away again. The row also tells you when
`core.hooksPath` points somewhere else (when Skillmod can't install there or
the folder doesn't exist), when the repository has more worktrees, and when
`skillmod` isn't on `PATH`. Hooks aren't on the undo stack.

## Accessibility (§13.4, §13.5)

GPUI 0.2.2 has no platform accessibility API, so **nothing is exposed to
screen readers**. Exactly what's missing:

- Roles: no list, list item, tab, tab list, group, separator, checkbox,
  button, or dialog role is set on any element.
- Names: no accessible name on any element, including the icon-only
  buttons. Their tooltips (`Hide Sidebar (⌃⌘S)`, `More actions for review`,
  `Copy Git URL`, …) are the only visible text.
- Values and states: no checked/mixed state (agents, hooks, Add Skills
  checkboxes), no selected state on rows or tabs, no expanded state on
  groups, no value or range on the dividers.
- Announcements: nothing is spoken.
- Keyboard-focus tooltips: gpui-component 0.5.1 tooltips appear on hover
  only, so the 500 ms tooltip on keyboard focus (§13.5) doesn't appear.

What the app does compute, so it can be connected once GPUI supports it,
lives in `a11y.rs` and is tested:

- Labels from the view model: sidebar rows (`product, 2 need attention: …`),
  agent tabs (`Claude Code, loads 7 skills, needs attention`), group headers
  (`Team, 7 loaded, 1 not loaded`), skill rows (`Row::a11y`, `review,
  loaded, Team, acme/tools v1.0.0`), the hooks checkbox, Add Skills
  checkboxes, and every icon-only button's label, shortcut, and pressed
  state (`a11y::IconButton`), and the version picker's rows
  (`picker::row_a11y`, from `a11y::version_option` / `version_section`).
- Announcements: the `Announcer` queues polite and assertive announcements
  at least 300 ms apart, and a newer announcement replaces a queued one of
  the same kind. It covers sync results (not automatic syncs that
  succeed), toasts, undo/redo, filter results 500 ms after typing stops,
  agent tab changes, preview started and stopped, going offline and coming
  back online, trust results, inline sheet errors (assertive), sheet
  lookups (`Found 4 versions.`, `Comparison ready: 3 skills change.`), hooks
  on/off, and the dividers' `Sidebar hidden`-style announcements and values.
  "Delivering" one appends it to `Announcer::spoken`, which the tests read
  (`tests/batch2.rs`).

gpui 0.3.0 adds an AccessKit-based API (`.role`, `.aria_label`,
`.aria_value`, `.aria_orientation`, numeric min/max/value). Moving to it is
blocked on a gpui-component release built on gpui 0.3.0. See
`docs/architecture.md` ("Toolchain and GPUI pin").

## Known limitations

- **Screen readers (spec §4.1.4, §13.4, §13.5).** See "Accessibility"
  above: nothing reaches VoiceOver, Narrator, or Orca yet.
- **Reduce motion (spec §12.7).** GPUI 0.2.2 doesn't expose the system's
  Reduce motion setting, so on macOS the app reads
  `NSWorkspace.accessibilityDisplayShouldReduceMotion` itself
  (`platform::reduce_motion`) each time a pane motion starts; with it on,
  showing, hiding, and resetting panes (the review divider included) are
  instant. Other platforms always animate. Tests turn the system lookup off
  (`Panes::follow_system_motion`) and drive `Panes::motion` directly.
- **Cursors.** GPUI 0.2.2 has every cursor the spec names: `ResizeLeftRight`,
  `ResizeUpDown`, and the one-way `ResizeLeft`, `ResizeRight`, `ResizeUp`, and
  `ResizeDown` (P2). None had to be substituted. The headless test platform
  can't report which cursor is showing. Each frame records what render handed
  to GPUI (`Panes::drawn`): every hit area's cursor and the capture layer's
  cursor during a drag (one-way at a limit), and the tests check those. The
  cursor actually shown on screen hasn't been checked by eye.
- **Scrollbars next to dividers.** The panes use GPUI's plain scroll
  containers, which draw no scrollbars. So no scrollbar sits under a hit area,
  and no 4 px inset is needed.
- **Reviews.** The review divider is used where the app shows a file's diff,
  which is Change Version (§8.3). Change Git URL (§8.8) reuses the Change
  Version sheet, so its review has the same divider, file list, and diff pane.
  Core can't compare two URLs yet (`DiffRequest` takes one `git`), so when the
  current version can't be fetched from the new URL under the same name, the
  sheet lists what the chosen version contains and says it couldn't compare.
  The Trust and Record Checksum sheet (§9.5) shows the per-skill review lines
  (`Changed · n files (+a −b)`, `No changes`, `New`) and the real `skill.sum`
  line, but not yet the file list and diff pane; Show Differences in Manage
  with Skillmod (§8.6) is P1. Checklist items 86, 102, and 111 are therefore
  met in part.
- **Window frame and quitting.** The frame is saved 500 ms after the window
  stops moving or resizing. The layout and frame are also saved when the app
  quits and when the window closes (the close button drops the view, which
  saves), so a keyboard resize still inside its 500 ms pause isn't lost.
- **Title-bar toggles.** The window keeps the standard macOS title bar, so the
  `panel-left` and `panel-right` buttons sit in a 36 px toolbar below it, not
  directly after the window controls as in the wireframe. Moving them needs a
  transparent title bar and a visual check, which hasn't been done.
- **Slide-over.** The area of the main pane the slide-over covers isn't
  dimmed (it stays live): a press there closes the slide-over, and clicking
  another row selects it and opens the slide-over on it (decision 22). A 1 px
  left border, drawn over the edge so it takes no width, and a shadow mark it
  as floating. The sidebar is never covered. `⌘I` in an open slide-over
  closes it for the current selection, like `✕` and `Esc`, without hiding the
  inspector for later; View ▸ reads `Close Inspector` while it is open
  (decision 21). With a skill selected and the inspector hidden or closed,
  the inspector toggle shows an accent dot and the tooltip `Show Inspector for
  "{name}" (⌘I)` (decision 25).
- **Batch 1 stopgaps (core gaps).** Git access errors (§9.6) are classified
  from core's `ErrorReport::git` (`GitAccess`: repository not found, sign-in
  needed, refused, unknown host, host key changed, unreachable), the URL's
  scheme, and, for a local path, whether the folder exists. *SSH key not
  loaded* still can't be told apart from a refused key (Git prints the same
  thing). Core doesn't announce connectivity changes
  (D28): while offline the app retries one waiting repository every 30 s.
  Trust downloads the version through `diff` (core's `trust` has no
  download-only mode). The version picker (§8.2, `picker.rs`) has search,
  *Latest*, *Stable* (5 then `Show {n} more`), collapsible *Pre-releases*,
  chips, the downloaded mark, the choice notes, and ↑/↓/Home/End/Enter/Esc
  from its search field; `⌘Enter` applies Change Version and Change Git URL.
  Not built yet: *Other tags* (the list comes from core's `versions`, not
  `version_catalog`), *Pin a specific commit…* (§8.2.1), the loading
  skeleton and 10 s line, and the offline/error *Downloaded on this computer*
  states.

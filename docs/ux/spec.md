# Skillmod desktop app — UX specification

Owner: UX team. Audience: the app team (`skillmod-app`) and, for the data
requests in §14, the core team.

This spec is derived from [`../design.md`](../design.md), the product
contract. Where this document and `design.md` disagree, `design.md` wins and
this document must be fixed. Open questions for the spec owner are collected in
§15. Decisions where this spec deliberately departs from review feedback are in
§18. The handoff contract for the app team is §19 (acceptance checklist).

Revision 2 addresses the usability review: format problems block selection,
adopt backups leave the agents' folders, Skillmod's own merge rule ("Replaced
for you") is separated from agent clash rules, uncommitted team changes are
shown persistently, automatic sync never writes the committed `skill.sum`, and
the scope labels were renamed so they differ at the first word.

Revision 3 makes every pane resizable: dividers, limits, the order in which
panes give up space, pointer and keyboard interaction, and what is remembered
are in §4.1.1–§4.1.5, with checklist items 72–88 and design decisions 11–19.

Revision 4 (2026-12-09) is the handoff for the next build round. It completes
eight features: Change Git URL (§8.8), Preview as a teammate (§5.4.1),
trusting team checksums one source at a time (§9.5), offline and
partial-failure banners (§9.1), the Git hooks toggle (§16.2), Settings as its
own window (§16), screen-reader labels and announcements (§13.4–§13.5, mostly
deferred because GPUI 0.2.2 has no accessibility API), and the full version
picker (§8.2–§8.3). It brings agent facts in line with the re-verified
`design.md` §Agents (organization-managed skills, nested folders, reserved
names, Cursor's and Copilot's folders, account-synced and MCP skills; §5.3.1,
§5.5, §5.8), adds one table of Git access errors (§9.6), and settles the GUI
engineer's six open questions (§18, decisions 20–25). New checklist items
start at 89; items 11 and 16 are replaced, and items 86 and 88 are narrowed
(§19). Item 37's quoted phrase follows the new §9.6 wording.

---

## 0. How to read this spec

- **Copy is exact.** Text in `code style` or in quotes inside wireframes is the
  literal UI string. `{braces}` are placeholders. Do not paraphrase copy;
  propose changes to the UX team instead.
- **Wireframes are structural**, not pixel-accurate. Spacing and type come from
  §12.
- **Shortcuts** are written for macOS (`⌘`). On Linux and Windows, `⌘` is
  `Ctrl` and `⌥` is `Alt`.
- **Priority tags**: **P0** required for the first usable build; **P1**
  required before release; **P2** desirable.

---

## 1. Design principles

1. **Answer the question first.** Opening a repository shows, for one agent,
   the list of skills that agent will load there and where each one comes from.
   Everything else is reached from that list.
2. **Plain words in the primary UI.** The user never needs to know the words
   "layer", "projection", "overlay", "mapping", "replace", or
   "pseudo-version" to use the app. File names (`skill.mod`,
   `skill.local.mod`) are shown as secondary text so that people who know the
   CLI can orient themselves, never as the only label.
3. **Who gets it is the main organizing idea.** Every skill answers "who gets
   this?": *the team*, *only me here*, *me everywhere*, *found in a folder*,
   or *a place Skillmod can't see into*.
4. **Color means status, nothing else.** Origin is shown with icons and words.
   A healthy list is calm and mostly monochrome; color appears only where
   something needs attention.
5. **Show, don't hide.** Inactive, hidden, duplicate, broken, invalid, and
   unknown things stay in the list with a reason. Nothing the agent might load
   is ever omitted.
6. **Every edit is visible, confirmable where it matters, and undoable.**
   Edits that affect teammates say so before they happen — on the button that
   performs them, not only in a toast afterwards. Nothing writes a committed
   file without a user action that names that file.
7. **Never overwrite what someone else wrote.** If a file changed outside the
   app, the app stops, shows the change, and lets the user retry.
8. **Explain the agent's rules, don't impose ours.** When an agent resolves a
   clash in its own way, the app names the rule and its source; it doesn't
   pretend Skillmod decided. When Skillmod's own rule decides (an *Only me
   here* skill replacing the team's skill of the same name), the app says it
   is Skillmod's rule and never dresses it up as an agent rule.
9. **Team means committed.** A team change is not shared until the user commits
   it. Until then the app says so persistently, not just once.

---

## 2. Vocabulary (UI term → contract term)

The app uses only the left column in primary UI. The right column may appear in
tooltips, "Technical details" disclosures, and error details.

| UI term | Meaning (contract term) | Icon (§12.6) |
|---|---|---|
| **Team** — "Everyone who clones this repository, once you commit skill.mod and skill.sum" | repository layer, `skill.mod` / `skill.sum` | `users` |
| **Only me here** — long form "Only me, in this repository. Never committed." | local layer, `skill.local.mod` / `skill.local.sum` | `user` |
| **Me everywhere** — long form "Me, in every repository on this computer" | user layer, `<config>/skill.mod` | `globe` |
| **Found in folder** — "Not managed by Skillmod" | unmanaged project / user / parent / nested-folder entry, and organization-managed or admin skills in a folder Skillmod can read | `folder` |
| **Managed by your organization** — "Set up by your organization's administrator. Skillmod can't change these." | Claude Code enterprise (managed settings directory) and Codex admin (`/etc/codex/skills`) skills; shown under *Found in folders* when readable, otherwise a place under *Can't be inspected* | `building` |
| **Nested folder** — "A skills folder inside a subfolder of this repository" | an agent-read skills directory below the repository root (e.g. `packages/api/.claude/skills`) | `folder-tree` |
| **Can't be inspected** — "Skills the agent may load from places Skillmod can't read" | plugin, built-in/bundled, organization-managed (unreadable), extension, system, **account-synced** (`~/.claude/skills/synced`), **MCP-provided**, other agent-specific source; unknown sources | `circle-help` |
| **Source** — "A Git repository skills come from" | a declared Git repository (`repo` directive). Never used for plugins or built-ins: those are *places Skillmod can't inspect*. | `git-branch` |
| **Repository** / **project** | the user's own Git repository that Skillmod watches. In onboarding copy say "a project you work in (a Git repository)". A skill *source* is never called "repository" in primary copy. | `folder-git` |
| **Version** | tag or commit pin | `tag` / `git-commit` |
| **Add skills** | `get` + `map` | `plus` |
| **Turn off for me here** | local-layer `disable` of a team skill (applies to all of the user's agents in this repository) | `circle-slash` |
| **Move to only me here** | move a mapping from committed to local layer | `user` |
| **Share with team** | move a mapping from local to committed layer | `users` |
| **Use a local folder** / **Local folder** | `replace … => local …` | `pencil` |
| **Manage with Skillmod** | adopt an unmanaged skill | `download` |
| **Sync** — "Put skills in place on this computer. Doesn't commit, push, or pull." | `sync` (download, verify, link) | `refresh-cw` |
| **Verify** — "Check that downloaded skills and links are intact. Changes nothing." | `verify` | `shield-check` |
| **Not committed yet** | `skill.mod` or `skill.sum` differs from Git `HEAD` (or is untracked) | `git-commit` + dot |
| **Loaded** | status: active | (no badge in lists) |
| **Hidden** | status: shadowed by an *agent* rule (two scopes the agent reads) | `eye-off` |
| **Replaced for you** | a team mapping overridden by a local `map` of the same name (Skillmod's merge rule, not an agent rule) | `replace` |
| **Loaded twice** | status: duplicate | `copy` |
| **Broken link** | status: broken link | `unlink` |
| **Format problem** | status: invalid | `triangle-alert` |
| **Waiting for sync** | managed skill declared but not linked yet, with no error (pending) | `clock` |
| **Couldn't be placed** | managed skill whose placement failed with a per-entry reason | `circle-x` |
| **Waiting for your OK** | committed declaration with no checksum in `skill.sum`; automatic sync won't trust it (§9.5) | `shield-question` |
| **Reserved name** | the agent never loads an entry with this name (Claude Code: `synced`, `anthropic-skills`); from the agent table's "entry names it never loads" | `ban` |
| **Preview as a teammate** | the `--repo-only` effective view (§5.4.1) | `eye` |
| **Sync after git checkout and git pull** | `skillmod hooks install` / `remove` | `git-merge` |
| **Turned off** | a team skill the local layer disables | `circle-slash` |
| **Startup cost** — "about {n} tokens per session (estimate)" | context cost estimate | `gauge` |
| **Remove unused sources** | `tidy` | `eraser` |
| **Clean up downloads** | `cache gc` | `trash` |

**Forbidden in primary copy:** "personal" (say *Only me here* or *Me
everywhere*, or for agent rules "your home folder"), "everywhere skills",
"layer", "projection", "overlay", "mapping", "replace", "pseudo-version".
"Not in place yet" is retired; use *Waiting for sync* or *Couldn't be placed*.

Versions are displayed as follows:

| Stored version | Shown as | Tooltip / details |
|---|---|---|
| `v1.2.0` | `v1.2.0` | — |
| `v2.0.0-rc.1` | `v2.0.0-rc.1` + `Pre-release` chip | — |
| `v0.0.0-20261104153012-3f2a1c9e0b7d` | `commit 3f2a1c9 · Nov 4, 2026` | `Pinned to an exact commit. Stored as v0.0.0-20261104153012-3f2a1c9e0b7d.` |
| local folder, set in `skill.local.mod` (or the user layer) | `✎ Your local folder ../tools (only you)` | `Every skill from this source comes from the folder on disk instead of a downloaded version, for you only. Changes to a skill's files show up immediately.` |
| local folder, set in committed `skill.mod` | `✎ Team local folder ../tools` | `Everyone on the team uses ../tools relative to their clone. Teammates need the same folder at the same place.` |

The word "pseudo-version" never appears outside "Technical details".

---

## 3. Information architecture

```text
Skillmod (one main window)
├── Sidebar
│   ├── Me everywhere                    ← user-level skills
│   └── Repositories
│       ├── {repo name}                  ← per-repository workspace
│       └── + Add repository…
├── Repository workspace (selected repo)
│   ├── Header: name, path, sync status, Not-committed indicator, Add skills
│   ├── Tabs: Skills | Sources
│   ├── Tab: Skills   (HOME — the effective view for the selected agent)
│   │   ├── Agent bar: one tab per enabled agent (+ "More" menu)
│   │   ├── Summary line + attention banner + info lines
│   │   ├── Skill list grouped by "who gets it"
│   │   └── Inspector (right pane) for the selected skill
│   └── Tab: Sources  (Git repositories this repository draws from, versions,
│                      updates, local folders, turned-off entries, unused
│                      sources). No agent bar: sources don't depend on the agent.
├── Me everywhere workspace
│   └── same structure as a repository, scoped to user-level skills
├── Sheets (modal to the window)
│   ├── Add skills
│   ├── Change version (with review of changes)
│   ├── Use a local folder
│   ├── Manage with Skillmod (adopt)
│   ├── Change Git URL
│   ├── Trust and record checksum (one source at a time)
│   ├── Verify results
│   ├── Confirmations (share, move, remove, turn off)
│   └── File changed outside Skillmod
├── Settings window (⌘,) — a separate window, not a sheet or overlay (§16)
│   ├── Agents
│   ├── Repositories (Git hooks toggle, stop watching)
│   ├── Storage (downloads; cache, config, and state paths)
│   └── Appearance
├── Command palette (⌘K)
└── Activity popover (running and recent operations)
```

**Home screen for a repository** is always *Skills* for the last-selected
agent. The app remembers, per repository, the selected agent and tab.

**Order on screen** (top to bottom): header → tabs → agent bar (Skills tab
only) → summary line → banners → toolbar → list. The wireframe in §4.1 is
authoritative; §13.3 focus order follows it.

**App launch** restores the last selected repository (or *Me everywhere* if
none). On very first launch, see Flow F1.

---

## 4. Main window

### 4.1 Layout

Minimum window size 900 × 560. Default 1280 × 800.

```text
┌──────────────────────────────────────────────────────────────────────────────────────────────┐
│ ● ● ●  [◧ Sidebar]                                  [⟳ Activity]   [⌘K Search…]  [Inspector ◨] │
├──────────────────────┬───────────────────────────────────────────────────────┬────────────────┤
│ 🌐 Me everywhere     │ product                                  [+ Add skills]│ review         │
│                      │ ~/code/product · ✓ Synced 2 min ago · ● Not committed  │ Reviews diffs… │
│ REPOSITORIES       + │ ───────────────────────────────────────────────────────│                │
│ ▸ product          ● │ [ Skills ] [ Sources ]                                 │ ✓ Loaded by    │
│   api-server       ⚠ │                                                        │ Claude Code    │
│   infra          ⟳   │ Agent  ( Claude Code 12 ) ( Codex 11 ) ( More ▾ )      │                │
│   docs-site      ⊘   │                                                        │ WHO GETS IT    │
│                      │ Claude Code loads 12 skills in product.                │ Team …         │
│                      │ They add about 1,340 tokens to every session (est.).   │                │
│                      │ ┌ ⚠ 2 things need attention: 1 hidden, 1 broken link ┐ │ COMES FROM     │
│                      │ └──────────────────────────────── [Show only these] ─┘ │ acme/tools …   │
│                      │                                                        │                │
│                      │ [Filter skills…        ]   [ All ▾ ]  [Show not loaded✓]│ …              │
│                      │                                                        │                │
│                      │ 👥 TEAM · skill.mod             7 loaded · 1 not loaded│                │
│                      │   ● Not committed yet — teammates don't have these     │                │
│                      │     changes.                          [Show Changes]   │                │
│                      │   review        Reviews diffs for…   acme/tools v1.2.0 │                │
│                      │   lint          Runs project lint…   acme/tools v1.2.0 │                │
│                      │   …                                                    │                │
│                      │ 👤 ONLY ME HERE · skill.local.mod             2 loaded │                │
│                      │ 🌐 ME EVERYWHERE                              3 loaded │                │
│                      │ 📁 FOUND IN FOLDERS · not managed by Skillmod 1 loaded │                │
│                      │ ? CAN'T BE INSPECTED                         2 places  │                │
├──────────────────────┴───────────────────────────────────────────────────────┴────────────────┤
│ (status bar is not used; status lives in the header and the sidebar)                           │
└──────────────────────────────────────────────────────────────────────────────────────────────┘
```

Panes:

| Pane | Width | Behavior |
|---|---|---|
| Sidebar | 220 px default, resizable 180–320, collapsible (`⌃⌘S`) | Always visible unless collapsed. |
| Main | flexible, min 480 | Takes whatever the other panes leave. |
| Inspector | 340 px default, resizable 300–480, can be hidden (`⌘I`) | Shown when a skill is selected, unless the user hid it. Below 1100 px window width it overlays the main pane as a slide-over with a close button and `Esc`. Not shown on the Sources tab. |

**Toolbar and pane toggles.** The window keeps the platform's standard title
bar. Directly below it is a 36 px toolbar, full window width, in `bg.sidebar`
with a bottom hairline. It holds, left to right: the sidebar toggle
(`panel-left`), flexible space, `Activity`, the `⌘K Search…` field, and the
inspector toggle (`panel-right`) at the far right. The wireframe above draws
these on the title-bar row for brevity; the toolbar row is authoritative
(decision 24). P2, macOS only: merge the toolbar into a transparent title bar,
with the sidebar toggle just after the window controls, once it has been
checked by eye on a real display; Windows and Linux keep the toolbar.

Tooltips name the action and shortcut: `Hide Sidebar (⌃⌘S)` / `Show Sidebar
(⌃⌘S)`, `Hide Inspector (⌘I)` / `Show Inspector (⌘I)`; while the slide-over is
open, `Close Inspector (⌘I)`. On the Sources tab the inspector button is
disabled, with the tooltip `The Sources tab has no inspector.` These buttons
are the visible way back to a pane that was collapsed by dragging (§4.1.3).

**Cue when a skill is selected but the inspector isn't showing** (hidden for
later, or the slide-over closed): the inspector toggle shows a 6 px `accent`
dot at its top-right corner, and its tooltip reads `Show Inspector for
"{name}" (⌘I)`. Nothing opens on its own and no toast appears. The dot goes
away when the inspector shows or the selection clears (decision 25).

All widths in §4.1 are at 100% text size. At larger text sizes see §4.1.2.

#### 4.1.1 Dividers

A **divider** is the line between two panes that the user can drag. These are
all the dividers in the app:

| Divider | Separates | Default | Range | Collapses? | Brought back by | When the window or sheet resizes |
|---|---|---|---|---|---|---|
| **Sidebar divider** (vertical) | sidebar \| main pane | sidebar 220 | sidebar 180–320 | Yes. `⌃⌘S`, the toolbar button, or dragging past the minimum (§4.1.3). No sliver is left behind. | `⌃⌘S`, toolbar `Show Sidebar` button, View → `Show Sidebar`, command palette `Show Sidebar`. It comes back at its saved width, not at the minimum. | Keeps its width. Never squeezed at 100% text size (§4.1.2). |
| **Inspector divider** (vertical; docked inspector, window ≥ 1100) | main pane \| inspector | inspector 340 | inspector 300–480 | Yes (hides the inspector). `⌘I`, the toolbar button, or dragging past the minimum. | `⌘I`, toolbar `Show Inspector` button, View → `Show Inspector`, command palette `Show Inspector`, or `Space` on a selected row (§13.1). Comes back at its saved width. | Keeps its width until the main pane reaches 480, then narrows toward 300 (§4.1.2). |
| **Slide-over edge** (vertical; window < 1100) | main pane (covered) \| slide-over inspector | the inspector's saved width (one width for docked and slide-over) | 300–480, and never wider than the main pane, so it never covers the sidebar | Dragging past the minimum closes the slide-over, exactly like its `✕` or `Esc`. This doesn't hide the inspector for later: the next selected skill opens it again. | Selecting a skill, `⌘I`, `Space` on a selected row. | Stays anchored to the window's right edge at its width; if the main pane becomes narrower than it, it narrows with the main pane. |
| **Review divider** (horizontal; only while a diff is open in a §8.3-style review) | file list (`WHAT CHANGES`) above \| diff pane below | diff pane 60% of the review area | file list ≥ 96 (group label + 3 rows), diff pane ≥ 160 | No. The diff pane closes with its `✕` (`Close Diff`); then the list fills the area. | Clicking a file again. | Keeps its proportion: list and diff grow and shrink together. |

**The slide-over** (window < 1100) is a raised surface: `bg.raised`, a 1 px
`border` on its left edge, and a soft shadow to its left (the one shadow in the
main window, because it floats over live content). It doesn't dim the main pane
(decision 22). Closing and opening it:

| Input | Result |
|---|---|
| `✕`, `Esc`, or dragging past the minimum | Closes it for the current selection. The selection stays. |
| `⌘I` while it is open | Same as `✕`: closes it for now. It does **not** set the inspector's hidden-for-later state (decision 21). The View menu item reads `Close Inspector` while it is open. |
| A press on a skill row in the uncovered part of the main pane | Selects that row; the slide-over stays open and shows it. |
| A press anywhere else outside it (sidebar, empty list space, toolbar, filter field, tabs, header) | Closes it, **and** the press also does its normal job (focuses the filter, switches tab or workspace, and so on). Presses are never swallowed. |
| Selecting a skill (pointer, arrows, palette), `⌘I`, or `Space` while it is closed | Opens it, unless the inspector is hidden for later. If hidden for later, only `⌘I`, `Space`, and the toolbar button open it, and opening it clears the hidden-for-later state. |

Scrolling the uncovered part of the list never closes it.

There are no other dividers. **Not resizable, on purpose:** sheets (fixed
widths in §12.3; the review divider inside them is resizable), popovers and
menus, the command palette, the Settings window, list columns (§5.5), and the
two columns of the same-name comparison (§5.8.3), which wrap or stack instead.

The Sources tab (§6.2) and the *Me everywhere* workspace (§7) use the same
sidebar divider and saved width. The Sources tab has no inspector, so its main
pane runs from the sidebar to the window's right edge; the inspector's width and
hidden state are kept for the return to the Skills tab.

#### 4.1.2 Fitting the panes to the window

Each pane has a **saved width** (the user's choice, §4.1.5) and a **shown
width** (what fits right now). The shown width is the saved width unless the
window is too narrow. When the window gets narrower, space is taken in this
order, and given back in reverse order when it gets wider:

1. The **main pane** shrinks, down to its minimum (480).
2. The **docked inspector** shrinks, down to its minimum (300).
3. At **1100 px window width** the inspector stops being docked and becomes the
   slide-over. The switch is immediate, with no animation.
4. Only at text sizes above 100%: the **sidebar** shrinks, down to its minimum.

The sidebar gives up space last because it's how people navigate; detail in the
inspector can always be read in the slide-over.

**Why the limits can't conflict.** The slide-over threshold is exactly the
widest sidebar plus the smallest main pane plus the narrowest inspector (320 +
480 + 300 = 1100). So whenever the inspector is docked, steps 1–2 always make
everything fit. Below 1100 the panes are the sidebar and the main pane, and the
widest sidebar plus the smallest main pane (320 + 480 = 800) is less than the
minimum window width (900). At 100% text size, every combination of saved
widths fits at every window size, the main pane is never narrower than 480, and
the sidebar never changes width because of the window.

The threshold depends only on window width and text size, never on whether the
sidebar is shown, so hiding the sidebar doesn't flip the inspector between
docked and slide-over.

**Larger text.** At text sizes above 100% (§12.2), the default, minimum, and
maximum of every pane, the main pane's minimum, and the slide-over threshold
are all multiplied by the text size (at 150%: sidebar 270–480, inspector
450–720, main pane 720, threshold 1650). Text sizes below 100% use the 100%
values. The minimum window size (900 × 560) never scales. Because the window
can then be too narrow for the scaled sidebar and main pane together, step 4
applies: the sidebar shrinks, then the main pane takes the rest, even if that is
less than its scaled minimum. It is never less than 480: at 150% and a 900 px
window, that is 900 − 270 = 630.

**Squeezing is temporary.** Steps 1–4 change only shown widths, never saved
widths. When room comes back, each pane returns to exactly its saved width.

**Dragging and squeezing together.** Dragging a divider sets the saved width of
the pane it sizes, and the layout is then fitted with the rules above. In
practice:

- The sidebar divider stops at the sidebar's maximum, or when the main pane and
  a docked inspector are both at their minimums. Dragging the sidebar wider may
  narrow a docked inspector (step 2), temporarily.
- The inspector divider stops at the inspector's maximum, or when the main pane
  is at its minimum. It never pushes the sidebar.
- **Resizing a pane that is squeezed.** Its divider starts from the shown
  width, never jumps to the saved width. If the user moves it, the saved width
  becomes the width the pane has when the drag ends (or when keyboard resizing
  pauses), even if that is narrower than the old saved width. What the user
  sees at release is what is saved (decision 23). If the divider doesn't move
  at all (for example, dragged wider while the main pane is at its minimum),
  nothing is saved and the old saved width stays.

#### 4.1.3 Resizing with a pointer

| Aspect | Behavior |
|---|---|
| Visible line | 1 px hairline in `border` (§12.3), full height of the panes (full width for the review divider). |
| Hit area | 8 px, centered on the line (about 4 px on each side). The hit area wins over pane content beneath it. Scrollbars next to a divider are inset 4 px so they never sit under the hit area. |
| Cursor | Column-resize `↔` on the sidebar, inspector, and slide-over dividers (GPUI `ResizeLeftRight`); row-resize `↕` on the review divider (`ResizeUpDown`). It shows as soon as the pointer enters the hit area and stays for the whole drag, even when the pointer leaves the hit area. P2: at a limit where the divider can move only one way, the one-way cursor (`ResizeLeft`, `ResizeRight`, `ResizeUp`, `ResizeDown`) where the platform has one. |
| Hover | After the pointer rests 150 ms in the hit area, the line becomes 2 px `border.control`, so moving across the window doesn't make dividers flash. |
| Dragging | Line is 2 px `accent`. A press without movement changes nothing; the drag starts after 2 px of movement. The divider keeps the offset where it was grabbed (it doesn't jump to the pointer). Panes reflow live, with no easing; the list keeps its top visible row in place, and §5.5 rules such as hiding descriptions below 640 px main-pane width apply live. Text selection is suspended during the drag. |
| Limits | At the minimum or maximum the line stops while the pointer keeps moving. Moving back starts resizing again only when the pointer returns to the line. |
| Snap to default | Within 6 px of the default width (sidebar 220, inspector 340, review 60%), the divider snaps to the default, so the standard layout is easy to get back to by hand. |
| Collapse by dragging past the minimum | Sidebar and inspector only. If the pointer goes more than 60 px past the minimum (sidebar narrower than 120, inspector narrower than 240), the pane collapses during the drag: the sidebar closes and the main pane extends to the window's left edge; the docked inspector hides; the slide-over closes. Moving back within 60 px of the minimum brings the pane back at its minimum. Releasing while collapsed keeps it collapsed, and its saved width stays what it was **before the drag**, so showing it again restores that width. |
| Double-click | Resets that divider to its default (§4.1.1) with the 120 ms motion of §12.7. This is a user choice and is saved. |
| `Esc` during a drag | Cancels the drag; the divider returns to where it was when the drag started. |

Collapsing or showing a pane with a shortcut, button, or menu uses the same
120 ms motion (instant with Reduce motion). If focus was inside a pane that
collapses, focus moves to the main pane (the skill list on the Skills tab).

#### 4.1.4 Resizing with the keyboard and with assistive technology

- **Every divider is focusable** and sits in the `Tab` order between the two
  panes it separates (§13.3). Focus shows as the line becoming 2 px `focus`
  plus a 4 × 24 px grip centered on it in `focus`.
- On a focused divider:

  | Key | Action |
  |---|---|
  | `←` `→` (`↑` `↓` for the review divider) | Move the divider 8 px in that direction, within its range. |
  | `⇧` + arrow | Move it 32 px. |
  | `Home` / `End` | Set the pane the divider sizes to its minimum / maximum (sidebar or inspector width; for the review divider, the file list's height). |
  | `Enter` | Reset to the default, like double-click. |

  Arrow keys stop at the minimum; they never collapse a pane. Collapsing is
  `⌃⌘S` and `⌘I`, so holding an arrow key can't make a pane disappear.
- **Menu commands** (View menu, and the command palette §13.2): `Show
  Sidebar` / `Hide Sidebar` (`⌃⌘S`), `Show Inspector` / `Hide Inspector`
  (`⌘I`), and `Reset Layout`. `Reset Layout` sets every divider to its default
  and shows the sidebar and the inspector. It isn't added to the `⌘Z` history,
  which is for file edits.
- **Screen readers** (where GPUI allows; §13.4): each divider is exposed as a
  focusable separator with orientation, and
  - a label: `Resize sidebar`, `Resize inspector`, `Resize file list and diff`;
  - a value and range in plain words: `Sidebar width 220 pixels, from 180 to
    320`; for the review divider, `File list 40 percent`;
  - after keyboard resizing pauses for 300 ms, the new value is announced once
    (not on every step);
  - showing or hiding a pane announces `Sidebar hidden`, `Sidebar shown`,
    `Inspector hidden`, or `Inspector shown`.

  If GPUI can't expose separators, the menu commands above remain the
  accessible path, and the gap is recorded in the app's README. GPUI 0.2.2
  can't (§13.4); the label, value, and announcement strings are still
  produced as data and tested (§13.5), so they can be connected when the app
  moves to a GPUI with an accessibility API.

#### 4.1.5 What is remembered

- **What:** the sidebar's saved width and whether it is collapsed; the
  inspector's saved width (one value for docked and slide-over) and whether
  the user hid it; the review divider's proportion. The window's own size and
  position are restored too, clamped to the screen it opens on.
- **Scope: one layout for the whole app**, the same in every repository, in
  *Me everywhere*, on both tabs, and in every review sheet. Switching
  repositories never moves a divider, because every workspace has the same
  panes holding the same kind of content. (There is one main window. If the
  app ever opens more, each new window starts from the last saved layout, and
  the most recent change wins.)
- **Where:** in the app's user state, in Skillmod's state directory, the same
  place it remembers watched repositories and the last-selected agent and tab.
  It is a preference of this user on this computer. Layout is never written to
  `skill.mod`, `skill.local.mod`, the user's `skill.mod`, any `skill.sum`, or
  `settings.toml`, so it never shows up in Git or affects the CLI.
- **Units:** widths are saved at 100% text size and scaled on display
  (§4.1.2), so changing the text size keeps the same proportions.
- **When:** when a drag ends, after keyboard resizing pauses for 500 ms, when
  a pane is shown or hidden, and on quit. Not on every frame of a drag. Only
  user actions change saved values (drag, keyboard, double-click, `Enter`,
  toggles, `Reset Layout`); squeezing by the window never does (§4.1.2).
- **A saved width that no longer fits** (for example, saved on a large display
  and reopened on a laptop, or the window made smaller) is shown squeezed by the
  §4.1.2 order and kept as saved. It comes back as soon as the window is wide
  enough. A saved value outside the current range (for example, after an
  update changes a range) is clamped into range when read; an unreadable saved
  layout falls back to the defaults without a message.

### 4.2 Sidebar

```text
 🌐 Me everywhere                   3      ← see "Sidebar counts" below

 REPOSITORIES                       +      ← "+" = Add repository… (⌘O)
   product                          ●
   api-server                       ⚠ 1
   infra                            ⟳
   docs-site                        ⊘
```

- Repository label: the folder name. If two watched repositories share a folder
  name, append the parent folder in secondary text: `api  ~/work`, `api  ~/oss`.
- Hover shows a tooltip with the full path and the sync line, e.g.
  `~/code/product — Synced 2 min ago`.
- Trailing indicator (exactly one, highest priority wins):

  | Priority | Indicator | Meaning | Tooltip |
  |---|---|---|---|
  | 1 | `⊘` danger | Folder missing or `skill.mod` can't be read | `Can't read this repository` |
  | 2 | `✕` danger | Last sync failed | `Couldn't sync — click for details` |
  | 3 | `⟳` spinner | Syncing | `Syncing…` |
  | 4 | `◌` warning (hollow dot) | Needs sync (manifest newer than last sync) | `{n} changes waiting for sync` |
  | 5 | `⚠ {n}` warning | {n} skills need attention for **any enabled agent** | `{n} need attention: Claude Code 1, Codex 2` |
  | 6 | `●` accent (small, filled) | Team files not committed yet (§4.5) | `skill.mod has changes teammates don't have yet` |
  | — | none | Synced and healthy | — |

  The healthy state shows **nothing** (calm by default). The `●` beside
  `product` in the wireframe above marks the selected row only; the
  not-committed dot is drawn smaller and in the accent color.

- **Sidebar counts** never depend on which agent tab is selected in any
  workspace. The *Me everywhere* count is the number of distinct user-level
  skill names that at least one enabled agent loads. `⚠ {n}` counts distinct
  entries that need attention for at least one enabled agent (union, not sum).
  The tooltip breaks it down per agent. Expected duplicates (§5.3.1) and
  symlink caveats (§5.3.2) are not counted.

- Context menu on a repository: `Sync Now`, `Open in Finder`, `Open in
  Terminal`, `Copy Path`, separator, `Repository Settings…`, `Remove from
  Skillmod…`.
- Drag to reorder. Drop a folder from Finder onto the sidebar to add it.

### 4.3 Repository header

```text
product                                                        [+ Add skills]
~/code/product · ✓ Synced 2 min ago · ● Not committed
```

The `Sync Now` button and every sync control carry the tooltip `Put skills in
place on this computer. Doesn't commit, push, or pull.`

Sync line variants (one at a time):

| State | Copy | Controls |
|---|---|---|
| Synced | `✓ Synced {relative time}` | — |
| Syncing | `⟳ Syncing… {current step}` e.g. `Downloading acme/tools v1.3.0` | `Cancel` link |
| Needs sync | `◌ {n} changes waiting for sync — your agents still see the old skills` | `Sync Now` button |
| Failed | `✕ Couldn't sync. {short reason}` | `Retry`, `Details…` |
| Partly failed | `✕ Couldn't sync everything. {short reason}` (one source) or `✕ Couldn't sync everything: {k} sources failed.` | `Retry`, `Details…` |
| Offline (synced from downloads) | `Offline — using downloaded versions` | — |
| Offline, something needs a download | `Offline — {k} skills wait for a connection` | — (syncs again when back online, §9.1) |
| Never synced (fresh clone) | `◌ Skills aren't in place yet on this computer` | `Sync Now` |

Clicking the sync line opens the Activity popover (§9.4).

### 4.4 Agent bar

```text
Agent  ( Claude Code 12 )  ( Codex 11 )  ( More ▾ )
```

- One segmented tab per **enabled** agent, in agent-table order. Each tab shows
  the agent's display name and the number of skills it loads here. If that
  agent has issues, the count is followed by a warning dot: `Codex 11 ·`.
- `More ▾` lists agents that are not enabled, under the heading
  `Not set up in Skillmod`. Choosing one shows its view with a banner (§5.6).
  The menu ends with `Agent Settings…`.
- Shortcuts: `⌘1`…`⌘9` select the nth tab.
- The agent bar sits under the Skills/Sources tabs and is shown **only on the
  Skills tab**. On the Sources tab it is hidden (not disabled), because sources
  don't depend on the agent.
- If no agents are enabled, the agent bar is replaced by the empty state in
  §5.7.

### 4.5 Not-committed indicator

Shown in the header (after the sync line), on the *Team* group header (§5.5),
and at the top of the Sources tab whenever `skill.mod` or `skill.sum` differs
from Git `HEAD` or is untracked (data: D20). Never shown for `skill.local.*`
files, which are never committed.

- Header: `● Not committed` (accent dot + secondary text). Tooltip: `skill.mod
  or skill.sum has changes that aren't committed. Teammates don't have them
  yet.` Click opens *Show Changes*.
- Team group header and Sources tab, a line under the header:
  `● Not committed yet — teammates don't have these changes. [Show Changes]`
- `Show Changes` opens a read-only sheet with a line diff of `skill.mod` and
  `skill.sum` against `HEAD` and the copy: `Commit skill.mod and skill.sum to
  share these changes. Skillmod doesn't commit for you.` Buttons `Copy Git
  Command` (copies `git add skill.mod skill.sum && git commit`) and `Done`.
- The indicator disappears as soon as the files match `HEAD` again (the
  watcher also watches `.git/HEAD` and the index for this purpose).

---

## 5. Skills tab — what an agent sees (home)

### 5.1 Purpose

Answer: *"For this repository and this agent, which skills will the agent see,
and where does each one come from?"*

### 5.2 Summary line

**What the list shows.** The Skills tab always shows what the agent loads
**now**, from what is on disk on this computer — not what the manifests
declare. Where the declaration differs because a sync hasn't run yet (after a
`git pull`, a cancelled sync, or a failed sync), each affected row says so
(§5.5 right column) and the summary adds a line. This keeps the answer to the
primary question true in exactly the states where the header warns.

Always the first text under the agent bar:

- `{Agent} loads {n} skills in {repo}.`
  `They add about {tokens} tokens to every session (estimate).`
- Zero: `{Agent} loads no skills in {repo}.`
- When some places can't be inspected, append on the second line:
  ` Plus skills from {k} places Skillmod can't inspect.`
- When the declaration differs from disk, append a third line (warn color):
  `{m} changes waiting for sync. [Sync Now]`
- When the agent's "follows symlinks" fact is *unknown* or *unreliable* and at
  least one counted entry is a Skillmod link, the first line becomes
  `{Agent} should load {n} skills in {repo} ({Agent} may not follow Skillmod's
  links).` with a `ⓘ` whose tooltip names the fact and its source (§5.3.2).
- Tooltip on "estimate": `Each loaded skill's name and description are added
  to the agent's context at startup. This is a rough estimate (about 4
  characters per token), not a measurement.`

Token numbers use thousands separators and are rounded: below 1,000 shown
exactly; above, to the nearest 10 (`1,340`). Never show decimals.

### 5.3 Attention banner

Shown only when at least one entry for this agent **needs attention**. These
count: *Hidden*, *Loaded twice* (except expected duplicates, §5.3.1), *Broken
link*, *Format problem*, *Couldn't be placed*, *Waiting for your OK*,
*Reserved name*, and a same-name pair the agent shows both of (including the
same name at the repository root and in a nested folder). These never count:
*Loaded*, *Turned off*, *Waiting for sync*, *Replaced for you*, expected
duplicates, symlink caveats, and a skill hidden by one your organization
manages (the user can't change it; it gets an info line instead, §5.3.3).

```text
┌─────────────────────────────────────────────────────────────────────────────┐
│ ⚠  3 things need attention: 1 hidden, 1 broken link, 1 format problem      │
│                                                          [Show only these] │
└─────────────────────────────────────────────────────────────────────────────┘
```

- Counts list only non-zero kinds, in this order: `couldn't be placed`,
  `waiting for your OK`, `broken link(s)`, `format problem(s)`, `reserved
  name(s)`, `hidden`, `loaded twice`, `same name as a Me everywhere skill`.
- `Show only these` sets the filter to *Needs attention*; the button then reads
  `Show all`.
- Severity color: danger if any broken link, format problem, or couldn't be
  placed; otherwise warning.
- Issues can't be dismissed (§15 Q10); the two kinds below that the user can't
  fix are kept out of the banner instead.

#### 5.3.1 Expected duplicates (info line, not attention)

When Skillmod's own placement puts the same skill in two folders this agent
reads (because the agent reads more than one folder Skillmod places links in),
show one quiet info line below the summary instead of counting each skill. The
row stays a single row per skill. What the agent does with the two identical
copies comes from its clash rule in the agent table, so the copy has three
forms:

| Agent's rule for the two folders | Info line | Row suffix (muted) |
|---|---|---|
| Uses one, by a known order (e.g. GitHub Copilot: `.github/skills`, then `.agents/skills`, then `.claude/skills`, first found wins) | `ⓘ Skillmod puts the same skills in {dir A} and {dir B}, and {Agent} reads both. {Agent} uses the copies in {winning dir}; they're identical. [Why?]` | ` · also in {other dir} (expected)` |
| Shows both | `ⓘ {Agent} sees Skillmod's skills twice because it reads both {dir A} and {dir B}. [Why?]` | ` · seen twice (expected)` |
| Unknown (e.g. Cursor) | `ⓘ Skillmod puts the same skills in {dir A} and {dir B}, and {Agent} reads both. Skillmod doesn't know whether {Agent} lists them once or twice. [Why?]` | ` · in two folders (expected)` |

Example: with Claude Code and Codex enabled, Skillmod places links in
`.claude/skills` and `.agents/skills`. GitHub Copilot reads both and uses the
`.agents/skills` copy; Cursor reads both and its rule is unknown.

`Why?` opens a popover: `Skillmod puts each skill in the fewest folders that
all your enabled agents read: {dirs}. {Agent} reads more than one of them. This
is expected with your current agents. [Agent Settings…]`. The affected rows
keep a muted `copy` icon. They are not counted in the banner, the agent tab's
warning dot, or the sidebar `⚠`.

#### 5.3.2 Symlink caveat (info line, not attention)

When the selected agent's "follows symlinks" fact is *unknown* or
*unreliable* in the agent table, show:

`ⓘ Skillmod places skills as links. {Agent}'s support for links is {unknown |
reported as unreliable} ({source}, checked {date}). Skills marked "may not
follow link" might not load.`

Every row that is a Skillmod link gets the right-column suffix ` · may not
follow link` (secondary text, `link-2-off` icon). These rows still count in the
summary under the "should load" wording (§5.2).

#### 5.3.3 Hidden by your organization (info line, not attention)

When a skill your organization manages has the same name as one of your
skills, Claude Code uses the organization's (organization-managed skills rank
above your home folder, which ranks above the repository). The user can't
change that, so it isn't counted as attention. Show one info line:

`ⓘ Your organization manages {k} skills with the same names as yours here, and
{Agent} uses theirs: {names}. [Show Them]`

`Show Them` filters the list to those rows. Each hidden row still shows
`Hidden · {Agent} uses the one your organization manages` (§5.5), in muted
color rather than warn.

### 5.4 Toolbar

```text
[🔍 Filter skills…            ]  [ All ▾ ]  [✓ Show skills not loaded]
```

- Filter field (`⌘F`) matches name, description, source, and folder path.
- Scope menu: `All`, `Needs attention`, `Team`, `Only me here`,
  `Me everywhere`, `Found in folders`, `Can't be inspected`, separator,
  `Preview as a Teammate` (P1).
- `Show skills not loaded` (default on) toggles rows whose status is Hidden,
  Replaced for you, Turned off, or Waiting for sync. Rows that need attention
  (*Couldn't be placed*, *Waiting for your OK*) are always shown. When off, a
  line at the end of the list reads `{n} skills not shown because {Agent}
  won't load them. Show them`.

#### 5.4.1 Preview as a teammate (P1)

Shows what a teammate would see after cloning this repository and syncing, for
the selected agent: the committed layer (`skill.mod` and `skill.sum`) only,
plus found-in-folder skills in folders Git tracks (data: D21, the `--repo-only`
view). Left out: your *Only me here* skills (`skill.local.mod`), your *Me
everywhere* skills, untracked folders, your user-level folders, and anything
`skill.local.mod` turns off or replaces for you.

**What a row shows.** The status each team skill would have **after a
teammate's automatic sync** (§9.5), not what is on disk on this computer:
*Loaded*, *Waiting for your OK* (no checksum in `skill.sum`: their app won't
place it either), *Format problem*, *Reserved name*, *Hidden* or *both shown*
for clashes inside the team list or with committed folders, and expected
duplicates (§5.3.1). There are no `… after sync` notes, *Replaced for you*, or
*Turned off* rows in the preview.

**Entry points.** Scope menu → `Preview as a Teammate`; command palette
`Preview as a Teammate`; `⌥⌘P`; View menu `Preview as a Teammate`. Not
available in *Me everywhere* (the menu item is disabled with the tooltip
`Teammates don't get your Me everywhere skills, so there's nothing to
preview.`) or on the Sources tab (switching to Sources stops the preview).

**Banner** (info, first banner on the Skills tab, replaces the scope menu's
label with `Teammate preview`):

```text
┌─────────────────────────────────────────────────────────────────────────────┐
│ 👁 Previewing what a teammate's Claude Code sees after cloning product and  │
│   syncing. Their own skills on their computer aren't included.             │
│   Includes changes to skill.mod that aren't committed yet. [Show Changes]  │  ← only when §4.5 applies
│                                                             [Stop Preview] │
└─────────────────────────────────────────────────────────────────────────────┘
```

- First line: `Previewing what a teammate's {Agent} sees after cloning {repo}
  and syncing. Their own skills on their computer aren't included.`
- When `skill.mod` or `skill.sum` isn't committed (§4.5), a second line: `Includes
  changes to skill.mod that aren't committed yet. Teammates get them after you
  commit and push.` `[Show Changes]`. The preview reads the files on disk, not
  the last commit (decision 27).
- Summary line: `A teammate's {Agent} would load {n} skills in {repo}.` and
  `They'd add about {tokens} tokens to every session (estimate).` Zero:
  `A teammate's {Agent} would load no skills in {repo}.`
- The *Can't be inspected* group header reads `Depends on each teammate's
  setup` and lists the same places.

**Behavior.**

- Read-only: the `⋯` buttons, context menus, footer actions, `Add Skills`,
  and every card fix button are hidden. The inspector shows the status card
  and *Who gets it* / *Comes from* only, and ends with `Actions are off while
  you preview. [Stop Preview]`.
- The agent bar still works; each tab's count is the preview count for that
  agent. Sidebar counts and indicators don't change (they never depend on the
  view).
- The filter field and `Show skills not loaded` still work. The scope menu
  shows only `Stop Preview` while previewing.
- Name clashes that only exist because of your own skills disappear; clashes
  inside the team list or with committed folders remain, with their rule
  sentences.
- The attention banner counts what a teammate would see (for example `2
  waiting for your OK`), so the user can fix the team's setup before they
  notice. Its `Show only these` works as usual.
- Stopping: `Stop Preview`, `Esc` (when no field has text and no popover is
  open; otherwise `Esc` clears that first), `⌥⌘P` again, switching to the
  Sources tab, or switching workspace. Stopping returns to the previous scope
  and restores the previous selection if it still exists.
- It never writes anything in the repository and never changes links. It may
  download a team version that isn't in the download cache yet, checked
  against `skill.sum`; a version with no checksum isn't downloaded and shows
  *Waiting for your OK*.

**States.**

| State | What shows |
|---|---|
| Loading (> 300 ms) | Summary line `Working out what a teammate sees…`, 6 skeleton rows, `Cancel` link (stops the preview). |
| Downloading a team version | Summary second line `Downloading {source} {version} to check it…` with `Cancel`. Rows for other sources show at once. |
| Empty: no `skill.mod`, no committed skill folders | Title `A teammate gets no skills here`, body `There's no skill.mod in {repo}, and no skills are committed in {Agent}'s folders.` `[Stop Preview]` |
| Empty: no `skill.mod`, committed folders exist | Team group body: `No team skills in skill.mod. Teammates still get the skills committed in these folders.` |
| Offline, version not downloaded | Row shows the skill's folder (its name isn't known without `SKILL.md`), e.g. `skills/review`, with `Can't check offline · not downloaded yet` (muted). Summary adds `{k} skills can't be checked until you're online.` |
| Error | Summary replaced by `Couldn't work out what a teammate sees. {reason}` `[Try Again]` `[Stop Preview]`; Git errors use §9.6 copy. |
| `skill.mod` can't be read | Preview unavailable; menu item disabled with tooltip `Fix skill.mod first`. |

### 5.5 Skill list

Grouped by who gets it, in this fixed order. Groups with zero entries are
omitted, except *Team*, which always appears (it carries the empty state).

| Group header | Secondary text | Contents |
|---|---|---|
| `TEAM` | `skill.mod · everyone who clones this repository, once committed` | repository-layer entries, incl. team skills turned off or replaced for you |
| `ONLY ME HERE` | `skill.local.mod · only you, in this repository, never committed` | local-layer entries |
| `ME EVERYWHERE` | `your skills in every repository on this computer` | user-layer entries |
| `FOUND IN FOLDERS` | `not managed by Skillmod` | unmanaged project, parent-folder, nested-folder, and user-directory entries; organization-managed and admin skills when their folder is readable |
| `CAN'T BE INSPECTED` | `{Agent} may load skills from these places` | plugins, built-in/bundled, organization-managed (unreadable), extensions, synced from your Claude account, MCP servers, system, unknown |

**Place labels** for *Can't be inspected* (one row each, label then secondary
text):

| Place | Label | Secondary text |
|---|---|---|
| Plugins | `Plugins` | `Skills that come with {Agent} plugins you installed` |
| Built-in / bundled | `Built-in skills` | `Skills that ship with {Agent}` |
| Organization-managed, unreadable | `Managed by your organization` | `{dir} · Skillmod can't read this folder` |
| Extensions (Gemini CLI) | `Extensions` | `Skills from Gemini CLI extensions` |
| Account-synced (Claude Code) | `Synced from your Claude account` | `~/.claude/skills/synced · Claude Code keeps these in step with your account` |
| MCP-provided | `MCP servers` | `Skills provided by MCP servers you connected to {Agent}` |
| System / other / unknown | `{place label from the agent table}` | `{source}` |

`~/.claude/skills/synced` is never listed as a skill of its own, and never as a
*Found in folder* entry (design.md: it is never a skill itself).

**Group header counts** count loaded entries only: `{n} loaded`, followed by
` · {m} not loaded` when the group has entries the agent won't load (hidden,
replaced, turned off, waiting, couldn't be placed). The *loaded* numbers of all
groups add up to the summary total. *Can't be inspected* shows `{k} places`.
Headers are collapsible (state remembered per repository).

The *Team* header carries the not-committed line (§4.5) when it applies.

A team skill turned off for you, or replaced for you by an *Only me here*
skill of the same name, is listed under **Team** (that is where people look
for it), dimmed, with its status.

#### Row anatomy (single line, 28 px; 32 px in Comfortable density)

```text
 [status] name           description (truncated, secondary)        right column          [⋯]
   ⚠      review         Reviews diffs against the team style…     acme/tools v1.2.0     ⋯
          lint           Runs the project's linters and…           v1.2.0 in place · v1.3.0 after sync
   ✎      deploy-notes   Writes release notes from…                ✎ Your local folder ../tools (only you)
   ⇄      triage         Triage incoming issues (team)…            Replaced for you · your Only me here version is used
   👁‍🗨   notes          Takes meeting notes…                      Hidden · Claude Code uses the one from Me everywhere
```

- **Status column** (16 px): empty for Loaded. Otherwise the status icon in
  its status color. Never color alone: the status is also stated in the right
  column or the inspector, and exposed as the row's accessible label.
- **Name**: primary text, medium weight. Dimmed (secondary color) when the
  agent won't load it.
- **Description**: secondary text, single line, truncated with ellipsis. Hidden
  below 640 px main-pane width.
- **Right column** — what the user most needs, by status:

  | Entry | Right column copy |
  |---|---|
  | Loaded, from a source | `{source short name} {version}` e.g. `acme/tools v1.2.0` |
  | Loaded, local folder set for you only | `✎ Your local folder {path} (only you)` |
  | Loaded, local folder set for the team | `✎ Team local folder {path}` |
  | Loaded, but sync pending with a different version | `{version on disk} in place · {declared version} after sync` |
  | Loaded, but removed from the manifest and sync pending | `In place until sync · removed from {file}` |
  | Found in folder | `{folder the agent reads}` e.g. `.claude/skills` |
  | From a parent folder | `Parent folder · ../.claude/skills` |
  | From a nested folder | `Nested folder · {path}` e.g. `Nested folder · packages/api/.claude/skills`; for an agent whose nested skills apply only to files there (Cursor) append ` · only for files in {folder}` |
  | In a subfolder of a skills folder (agent searches subfolders, e.g. Cursor) | `{dir}/{subfolder}` e.g. `.cursor/skills/frontend` |
  | Managed by your organization | `Managed by your organization · {dir}` |
  | Can't be inspected | `{place label}` e.g. `Plugins` |
  | Hidden (agent rule) | `Hidden · {Agent} uses the one from {winner}`, where `{winner}` is `Team`, `Only me here`, `Me everywhere`, or the folder; for an organization-managed winner: `Hidden · {Agent} uses the one your organization manages` (muted, §5.3.3) |
  | Same name at the repository root and in a nested folder, agent loads both | `Also in {other dir} · {Agent} loads both` (warn) |
  | Reserved name | `Not loaded · {Agent} reserves the name "{name}"` (warn) |
  | Replaced for you (Skillmod rule) | `Replaced for you · your Only me here version is used` |
  | Loaded twice (fixable) | `Loaded twice · {dir A} and {dir B}` |
  | Expected duplicate | appends ` · seen twice (expected)` (muted) |
  | Broken link | `Broken link` (danger) |
  | Format problem | `Format problem · {first violation, short}` |
  | Turned off | `Turned off for you` |
  | Waiting for sync | `Waiting for sync` (muted) |
  | Couldn't be placed | `Couldn't be placed · {short reason}` (danger) |
  | Waiting for your OK | `Waiting for your OK · no checksum from your team` (warn) |
  | Symlink caveat | appends ` · may not follow link` |
  | Update available (P1) | appends ` · update available` in accent color |

  "Source short name" is the last two path segments of the identity
  (`github.com/acme/tools` → `acme/tools`); full identity in tooltip.

- **Row actions**: `⋯` button appears on hover and on focus; same items as the
  context menu and the inspector's actions (§5.8).
- Sorting within a group: problems first (couldn't be placed, broken, format,
  waiting for your OK, twice, hidden), then by name. Column headers are not
  clickable (keep it simple).
- Selecting a row opens it in the inspector. Double-click or `Enter` opens
  `SKILL.md`:
  - downloaded copies: the action is labeled `View SKILL.md (Read-Only)` and
    opens the file as-is (the app never makes cache files writable). The
    inspector offers `Use a Local Folder to Edit…` beside it;
  - local folders and found folders: `Open SKILL.md` opens it for editing.

#### Clash and duplicate grouping

When two entries share a name, they are listed in their own groups, and each
row shows the relationship (`Hidden ·…`, `Replaced for you ·…`, or the status
icon on the winner). Selecting either shows the comparison in the inspector
(§5.8.3). The app never merges them into one row.

Two kinds of same-name pair are distinguished everywhere (row, card,
comparison, attention count):

| Pair | What decides | Shown as |
|---|---|---|
| *Only me here* and *Team* skill with the same name | **Skillmod's merge rule**: the local mapping replaces the team mapping in this repository. The agent only ever sees one link. | Team row: *Replaced for you* (muted, not attention). No agent rule sentence. |
| Entries in different places the agent reads (organization-managed vs your home folder vs project folder, two project folders, the repository root vs a nested folder, a Skillmod skill vs a found one) | **The agent's rule** from the agent table | *Hidden* / *both shown* with the agent's rule sentence |

### 5.6 Viewing an agent that isn't set up

Banner above the summary line (info color):

```text
ⓘ Skillmod isn't placing skills for Gemini CLI. This is what Gemini CLI would see
  today. It only gets Skillmod's skills if it happens to read a folder Skillmod
  uses for your other agents.                                [Set up Gemini CLI]
```

`Set up Gemini CLI` opens the confirmation in Flow F15.

### 5.7 Empty states

| Situation | Copy | Actions |
|---|---|---|
| Repository has no `skill.mod` and no skills found | Title `No skills here yet`  Body `Add skills from any Git repository. You choose whether your team gets them or only you.` | `Add Skills…` (primary) |
| No `skill.mod`, but the agent loads skills found in folders | Team group body: `No team skills yet. Skills below were found in {Agent}'s folders but aren't managed by Skillmod.` | `Add Skills…`, and per-row `Manage with Skillmod…` |
| `skill.mod` exists with no skills | Team group body: `skill.mod doesn't list any skills yet.` | `Add Skills…` |
| Filter matches nothing | `No skills match "{query}".` | `Clear Filter` |
| *Needs attention* filter, nothing left | `Nothing needs attention for {Agent}.` | `Show All` |
| No agents enabled | Title `Choose the agents you use`  Body `Skillmod places skills in the folders your coding agents read. Pick at least one agent to see what it loads.` | `Choose Agents…` (opens Settings → Agents) |

### 5.8 Inspector

The inspector explains one skill in sentences first, details second, actions
last. Sections that don't apply are omitted. Its width, hiding it, and the
slide-over below 1100 px are specified in §4.1.

```text
┌──────────────────────────────────────────────┐
│ review                                   [✕] │
│ Reviews diffs against the team style guide   │
│ and flags risky changes.                     │
│                                              │
│ ┌──────────────────────────────────────────┐ │
│ │ ✓ Claude Code loads this skill.          │ │   ← status card
│ └──────────────────────────────────────────┘ │
│                                              │
│ WHO GETS IT                                  │
│ 👥 Team                                      │
│ Everyone who clones product, once skill.mod  │
│ is committed. Listed in skill.mod.           │
│                                              │
│ COMES FROM                                   │
│ acme/tools                                   │
│ https://github.com/acme/tools.git        [⧉] │
│ Folder  skills/review                        │
│ Version v1.2.0              [Change…]        │
│ ↑ v1.3.0 available                           │
│                                              │
│ WHERE CLAUDE CODE READS IT                   │
│ .claude/skills/review                        │
│ → downloaded copy (read-only)   [Reveal]     │
│                                              │
│ STARTUP COST                                 │
│ About 42 tokens per session (estimate)       │
│                                              │
│ OTHER AGENTS                                 │
│ Codex          Loaded                        │
│ Gemini CLI     Not set up                    │
│                                              │
│ ─────────────────────────────────────────    │
│ [Turn Off for Me Here]  [Move to Only Me…] [⋯]│
│ Actions apply to all your agents.            │
│                                              │
│ ▸ Technical details                          │
└──────────────────────────────────────────────┘
```

**Comes from, local folder.** When the source is redirected to a local folder,
*Comes from* shows `✎ Your local folder ../tools` and, on the next line, `For
you only. The team uses v1.2.0.` (or, for a team local folder, `For everyone on
the team. Each clone needs ../tools at the same place.`).

**Comes from, sync pending.** When disk and declaration differ, *Version* shows
`v1.2.0 in place now` and `v1.3.0 after sync [Sync Now]`.

**Comes from, Git URL.** The URL line ends with `[⧉]` (`Copy Git URL`) and a
`Change…` link that opens Change Git URL (§8.8). The link isn't shown for
found-in-folder or can't-be-inspected entries, or in a teammate preview.

**Actions apply to every agent.** The footer always ends with the secondary
line `Actions apply to all your agents in this repository.` (in *Me
everywhere*: `…in every repository.`), because the screen is organized per
agent but edits are not.

#### 5.8.1 Status card copy

The card uses the status color for its icon and a tinted background (except
Loaded, which is neutral). Copy by status:

| Status | Title | Body | Suggested fix (primary button) |
|---|---|---|---|
| Loaded | `{Agent} loads this skill.` | — | — |
| Loaded, symlink fact unknown/unreliable | `{Agent} should load this skill.` | `It's a link Skillmod placed. {Agent}'s support for links is {unknown \| reported as unreliable} ({source}, checked {date}).` | — |
| Loaded, same name in another place, agent shows both | `{Agent} loads this skill and another one with the same name.` | `{Agent} shows both "{name}" skills. Which one it uses may depend on the request. {Rule sentence}` | `Compare` (scrolls to §5.8.3) |
| Loaded, same name at the repository root and in a nested folder | `{Agent} loads this skill and another one with the same name.` | `There's also a "{name}" in {other dir}. {Rule sentence}` | `Compare` |
| Hidden (agent rule) | `{Agent} doesn't load this skill.` | `Another skill named "{name}" wins: the one in {winner group} ({winner folder}). {Rule sentence}` | `Show the Other "{name}"` |
| Hidden by an organization-managed skill | `{Agent} uses your organization's "{name}" instead.` | `Your organization manages a skill with the same name, and it wins over your own and this repository's skills. {Rule sentence} Skillmod can't change it; ask your administrator if you need this one.` | `Show the Other "{name}"` |
| Managed by your organization (the entry itself) | `{Agent} loads this skill from your organization.` | `Your organization's administrator set it up in {dir}. It wins over skills with the same name in your home folder and in repositories. Skillmod doesn't manage it and can't turn it off.` | — |
| Reserved name | `{Agent} won't load this skill.` | `{Agent} reserves the name "{name}" for its own use and never loads a skill with it. Other agents may still load it. To use it with {Agent}, the skill needs another name at its source.` | from a source: `Change Version…`; found in folder: `Reveal in Finder` |
| Replaced for you (Skillmod rule) | `Replaced for you in this repository.` | `Your Only me here "{name}" replaces the team's "{name}" in this repository. This is Skillmod's rule: only one of them is put in place, so your agents see only yours. Teammates still get the team's.` | `Show Mine` |
| Loaded twice (fixable) | `{Agent} sees this skill twice.` | `{Agent} reads both {dir A} and {dir B}, and "{name}" is in each. {cause sentence}` | depends on cause (Flow F11) |
| Loaded twice (expected), agent shows both | `{Agent} sees this skill twice (expected).` | `Skillmod put it in {dir A} and {dir B} for your other agents, and {Agent} reads both.` | `Agent Settings…` |
| In two folders (expected), agent uses one | `{Agent} loads this skill once.` | `Skillmod put it in {dir A} and {dir B} for your other agents. {Agent} reads both and uses the copy in {winning dir}; they're identical. {Rule sentence}` | — |
| In two folders (expected), rule unknown | `{Agent} should load this skill.` | `Skillmod put it in {dir A} and {dir B} for your other agents, and {Agent} reads both. Skillmod doesn't know whether {Agent} lists it once or twice.` | `Agent Settings…` |
| Broken link | `This link is broken.` | `{path} points to {target}, which doesn't exist.` | managed: `Sync to Repair`; unmanaged: `Reveal in Finder` |
| Format problem | `This skill doesn't follow the skill format.` | bullet list of violations (§5.8.2). Then: `{Agent} may still load it, but other agents may not.` | owned folder/local folder: `Open SKILL.md`; from a source: `Change Version…` |
| Turned off | `Turned off for you.` | `This team skill stays in skill.mod for everyone else. You don't get it in this repository, with any of your agents.` | `Turn Back On` |
| Waiting for sync | `Waiting for sync.` | `It's listed, but Skillmod hasn't put it in {Agent}'s folder on this computer yet.` | `Sync Now` |
| Couldn't be placed | `Skillmod couldn't put this skill in place.` | `{long reason}` (per-entry error from core, D15) | by reason: unmanaged folder in the way → `Manage with Skillmod…` + `Reveal in Finder`; symlinked parent → `Reveal in Finder`; invalid skill → `Change Version…`; other → `Retry` |
| Waiting for your OK | `Not in place: your team hasn't recorded a checksum.` | `skill.mod lists {source} {version}, but skill.sum has no checksum for it, so Skillmod won't trust the download on its own. Usually someone forgot to commit skill.sum. Ask them, or check the source and record the checksum yourself.` | `Trust and Record Checksum…` (§9.5) |
| Can't be inspected | `Skillmod can't see inside this place.` | `{Agent} may load skills from {place label}. Skillmod doesn't know which ones, so they aren't counted above.` | — |
| Can't be inspected: synced from your Claude account | `Skillmod can't see inside this place.` | `Claude Code may load skills synced from your Claude account. They live in ~/.claude/skills/synced, which Claude Code manages; Skillmod never changes it. They aren't counted above.` | — |
| Can't be inspected: MCP servers | `Skillmod can't see inside this place.` | `{Agent} may load skills from MCP servers you connected. Skillmod can't ask them which skills they provide, so they aren't counted above.` | — |
| Unknown agent fact | append to any card: `Skillmod doesn't know how {Agent} handles {fact}. This may differ in practice.` where `{fact}` is the specific unknown fact (`same-name skills`, `links`, `parent folders`, `nested folders`, `subfolders of skill folders`) | | |

**Rule sentences** (from the agent table's clash rule; never invented). They
appear **only** for pairs the agent itself resolves — entries in different
places the agent reads. They never appear for *Replaced for you*. Use the
sentence that matches the pair; if the agent table has no rule for that kind of
pair, use the Unknown sentence.

| Agent | Pair | Sentence |
|---|---|---|
| Claude Code | different places (organization, home folder, repository) | `Claude Code uses your organization's skills first, then the ones in your home folder (~/.claude/skills), then this repository's.` |
| Claude Code | repository root and a nested folder | `Claude Code loads both when the same name is in this repository's .claude/skills and in a nested folder's .claude/skills.` |
| Claude Code | reserved name | `Claude Code never loads skills named "synced" or "anthropic-skills".` |
| Codex | any | `Codex shows both, including when one is in a nested folder.` |
| Gemini CLI | any | `Gemini CLI prefers this repository's skills over those in your home folder, then extensions, then built-in skills, and .agents over .gemini.` |
| GitHub Copilot | two project folders | `GitHub Copilot CLI uses the first one it finds, looking in .github/skills, then .agents/skills, then .claude/skills. Other Copilot surfaces may differ.` |
| Cursor, or any pair without a documented rule | — | `Skillmod doesn't know how {Agent} picks between them.` |

Cursor's nested-folder fact is shown as a sentence on the row's card, not a
rule: `Cursor applies skills in {nested dir} only to files in {folder}.`

Each rule sentence has a trailing `ⓘ` with tooltip
`From {source}, checked {date}.` or `Not yet checked against {Agent}'s
documentation.`

#### 5.8.2 Format problem copy

One bullet per violation, plain words, with the offending value quoted:

| Violation | Copy |
|---|---|
| name missing | `The name is missing.` |
| name too long | `The name is {n} characters; the limit is 64.` |
| name bad characters | `The name "{value}" can only use lowercase letters, numbers, and hyphens.` |
| leading/trailing/double hyphen | `The name "{value}" can't start or end with a hyphen or have two in a row.` |
| name ≠ folder (**found-in-folder entries only**) | `The name "{value}" doesn't match its folder "{folder}".` |
| description missing | `The description is missing.` |
| description too long | `The description is {n} characters; the limit is 1,024.` |
| no SKILL.md | `There's no SKILL.md in this folder.` |
| frontmatter unreadable | `The header at the top of SKILL.md can't be read: {detail}.` |

*name ≠ folder* is reported only for skills found in folders, where the folder
the agent reads really is mismatched. It is **never** reported for skills in a
downloaded version or local folder, because Skillmod places their link under a
folder named after `name`, so the rule is satisfied by construction.

For skills from a source, add: `Skillmod never edits downloaded skills. Fix it
in {source}, or choose another version.`

#### 5.8.3 Same-name comparison

When the selected entry shares a name with another entry for this agent:

```text
TWO SKILLS NAMED "review"
                     ✓ Loaded by Claude Code      Hidden
Who gets it          Me everywhere                Team
Comes from           Your local folder ~/skills   acme/tools v1.2.0
Where                ~/.claude/skills/review      .claude/skills/review
Rule                 Claude Code uses your organization's skills first, then
                     the ones in your home folder (~/.claude/skills), then
                     this repository's. ⓘ

[Turn Off the Team One for Me Here]   [Remove Mine from Every Repository…]
```

For an *Only me here* / *Team* pair the comparison reads instead:

```text
TWO SKILLS NAMED "triage"
                     ✓ Used                       Replaced for you
Who gets it          Only me here                 Team
Comes from           acme/tools commit 3f2a1c9    acme/tools v1.2.0
Rule                 Skillmod uses your Only me here version in this
                     repository. Your agents only see yours.

[Remove Mine…]
```

Available fixes depend on the pair (Flow F10). If no in-app fix is possible,
the section ends with `To change which one {Agent} loads, rename or remove one
of them at its source.`

**Layout at any inspector width.** The comparison is not a resizable split; it
follows the inspector's width (§4.1.1). The label column is as wide as its
longest label; the two value columns share the rest equally, and values wrap
rather than truncate (paths may break at `/`). When each value column would be
narrower than 120 px (a narrow inspector or large text), the comparison stacks:
one block per skill, titled with its column heading (`✓ Loaded by Claude Code`,
`Hidden`), with the same rows underneath. The rule sentence and buttons stay
below both.

#### 5.8.4 Actions by kind of entry

Buttons shown in the inspector footer (first two as buttons, rest in `⋯`);
the same set appears in the row's `⋯` and context menu. Destructive items are
last, after a separator.

| Entry | Actions |
|---|---|
| Team skill | `Turn Off for Me Here`, `Move to Only Me Here…`, `Change Version…`, `Use a Local Folder…`, `View SKILL.md (Read-Only)`, `Reveal in Finder`, — `Remove from Team…` |
| Team skill turned off | `Turn Back On`, `View SKILL.md (Read-Only)` |
| Team skill replaced for you | `Show Mine`, `View SKILL.md (Read-Only)` |
| Only me here skill | `Share with Team…`, `Change Version…`, `Use a Local Folder…`, `View SKILL.md (Read-Only)`, `Reveal in Finder`, — `Remove…` |
| Me everywhere skill | `Change Version…`, `Use a Local Folder…`, `View SKILL.md (Read-Only)`, `Reveal in Finder`, — `Remove from Every Repository…` |
| Found in folder | `Manage with Skillmod…`, `Open SKILL.md`, `Reveal in Finder` |
| Managed by your organization | `View SKILL.md (Read-Only)`, `Reveal in Finder` (no Manage, no Turn Off) |
| Can't be inspected | (none) |
| Any skill using a local folder | `Open SKILL.md` replaces `View…`; adds `Stop Using Local Folder…` |
| Couldn't be placed / Waiting for your OK | the card's fix first, then the actions of its group |

For downloaded copies, `Use a Local Folder to Edit…` appears next to `View
SKILL.md (Read-Only)` in the inspector.

The menu items `Turn Off for Me Here` and `Move to Only Me Here…` always carry
a second line of description in menus, because they're easy to confuse:

- `Turn Off for Me Here` — `Your team keeps it. You stop getting it in this
  repository, with all your agents.`
- `Move to Only Me Here…` — `Removes it from the team's skill.mod. You keep
  it.`

**Found in folder, no Turn Off.** The inspector for a found-in-folder entry
adds the sentence: `Skillmod can't turn this off because it doesn't manage it.
Manage it with Skillmod, or move the folder yourself.`

#### 5.8.5 Technical details (collapsed by default)

Monospace key–value list, all copyable:

```text
Origin          repository layer (skill.mod)
Placement       in place (link)  |  waiting for sync  |  couldn't be placed: {reason}
Identity        github.com/acme/tools
Git URL         https://github.com/acme/tools.git
Version         v1.2.0          (or the full stored commit version)
Commit          3f2a1c9e0b7d…
Directory       skills/review
Agent reads     /Users/me/code/product/.claude/skills/review
Link target     ~/Library/Caches/skillmod/…/skills/review
Manifest line   skill.mod:7   map github.com/acme/tools "skills/review"
```

`Manifest line` is a link that opens the file in the default editor (P2: at the
line).

---

## 6. Sources tab

### 6.1 Purpose

Manage the Git repositories this repository draws skills from: versions,
updates, Git URLs, local folders, things turned off, and unused sources. The
agent bar is hidden on this tab (§4.4).

### 6.2 Layout

```text
[Skills] [ Sources ]                 [Verify…]  [Check for Updates]  [+ Add Skills]

● Not committed yet — teammates don't have these changes.        [Show Changes]

TEAM
acme/tools                                                     v1.2.0 ↑ v1.3.0
github.com/acme/tools · from https://github.com/acme/tools.git
3 skills: review, lint, deploy-notes                       [Change Version…] [⋯]
─────────────────────────────────────────────────────────────────────────────────
old/experiments                                                         v0.2.0
not used by any skill                                          [Remove Unused…]

ONLY ME HERE
acme/tools — your version                                       commit 3f2a1c9
overrides the team's v1.2.0 for you                       ↑ v1.3.0 (first tagged)
1 skill: review                                            [Change Version…] [⋯]
─────────────────────────────────────────────────────────────────────────────────
platform/skills                        ✎ Your local folder ../platform-skills
for you only · the team uses v0.4.1
2 skills: oncall, runbook                              [Stop Using Local Folder…] [⋯]

TURNED OFF
review     turned off for you · the team still has it                [Turn Back On]
notes      turned off for you · no team skill has this name now        [Remove]
```

- **Layout:** one column of cards in the main pane, with no inspector and no
  divider of its own. The only divider on this tab is the sidebar's (§4.1.1);
  the main pane runs to the window's right edge, and cards stretch with it.
- One card per declaration, grouped by who gets it (*Team*, *Only me here*).
  The user workspace shows only *Me everywhere*.
- The not-committed line (§4.5) appears at the top whenever it applies.
- The version is right-aligned. If an update within the same major version
  exists: `↑ {version}` in accent color; tooltip `Update available`. If only a
  newer major exists: `↑ {version} (major)` in secondary text; tooltip `A new
  major version may include breaking changes. Review before switching.`
- **Commit and non-version-tag pins**: when the source has a stable version
  tag, show `↑ {version} (first tagged)` in accent color; tooltip `This source
  is pinned to an exact commit. {version} is its newest stable version; switching
  moves you from a commit to a version.` `Update All` includes these (matching
  `update`).
- A card for a source declared in both *Team* and *Only me here* explains the
  override in its secondary line, as shown.
- Every card shows the identity and the Git URL on its second line
  (`{identity} · from {url}`), so forks are visible.
- `⋯` menu: `Use a Local Folder…`, `Change Git URL…` (§8.8), `Copy Git URL`,
  `Open Source Page` (only for `https://` URLs on known hosts), — `Remove
  Source…` (removes the declaration and every skill from it in this group).
- If any source is unused, a footer line: `{n} sources aren't used by any
  skill. [Remove Unused Sources…]`. Sources the user declared with no skills on
  purpose (§8.1 *Add Source Only*) are unused too; the card says `not used by
  any skill yet` and `Remove Unused` lists them like any other.
- `Check for Updates` queries versions for every source (network; cancellable).
  Result toast: `{n} updates available` or `Everything is up to date.` A
  source whose lookup fails keeps its card and gets one line under it in
  danger color: `Can't check for updates: {short reason}` with the §9.6 next
  step as a link (e.g. `Change Git URL…` for *repository not found*, `Copy
  Command` for an SSH key that isn't loaded). The toast then reads `{n} updates
  available. Couldn't check {k} sources.` or `Couldn't check {k} sources.
  Everything else is up to date.`
- `Verify…` runs Verify for this workspace (§8.9).

### 6.3 Turned off

Every `disable` entry in any manifest of this view is listed under `TURNED
OFF`, so no hidden state affects future additions:

| Entry | Copy | Action |
|---|---|---|
| Local disable that hides a team skill | `{name}  turned off for you · the team still has it` | `Turn Back On` |
| Leftover local disable (no team skill of that name) | `{name}  turned off for you · no team skill has this name now. If the team adds "{name}" later, you won't get it.` | `Remove` (undoable, no confirmation) |
| Committed disable in `skill.mod` | `{name}  turned off in skill.mod for the team` + `· has no effect` when nothing it could hide exists (Q16) | `Remove from Team…` (confirmation names skill.mod) |
| Committed disable re-enabled by a local skill of the same name | `{name}  turned off in skill.mod · your Only me here "{name}" turns it back on for you` | — |

The section is omitted when there are no `disable` entries.

### 6.4 Empty state

`This repository doesn't draw skills from any Git repository yet.`
`[Add Skills…]`

---

## 7. Me everywhere

Same shell as a repository workspace, with these differences:

- Header title `Me everywhere`; subtitle
  `Your skills on this computer · {sync line}`.
- Explanatory line under the header (dismissible, remembered):
  `Skills here are available to your agents in every repository, even ones
  without skill.mod. Repositories can't turn them off.`
- The Skills tab shows only user-level entries for the selected agent: *Me
  everywhere*, *Found in folders* (user-level folders), *Can't be
  inspected*. The summary line reads `{Agent} loads {n} of your skills in every
  repository. They add about {tokens} tokens to every session (estimate).`
- `Add skills` defaults to *Me everywhere* and hides the other choices.
- No not-committed indicator: your files here are never in Git. Remove
  confirmations carry the "Undo is available only until you quit" note (§8.4).
- A **Clashes** subsection appears when a user skill has the same name as a
  skill in any watched repository: `"{name}" is also a skill in {repo}, {repo}.`
  Each repository name links to that repository's comparison (§5.8.3).
- Empty state: Title `No skills for you everywhere yet`, body `Skills you add here follow
  you into every repository.` `[Add Skills…]`.

---

## 8. Sheets and dialogs

All sheets: title in sentence case, one primary button (right), `Cancel`
(left of primary, `Esc`). Sheets have the fixed widths in §12.3 and aren't
resizable; the only resizable split inside a sheet is the review divider
(§4.1.1, §8.3). Long operations show progress in the sheet with a
`Cancel` that aborts the operation; nothing is written until the final step
(per contract, a cancelled edit writes nothing).

### 8.1 Add skills

Single sheet with three stacked sections that unlock in order, and a footer
that is **always visible** (it doesn't scroll) holding the scope choice and the
primary button. Earlier sections stay editable; changing one resets the ones
after it.

```text
┌ Add skills to product ──────────────────────────────────────────────────────┐
│                                                                             │
│ 1  WHERE ARE THE SKILLS?                                                    │
│    [ github.com/acme/tools                                         ▾ ]      │
│    A Git URL or host path. Recent: acme/tools, platform/skills              │
│    Saved as github.com/acme/tools from https://github.com/acme/tools.git    │
│    [Edit]                                              [Find Skills]        │
│                                                                             │
│ 2  VERSION                                                                  │
│    [ Latest — v1.3.0                                               ▾ ]      │
│                                                                             │
│ 3  SKILLS                                       [Filter…]  Select all       │
│    ☑ review        Reviews diffs against the team…        skills/review     │
│    ☐ lint          Runs the project's linters…            skills/lint       │
│    ☐ triage        Already in Team                         skills/triage    │
│    ☐ helper        ⚠ The description is missing.           skills/helper    │
│    ☐ notes         2 folders have this name — choose one:                   │
│                    ○ skills/notes   ○ legacy/notes                          │
│    Add by Folder Path…                                                      │
│                                                                             │
│    ⚠ Claude Code already loads a skill named "review" from Me everywhere.   │
│      It will hide this one.                                                 │
├─────────────────────────────────────────────────────────────────────────────┤
│ WHO SHOULD GET THEM?  ( Only me here | Team | Me everywhere )               │
│ Saved in skill.local.mod. Only you, in this repository. Never committed.    │
│                                                                             │
│ Add Source Without Skills (P1)      [Cancel]   [Add 1 Skill Only for Me Here]│
└─────────────────────────────────────────────────────────────────────────────┘
```

Section details:

1. **Where**
   - Accepts a host path (`github.com/acme/tools`) or a Git URL
     (`https://…`, `git@…`, `ssh://…`, `file://…`, or an absolute path).
     Placeholder: `github.com/owner/repo or a Git URL`.
   - Dropdown suggests sources already declared in any watched repository or
     the user layer.
   - **Identity and URL are always shown** once the input parses, as
     `Saved as {identity} from {url}` with an `Edit` disclosure revealing two
     fields, `Name in skill.mod` (identity) and `Git URL`. Derivation is done by
     core (D22); the app only displays it:
     - host path → identity as typed; URL `https://{host path}.git`;
     - `https://host/owner/repo(.git)`, `git@host:owner/repo.git`,
       `ssh://…` → identity `host/owner/repo`; URL as typed;
     - `file://` or a filesystem path → no identity can be derived; the `Name
       in skill.mod` field opens automatically, empty and required, with the
       hint `Choose a stable name, e.g. example.com/you/tools. Keep it the same
       for as long as you use this source.`
     - Tooltip on `Name in skill.mod`: `The name skill.mod uses for this
       source. A fork is a different source and needs its own name.`
   - If the identity is already declared in this view **with the same URL**,
     say `Using the source already in {file}: {url}`.
   - If the identity is already declared **with a different URL**, show
     (blocking): `{identity} is already in {file} from {other url}. To switch
     to {new url}, use Change Git URL… on the Sources tab. To add a fork next
     to it, give it its own name.` `[Change Git URL…]` `[Edit Name]`.
   - **Local-only URL with Team** (`file://` or a filesystem path while *Team*
     is selected): warning above the footer, `Teammates can't reach {path}.
     Use a URL they can clone, or add it only for you.` plus a checkbox
     `Teammates have this exact path too (for example, a shared drive)`. The
     primary button stays disabled until the box is checked or the scope
     changes. The warning reappears if the user switches back to Team.
   - `Find Skills` (or `Enter`) lists versions. Progress: `Looking up versions
     of {source}…` with `Cancel`.
   - Errors (inline, under the field): every Git access failure uses the
     inline form and next-step buttons of §9.6 (*can't reach host*,
     *repository not found*, *sign-in needed*, *sign-in refused*, *SSH key not
     loaded*, *SSH key refused*, *unknown SSH host*, *SSH host key changed*).
     `Edit URL` focuses the field with its text selected. Besides those:
     - `That isn't a Git URL or host path.`
     - Offline: `You're offline. Adding skills needs a connection, unless this
       version is already downloaded.`
2. **Version** — the version picker (§8.2). Changing it rescans skills.
   Progress: `Downloading {source} {version}…`.
   - **Local folder in use.** If this source already has a local folder in
     this view (from any file), section 2 shows instead: `✎ Scanning your
     local folder {path} (used instead of {version})` with a link `Scan a
     downloaded version instead`. Section 3 then lists the skills in the local
     folder, including new skills that aren't in any version yet (Flow F19).
3. **Skills**
   - One row per `SKILL.md` found (name, description, folder). Rows are
     checkboxes.
   - Already added in this view: disabled checkbox, text `Already in {group}`.
   - A name found in more than one folder: radio buttons to pick the folder
     (contract: must be selected by directory).
   - **Any format problem disables the checkbox** (design.md requires a valid
     `SKILL.md` for every mapped directory). The row shows the first violation
     (§5.8.2 copy) in danger color; the tooltip lists all of them. *Name ≠
     folder* is never checked here (§5.8.2).
   - Search filter appears when more than 8 skills are found.
   - **Only in your local folder** (local-folder scan, Team selected): a skill
     that isn't in the team's pinned version can't be added for the team. Row
     text: `Only in your local folder — not in {version} yet.` Checkbox
     disabled while *Team* is selected, enabled for *Only me here*. Tooltip:
     `Teammates don't have your folder. Add it only for you now, then share
     it after you tag a version that contains it.`
   - **Add by Folder Path…** (always present under the list) reveals a field
     `Folder inside {source}, e.g. skills/review` and a `Check` button. Core
     validates it like any mapping (relative, inside the source, no links,
     valid `SKILL.md`). On success a selected row is added to the list; errors
     use §5.8.2 copy or `That folder doesn't exist in {source} {version}.` /
     `The folder must be inside {source}.` / `Skillmod can't use folders that
     contain links.`
   - **Scan limit reached**: when the bounded scan stops early, a line under
     the list: `Stopped after {n} folders; some skills may be missing. [Add by
     Folder Path…]`.
   - None found: `No skills found in {source} {version}. Skillmod looks for
     SKILL.md files up to {depth} folders deep. [Add by Folder Path…]`
   - **Predicted problems** (dry run, D11), listed under the skill list, one
     line per selected skill and enabled agent:
     - name clash in a place the agent reads: `{Agent} already loads a skill
       named "{name}" from {group}. {outcome}` where outcome is `It will hide
       this one.`, `This one will hide it.`, or `It will show both.`
     - same name inside the chosen group: `Adding both to {group} isn't
       allowed — names must be unique.` (blocks)
     - reserved name, *Team* or *Only me here*: `{Agent} reserves the name
       "{name}" and won't load this skill. Your other agents will.` (warning;
       allows)
     - reserved name, *Me everywhere*, with Claude Code enabled: `Claude Code
       uses ~/.claude/skills/{name} for its own purposes, so Skillmod won't
       put a skill there. Add it to a repository instead.` (blocks that
       skill)
     - Skillmod's own rule: `Your Only me here "{name}" will replace the
       team's in this repository.` / `Your Only me here "{name}" will keep
       replacing this one for you.` (info; no agent named)
     - unmanaged folder in the way: `A folder named {name} already exists in
       {dir} and isn't managed by Skillmod, so this skill can't be placed
       there. [Manage It Instead…]` (blocks that skill; `Manage It Instead…`
       closes this sheet and opens §8.6 with source and version prefilled)

**Footer: Who should get them?** A segmented control, always visible:

| Choice | Secondary line |
|---|---|
| `Only me here` | `Saved in skill.local.mod. Only you, in this repository. Never committed.` |
| `Team` | `Saved in skill.mod. Teammates get it only after you commit skill.mod and skill.sum.` (+ `This creates skill.mod in {repo}.` if it doesn't exist) |
| `Me everywhere` | `Saved in your skills on this computer. You get it in every repository.` |

- **Default**: the choice the user last made in this repository (remembered
  across sessions in user state); the first time, *Only me here*. In the *Me
  everywhere* workspace the control is hidden and the scope is fixed.
- **Primary button names the scope**: `Add {n} Skill(s) Only for Me Here`,
  `Add {n} Skill(s) to Team`, `Add {n} Skill(s) for Me Everywhere`. Disabled
  until ≥1 skill is selected and nothing blocks.
- **Add Source Without Skills** (P1, link button left of `Cancel`): writes only
  the source declaration in the chosen scope (design.md allows declarations
  with no skills). Confirmation toast: `Added {source} {version} to {group}
  without skills. [Add Skills…] [Undo]`.

On success: sheet closes, the new rows are selected and briefly highlighted,
a sync runs, and a toast shows (§9.3):

- Team: `Added review to Team. Teammates get it after you commit skill.mod and
  skill.sum.` `[Show Changes]` `[Undo]` — and the not-committed indicator (§4.5)
  appears and stays until the files are committed.
- Only me here: `Added review only for you, in this repository.` `[Undo]`
- Me everywhere: `Added review for you in every repository.` `[Undo]`

### 8.2 Version picker

Used in Add skills (§8.1), Change version (§8.3), Change Git URL (§8.8), and
Manage with Skillmod (§8.6). A dropdown (420 px wide, at most 420 px tall,
scrolling) with a search field and sections:

```text
[ v1.3.0                                    ▾ ]   ← the closed control
┌─────────────────────────────────────────────┐
│ [🔍 Search versions or paste a commit ID… ] │
│  Latest — v1.3.0                            │  ← always first; resolves when chosen
│ STABLE                                      │
│  v1.3.0                         Nov 28, 2026│
│  v1.2.0   current               Oct 2, 2026 │
│  v1.1.4                         Aug 19, 2026│
│  v0.9.0   Major                 Mar 3, 2026 │
│  Show 14 more                               │
│ ▸ PRE-RELEASES (2)                          │  ← collapsed unless see below
│ ▸ OTHER TAGS (3)                            │
│ ─────────────────────────────────────────── │
│  Pin a specific commit…                     │
└─────────────────────────────────────────────┘
```

**Sections and rows**

- **Latest** is always first. Its secondary text says what it resolves to now:
  `v1.3.0`; `newest pre-release v2.0.0-rc.1` when no stable tag exists; or
  `newest commit 9be01c2 (no version tags)` when there are no version tags.
  The manifest always stores the resolved version, never "latest", and every
  button and toast names the resolved version.
- **Stable** lists canonical semantic tags without a pre-release part, newest
  version first (by version order, not date). The first 5 show; `Show {n}
  more` reveals the rest in place. Each row: version, chips, and the tag's
  commit date (`MMM D, YYYY`; tooltip `Tagged commit 3f2a1c9, {full date}`).
- **Pre-releases** (`v2.0.0-rc.1`, `v1.4.0-beta.2`): collapsed by default,
  header `PRE-RELEASES ({n})`. Expanded by default when the current pin is a
  pre-release, when there are no stable tags, or when a search matches one.
  Rows carry a `Pre-release` chip.
- **Other tags**: tags that aren't canonical version numbers (`nightly`,
  `release-2024`, and also `1.2.0` or `v1.2`, which lack the `v` or a part).
  Collapsed by default, header `OTHER TAGS ({n})`; expanded when the current
  pin came from one or a search matches. Each row: tag name, then secondary
  `saved as commit {short} · {date}`, because the manifest stores the commit,
  not the tag name.
- **Pin a specific commit…** is always last (§8.2.1).
- Chips: `current` on the pinned version (for a commit pin, on the matching
  commit row or the commit field), `Major` on versions in a different major
  than the current pin, `Pre-release` on pre-releases. A version that is
  already downloaded shows a `download` icon at the far right with the tooltip
  `Downloaded on this computer`.

**Search**

- The field has focus when the dropdown opens; typing filters every section
  at once (case-insensitive substring of the tag name; a leading `v` is
  optional, so `1.3` matches `v1.3.0`). Collapsed sections that contain a
  match expand while the search is active; `Show {n} more` is ignored.
- A string of 7–64 hex characters also matches commit IDs of listed tags, and
  offers a row `Pin commit {text}…` that opens §8.2.1 with the text filled in.
- No match: `No tag matches "{query}".` If the query looks like a branch name
  (`main`, `master`, `develop`, or any name core reports as a branch, D27):
  `"{query}" looks like a branch. Skillmod pins tags and commits, never
  branches, because a branch moves. Choose a tag, or paste the full ID of the
  commit you want.` (A one-click "pin the branch's current commit" is not
  offered: design.md lets only `latest` read a moving ref. See §15 Q24.)

**Choosing**

- `"{tag}"` from *Other tags* shows the helper line under the control:
  `"{tag}" isn't a version number, so Skillmod pins the commit it points to
  today ({short}). If the tag moves later, you stay on this commit.`
- A pre-release shows: `{version} is a pre-release. It may change before the
  final release; Check for Updates won't move you to a pre-release on its
  own.`
- A different major shows: `This is a new major version and may include
  breaking changes.` (also in the §8.3 warnings).

**Keyboard**

`Space`, `Enter`, or `⌥↓` on the closed control opens it. In the open
dropdown: typing goes to the search field; `↓`/`↑` move through rows (skipping
section headers, but stopping on `Show {n} more` and collapsed headers);
`→`/`←` or `Enter` on a section header expands/collapses it; `Enter` on a
version chooses it and closes the dropdown; `Esc` clears the search, then a
second `Esc` closes the dropdown without changing the choice; `Tab` closes it
and moves focus on. `Home`/`End` go to *Latest* / *Pin a specific commit…*.

**States**

| State | What shows |
|---|---|
| Loading | Control reads `Looking up versions…` with a spinner; the dropdown shows 4 skeleton rows and `Cancel`. If loading takes over 10 s, add `Still looking up versions of {source}…`. |
| Loaded, no tags at all | Only *Latest* (`newest commit {short} (no version tags)`) and *Pin a specific commit…*, plus the line `{source} has no tags yet.` |
| Offline | Only versions already downloaded, under the heading `DOWNLOADED ON THIS COMPUTER`, with the note `Offline — showing downloaded versions only.` *Latest* and *Pin a specific commit…* are disabled with the tooltip `Needs a connection.` |
| Error | The control reads `Couldn't look up versions`; under it the §9.6 inline form and next step for the error, plus `[Try Again]`. Already-downloaded versions are still offered under `DOWNLOADED ON THIS COMPUTER`. |

#### 8.2.1 Pin a specific commit

Choosing `Pin a specific commit…` replaces the dropdown's list with:

```text
┌─────────────────────────────────────────────┐
│ ← Back to versions                          │
│ Commit ID                                   │
│ [ 3f2a1c9e0b7d4c1a…                       ] │
│ Paste the full commit ID (40 characters, or │
│ 64 for SHA-256 repositories).               │
│                                             │
│ ✓ 3f2a1c9 "Tighten review checklist"        │
│   Nov 4, 2026 · by Dana Lee                 │
│ ⓘ v1.2.0 points to this commit. [Use v1.2.0]│
│                              [Pin Commit]   │
└─────────────────────────────────────────────┘
```

- Accepts 40 or 64 hex characters (spaces trimmed, case ignored). Checking
  starts 300 ms after typing stops, or on `Enter`.
- Fewer characters: `Use the full commit ID. Short IDs can become ambiguous.`
  (no lookup). Not hex: `A commit ID uses only 0–9 and a–f.`
- Checking: `Looking for commit {short} in {source}…` with `Cancel`.
- Found: `✓ {short} "{first line of the commit message}"` and `{date} · by
  {author name}`, so the user can recognise the commit before pinning. Below,
  if one or more version tags point to it: `ⓘ {tag} points to this commit.`
  `[Use {tag}]` (chooses the tag instead; recommended because updates work
  better from a version). `Pin Commit` (`Enter`) chooses it; the control then
  reads `commit {short} · {date}`.
- Not found: `{source} has no commit {short}. Check the ID. If the commit is
  on a branch that hasn't been pushed, push it first.`
- The server refuses to send a commit by ID (D27): `{host} won't send a
  commit by its ID unless a tag or branch includes it. Choose a tag, or ask
  whoever maintains {source} to tag it.`
- Git access errors: §9.6.
- `← Back to versions` (or `Esc` with an empty field) returns to the list.
- Pinning to a commit stores the pseudo-version (§2 *Versions*); the word
  "pseudo-version" isn't shown.

### 8.3 Change version (with review)

Opened from a skill (`Change Version…`) or a source card.

```text
┌ Change version of acme/tools ───────────────────────────────────────────────┐
│ Currently v1.2.0 (Team)                                                     │
│ New version  [ v1.3.0                                              ▾ ]      │
│ Apply to     ● Team (after you commit)   ○ Only me here                     │
│                                                                             │
│ This changes every skill product uses from acme/tools: review, lint.        │
│                                                                             │
│ WHAT CHANGES                                                    v1.2.0→1.3.0│
│  review        Changed · 3 files  (+24 −6)                       [Show ▾]   │
│     SKILL.md            +12 −3                                              │
│     scripts/check.sh    +12 −3                                              │
│  lint          No changes                                                   │
│  ─ Not used here ─                                                          │
│  triage        New in v1.3.0                                                │
│                                                                             │
│  ⚠ lint was renamed to "lint-all" in v1.3.0. It will appear under the new   │
│    name.                                                                    │
│                                                                             │
│                              [Cancel]   [Switch Team to v1.3.0]             │
└─────────────────────────────────────────────────────────────────────────────┘
```

- **Apply to**: shown only inside a repository. *Team* edits the team
  declaration in `skill.mod`; its secondary line reads `Teammates switch after
  you commit skill.mod and skill.sum.` *Only me here* adds your own version
  that overrides the team's for you only, in `skill.local.mod` (P1). Default:
  the group the source currently belongs to.
- The review loads after a version is chosen: `Comparing v1.2.0 and
  v1.3.0…` (cancellable). It lists, first, skills this view uses from the
  source; then, under `Not used here`, skills added or removed in the source.
- Per skill: `No changes`, `Changed · {n} files (+a −b)`, `New in {v}`,
  `Removed in {v}`, `Renamed to "{new}"`, `Description changed`, `Format
  problem in {v}`.
- `Show` expands a file list; clicking a file shows a unified text diff in a
  monospace pane (binary: `Binary file changed`). Large diffs are truncated at
  2,000 lines with `Open full diff in Terminal` which copies the equivalent
  `skillmod diff` command.
- **File list and diff split.** The diff pane opens below the file list, not
  beside it (the sheet is 720 px wide, and unified diffs need the full width).
  Between them is the review divider (§4.1.1): diff pane 60% of the review
  area by default, file list at least 96 px, diff pane at least 160 px, drag or
  arrow keys to resize, double-click or `Enter` to reset. The diff pane's header
  shows the file path and a `✕` (`Close Diff`); clicking another file replaces
  the diff, clicking the open file again closes it. Long lines scroll
  horizontally inside the diff pane. While a diff is open, the sheet grows to
  its tallest (window height minus 48 px above and below) and the buttons stay
  pinned at the bottom. If even then the area is shorter than both minimums
  (small window, large text), the diff pane keeps its minimum, the file list
  shrinks to its own, and the sheet body scrolls. The proportion is remembered
  for every review (§4.1.5).
- **One review component everywhere** (decision 20). The same review, with
  the same file list, diff pane, review divider, and saved proportion, appears
  in Change Git URL (§8.8) and `Review Changes…` in Trust and Record Checksum
  (§9.5), both required in this build round, and in `Show Differences` in
  Manage with Skillmod (§8.6), which is P1. Only the two sides being compared
  and the header line differ; see each section.
- **Blocking problems** (disable the primary button, red): a used skill folder
  doesn't exist in the new version: `skills/review doesn't exist in v2.0.0.
  Remove review first, or pick another version.`; a used skill has a name format
  problem in the new version; a rename causes a name clash in the same group.
- **Warnings** (allow): rename, major version change (`This is a new major
  version and may include breaking changes.`), description changes that grow
  startup cost by more than 25% (`Startup cost goes from about 42 to 96 tokens
  per session.`), a pre-release (`v2.0.0-rc.1 is a pre-release. It may change
  before the final release.`), a move from a version to a commit (`You're
  pinning a commit instead of a version. Check for Updates will only offer the
  source's newest stable version from here.`), a used skill getting a reserved
  name (`"{name}" in {version} is a name Claude Code reserves, so Claude Code
  won't load it.`).
- **Currently** line by pin kind: `Currently v1.2.0 (Team)` or `Currently
  commit 3f2a1c9 · Nov 4, 2026 (Team)`. A pin made from an *Other tags* entry
  also reads as a commit, because the tag name isn't stored.
- Primary button names the scope and the version as shown: `Switch Team to
  {version}`, `Switch to {version} Only for Me Here`, or (Me everywhere)
  `Switch to {version}`, where `{version}` is `v1.3.0`, `v2.0.0-rc.1`, or
  `commit 3f2a1c9`. Disabled while the review loads, when nothing changed
  (the current version is chosen: tooltip `That's the current version.`), and
  while anything blocks.
- **States.**

  | State | What shows |
  |---|---|
  | Looking up versions | The version picker's loading state (§8.2); the review area reads `Choose a version to see what changes.` |
  | Comparing | `Comparing v1.2.0 and v1.3.0…` with a progress bar for downloads and `Cancel` (cancels the comparison only; the sheet stays). |
  | Nothing changes | `No skill this repository uses changes between v1.2.0 and v1.3.0.` (the `Not used here` part still lists additions and removals). |
  | Offline | Only downloaded versions are offered (§8.2). If both versions are downloaded, the review works; otherwise `Offline — the review needs {version} downloaded first.` and the primary button stays enabled only for downloaded versions. |
  | Error | `Couldn't compare: {reason}` with §9.6 next steps and `[Try Again]`. The primary button is disabled until a comparison succeeds. |
  | File changed outside Skillmod | Reload strip (F18). |

- **Keyboard.** Initial focus is the version picker. `Tab` order: version
  picker → `Apply to` → review list (one stop, arrows move between skills and
  files, `→`/`Enter` expand a skill, `Enter` on a file opens its diff) →
  review divider → diff pane → `Cancel` → primary. `⌘Enter` applies when the
  primary button is enabled. `Esc` closes the sheet (cancelling any lookup or
  comparison; nothing is written).
- **Undo.** The toast's `Undo` and `⌘Z` restore the previous `repo` line and
  `skill.sum` / `skill.local.sum` lines exactly, then sync.
- Toasts:
  - Team: `acme/tools is now v1.3.0 in skill.mod. Teammates switch after you
    commit skill.mod and skill.sum.` `[Show Changes]` `[Undo]`; the
    not-committed indicator (§4.5) appears.
  - Only me here: `You now use acme/tools v1.3.0 in this repository. The team
    stays on v1.2.0.` `[Undo]`
  - Me everywhere: `acme/tools is now v1.3.0 in every repository.` `[Undo]`
- If the chosen version was already downloaded from a different Git URL, the
  review shows the blocking error from §8.8.

### 8.4 Confirmations

Each confirmation names the affected people and files. Copy:

| Action | Title | Body | Primary |
|---|---|---|---|
| Share with team | `Share "{name}" with your team?` | `It moves from skill.local.mod to skill.mod. Teammates get it after you commit skill.mod and skill.sum and they pull. Skillmod doesn't commit for you.` + file summary. Blocked if the skill only exists in your local folder: `"{name}" isn't in {version} yet. Tag a version that contains it, switch to it, then share.` | `Share with Team` |
| Move to only me here | `Move "{name}" to Only me here?` | `It's removed from skill.mod and added to skill.local.mod. You keep it; teammates lose it once you commit skill.mod. To stop getting it yourself while your team keeps it, use Turn Off for Me Here instead.` | `Move to Only Me Here` |
| Turn off for me here | none — immediate with Undo toast `Turned off review for you in this repository (all your agents). Your team still has it.` `[Undo]` | | |
| Remove from team | `Remove "{name}" from the team?` | `Teammates lose it once you commit skill.mod. The downloaded copy stays until you clean up downloads.` | `Remove` (destructive style) |
| Remove (only me here) | `Remove "{name}"?` | `Only affects you, in this repository. skill.local.mod isn't in Git, so Undo is available only until you quit Skillmod.` | `Remove` |
| Remove from every repository | `Remove "{name}" from every repository?` | `It's removed from your skills on this computer. Repositories that list it for their team are not affected. This file isn't in Git, so Undo is available only until you quit Skillmod.` | `Remove` |
| Remove source | `Remove {source} from {group}?` | `This also removes {n} skills: {names}.` + (Team) `Teammates lose them once you commit skill.mod.` / (Only me here, Me everywhere) the untracked-file Undo note | `Remove Source` |
| Remove unused sources | `Remove {n} unused sources?` | list of sources + `No skill uses them.` | `Remove` |
| Remove repository from Skillmod | `Stop watching {repo}?` | `Skillmod stops syncing it and removes the links it created there. Your skill.mod and skill.local.mod files are not changed.` | `Stop Watching` |

**File summary** (shown in confirmations that touch more than one file, and in
Share/Move): a compact list with line counts, e.g.

```text
skill.mod          + map github.com/acme/tools "skills/review"
skill.local.mod    − map github.com/acme/tools "skills/review"
skill.sum          + 1 checksum
```

The raw lines are monospace and secondary; this is the one place directive
syntax is shown outside Technical details, because the user is about to change
a committed file.

Note on Remove repository: see spec question Q9 — whether links are removed.

### 8.5 Use a local folder

```text
┌ Use a local folder for acme/tools ──────────────────────────────────────────┐
│ Work on these skills in a folder on your disk. Skills come from the folder  │
│ instead of v1.2.0, and edits to their files show up immediately.            │
│                                                                             │
│ Folder   [ ../tools                                    ] [Choose…]          │
│          ✓ Found review, lint                                               │
│                                                                             │
│ Apply to ● Only me here (recommended)                                       │
│          ○ Team — teammates need the same folder at the same relative path  │
│                                                                             │
│                           [Cancel]   [Use Local Folder Only for Me Here]    │
└─────────────────────────────────────────────────────────────────────────────┘
```

- In the user workspace, *Apply to* is hidden (user layer).
- Validation runs as soon as a folder is chosen: every skill used from this
  source must exist in the folder with a valid `SKILL.md`.
  - `✓ Found {names}`
  - `✕ {folder} is missing in this folder.` (blocks)
  - `✕ {name}: {first violation}` (blocks; full list in tooltip)
- The path is saved relative to the manifest when the folder is inside or
  beside the repository, otherwise absolute. The field shows exactly what will
  be saved.
- Skills using a local folder show the pencil icon and the local-folder copy
  from §2 (`Your local folder … (only you)` or `Team local folder …`) in every
  list and the inspector.
- **Watching (P0).** While a local folder is in use, the app watches every
  `SKILL.md` in it (D17). Edits to a skill's files reach the agent immediately
  through the link; the app refreshes description, startup cost, and format
  problems within 1 s of a save.
- **Name changed in a local folder.** If `name` in a used `SKILL.md` changes,
  the row shows *Waiting for sync* with `Name changed to "{new}"` and the app
  re-syncs automatically so the link is renamed. If the new name is invalid,
  the row shows *Couldn't be placed* with the format problem.
- `Stop Using Local Folder…` confirmation:
  - Title `Stop using {folder} for {source}?`, body `Your files in {folder}
    are not changed. Choose which version to use instead:`
  - Radio `Go back to {pinned version}` (default) and, when the source has a
    newer version, `Switch to {newest version}` — choosing it expands the
    Change version review (§8.3) inline.
  - If a used skill exists only in the local folder (not in the chosen
    version), block with `"{name}" isn't in {version}. Pick a version that
    contains it, or remove "{name}" first.`
  - Primary button: `Go Back to {version}` / `Switch to {version}`.

### 8.6 Manage with Skillmod (adopt)

Opened from a *Found in folders* entry, from a predicted unmanaged collision in
§8.1 (`Manage It Instead…`), or from a *Couldn't be placed* card.

```text
┌ Manage "review" with Skillmod ──────────────────────────────────────────────┐
│ Found in .claude/skills/review — Skillmod doesn't manage it yet.            │
│ To manage it, tell Skillmod which Git repository it comes from so it can   │
│ pin a version.                                                              │
│                                                                             │
│ Source   [ github.com/acme/tools                               ▾ ]          │
│          Saved as github.com/acme/tools from https://github.com/acme/…  [Edit]│
│ Version  [ v1.2.0                                              ▾ ]          │
│                                                                             │
│ ✓ Found "review" at skills/review. It matches your copy exactly.            │
│   — or —                                                                    │
│ ⚠ Found "review" at skills/review, but it differs from your copy            │
│   (2 files). [Show Differences]                                             │
│                                                                             │
│ ⚠ This folder is committed to product. Moving it shows up in Git as a      │
│   deletion. Commit skill.mod, skill.sum, and the removal together so        │
│   teammates switch over in one step.                                        │
│                                                                             │
│ YOUR EXISTING FOLDER                                                        │
│ Skillmod needs to put its link where your folder is now, so it will move    │
│ your folder out of your agents' reach, to:                                  │
│ ~/Library/Application Support/skillmod/backups/product/2026-12-09-1412/review│
│ Nothing is deleted.                                                         │
│                                                                             │
│ FILES                                                                       │
│ skill.mod               + repo github.com/acme/tools v1.2.0 from git "…"   │
│                         + map github.com/acme/tools "skills/review"         │
│ skill.sum               + 1 checksum                                        │
│ .claude/skills/review   → moved to backups (committed: shows as deleted)    │
├─────────────────────────────────────────────────────────────────────────────┤
│ WHO SHOULD GET IT?  ( Only me here | Team | Me everywhere )                 │
│                                   [Cancel]   [Manage for Team]              │
└─────────────────────────────────────────────────────────────────────────────┘
```

- **Backup location.** Skillmod never deletes the existing folder. It moves it
  to a backups folder under Skillmod's state directory, outside every folder
  any agent in the agent table reads (enabled or not). Core owns and returns
  the exact path (D13) and confirms no agent reads it; the sheet shows that
  exact path, and so do the toast and the Activity entry (`Reveal` available).
  The backup is **never** placed next to the original or anywhere inside a
  skills folder.
- **What happens to the existing folder** depends on where it is (D13 tells
  the app whether the folder sits where Skillmod will put a link for the
  chosen scope):
  - **In a folder Skillmod places links in** (e.g. `.claude/skills` with Claude
    Code enabled): moving is required. No "Leave it" option is offered; the
    sheet shows the sentence in the wireframe. Leaving it would make every sync
    fail, because Skillmod won't place a link where an unmanaged folder is.
  - **In another folder** (e.g. `.cursor/skills` when Skillmod places links in
    `.claude/skills` and `.agents/skills`): two radio options —
    `● Move it to Skillmod's backups (recommended)` with the path, and
    `○ Leave it — {agents that read {dir}} will see two skills named
    "{name}" until you remove it.`
- **Committed folder.** If Git tracks the folder (D13), show the warning in the
  wireframe, default *Who should get it?* to *Team*, and list the move in
  *Files* with `(committed: shows as deleted)`.
- **Primary button names the scope**: `Manage for Team`, `Manage Only for Me
  Here`, `Manage for Me Everywhere`.
- `Show Differences` expands, inside the sheet, a file list and diff (your
  copy against the chosen version) with the §8.3 layout and review divider.
- If the found skill isn't in the chosen version: `"review" isn't in
  {source} {version}. Try another version or source.` (blocks).
- If the existing folder is outside the repository (user folder), the *Who*
  default is *Me everywhere*.
- If the user is authoring the skill and it has no Git source, show the hint:
  `Writing this skill yourself? Put it in a Git repository, add that
  repository here, and use a local folder while you work on it (see "Write a
  new skill" in Help).` (Q5, F19).
- Toast: `"review" is now managed by Skillmod. Your copy was moved to
  {backup path}.` `[Reveal]` `[Undo]`. For Team, append ` Commit skill.mod,
  skill.sum, and the folder removal to share it.`
- **Undo** restores the manifests, removes the link Skillmod placed, and moves
  the folder back from backups. If something now occupies the original path,
  Undo stops before moving and says: `Your original copy is still at {backup
  path}; {original path} is in use.` `[Reveal]` (Q6).

### 8.7 File changed outside Skillmod

Triggered when a write is refused because the file changed since the app read
it (contract: the app never overwrites an external edit).

```text
┌ skill.mod changed outside Skillmod ─────────────────────────────────────────┐
│ Someone or something edited skill.mod after Skillmod read it — maybe a      │
│ git pull, a branch switch, or your editor. Nothing was saved.               │
│                                                                             │
│ ▸ Show what changed                                                         │
│                                                                             │
│                            [Cancel]   [Reload and Try Again]                │
└─────────────────────────────────────────────────────────────────────────────┘
```

- `Reload and Try Again` reloads the files, recomputes the view, and re-applies
  the same user intent (e.g. "turn off review") against the new content. If the
  intent no longer applies (the skill is gone), show `"review" isn't in
  skill.mod anymore. Nothing to do.` and close.
- `Show what changed` shows a line diff between the version the app had and
  the current file.

### 8.8 Change Git URL

Use it when a source moved to a new address, or to switch to a fork while
keeping the same name in the manifest. The name (identity) never changes here;
to list a fork under its own name, add it as a separate source (§8.1).

**Entry points:** a source card's `⋯` → `Change Git URL…` (Sources tab); the
`Change…` link beside the Git URL in the inspector's *Comes from*; the
blocking "already in skill.mod from a different URL" message in §8.1; the
*repository not found* next step (§9.6) on a source; the *source binding
conflict* sync failure (F14); command palette `Change Git URL…` (acts on the
selected skill's source; with no selection, a source picker listing this
workspace's declarations).

```text
┌ Change Git URL of acme/tools ───────────────────────────────────────────────┐
│ Currently  https://github.com/acme/tools.git                                │
│            v1.2.0 · Team (skill.mod) · used by review, lint                 │
│                                                                             │
│ New URL    [ https://github.com/me/tools.git            ] [Find Versions]   │
│            ✓ Found 12 versions at me/tools.                                 │
│ Version    [ v1.2.1                                          ▾ ]            │
│ Apply to   ● Team (after you commit)   ○ Only me here                       │
│ The name in skill.mod stays github.com/acme/tools. ⓘ                        │
│                                                                             │
│ WHAT CHANGES                         acme/tools v1.2.0 → me/tools v1.2.1    │
│  review        Changed · 1 file (+3 −1)                          [Show ▾]   │
│  lint          No changes                                                   │
│                                                                             │
│ FILES                                                                       │
│ skill.mod   − repo github.com/acme/tools v1.2.0 from git "https://github…"  │
│             + repo github.com/acme/tools v1.2.1 from git "https://github…"  │
│ skill.sum   − github.com/acme/tools v1.2.0 h1:…                             │
│             + github.com/acme/tools v1.2.1 h1:…                             │
│                                                                             │
│                           [Cancel]   [Switch Team to me/tools v1.2.1]       │
└─────────────────────────────────────────────────────────────────────────────┘
```

Sheet width 720 (like Change version). Sections, top to bottom:

1. **Currently**: the URL in full (monospace, wraps at `/`), then `{version}
   · {group} ({file}) · used by {names}` (`not used by any skill` when
   unused).
2. **New URL**: empty on open (prefilled when opened from §8.1 or from an
   error that names a URL). Placeholder `github.com/owner/repo or a Git URL`.
   Accepts the same inputs as §8.1; a host path shows `Saved as
   https://{host path}.git` under the field. Field checks as you type:
   - Same as the current URL after core's normalization (D22): `That's the
     current URL.` (`Find Versions` disabled).
   - `That isn't a Git URL or host path.`
   - `file://` or a filesystem path with *Team*: the §8.1 local-only warning
     and checkbox, with the same rule for the primary button.
   - The new URL is already declared in this view under another name: info
     `{url} is already in {file} as {other identity}. Using it here as well
     gives the same repository two names.` (allows).
   `Find Versions` (or `Enter`) looks up versions at the new URL: `Looking up
   versions at {host}…` with `Cancel`. Result line: `✓ Found {n} versions at
   {short}.` or `✓ Found {short}. It has no tags yet; you can pin a commit.`
   Failures use the §9.6 inline form and next steps; `Edit URL` puts focus
   back in the field with its text selected.
3. **Version**: the version picker (§8.2) listing versions **from the new
   URL**, unlocked after the lookup. Default: `Latest`. If the current
   version (same tag, or same commit for a commit pin) exists at the new URL,
   its row carries `current`.
4. **Apply to**: only inside a repository, and only when the source is a *Team*
   declaration. *Team* edits the `repo` line in `skill.mod` (secondary line
   `Teammates switch after you commit skill.mod and skill.sum.`). *Only me
   here* adds your own declaration of this source in `skill.local.mod` with
   the new URL and version, overriding the team's for you only (secondary line
   `Only you, in this repository. The team keeps {current url}.`). Opened from
   an *Only me here* card it edits `skill.local.mod` and the control is hidden;
   in *Me everywhere* it edits your `skill.mod` and the control is hidden.
5. **Name line**: `The name in skill.mod stays {identity}.` (`skill.local.mod`
   / `your skills` per file). `ⓘ` tooltip: `Teammates, the CLI, and every skill
   from this source keep using this name. Only where Skillmod downloads it
   from changes.` When the new URL's own derived name differs (a fork), add
   `To list it under its own name instead, add it as a separate source.`
   `[Add as Separate Source…]` (closes this sheet and opens §8.1 with the URL
   prefilled and `Name in skill.mod` open).
6. **What changes**: the §8.3 review component (decision 20), comparing the
   current snapshot (current URL and version) with the chosen one (new URL and
   version). Header: `{current short} {current version} → {new short} {new
   version}`. Same per-skill states, file list, diff pane, review divider,
   blocking problems, and warnings as §8.3. When no file differs: `Same files
   as now. Only where Skillmod downloads it from changes.`
7. **Files**: the file summary (§8.4) with the removed and added `repo` and
   checksum lines.

**Blocking problems** (primary button disabled):

- **Already downloaded from elsewhere.** If `{identity} {version}` is already
  in the download cache from a different URL (D22): `{source} {version} was
  already downloaded from {other url}. Skillmod won't mix two sources under one
  name and version. Pick another version, or add the fork as its own source
  with its own name.` `[Add as Separate Source…]`. When the chosen version is
  the current one (a repository that simply moved), add: `If the repository
  only moved, switch when the next version is tagged at the new address.`
  (§15 Q19).
- The §8.3 blocking problems.
- `skill.mod` can't be read (F18).

**Other notes in the sheet**

- Local folder in use for this source: `ⓘ You use a local folder for
  acme/tools ({path}). It stays in use; the new URL applies when you stop
  using the folder.`
- Team declaration with your own *Only me here* override of the same source:
  `ⓘ You also have your own version of acme/tools in skill.local.mod, which
  still comes from {its url}. Change it from its own card.`

**Primary button** names the scope, the new source's short name (last two path
segments of the new URL, e.g. `me/tools`), and the version: `Switch Team to
{new short} {version}`, `Use {new short} {version} Only for Me Here`, or (Me
everywhere, or an *Only me here* card) `Switch to {new short} {version}`.
Disabled until a version is chosen and the review has loaded with nothing
blocking.

**Applying** downloads the chosen snapshot (already done for the review),
writes the `repo` line and replaces the old checksum line with the new one in
the owning layer's sum file (a user edit, so writing `skill.sum` is allowed,
§9.5), then syncs. Toasts:

- Team: `acme/tools now comes from {url} in skill.mod. Teammates switch after
  you commit skill.mod and skill.sum.` `[Show Changes]` `[Undo]`; the
  not-committed indicator (§4.5) appears.
- Only me here: `You now get acme/tools from {url} in this repository. The team
  still uses {current url}.` `[Undo]`
- Me everywhere: `acme/tools now comes from {url} in every repository.`
  `[Undo]`

**Undo** (`⌘Z` or the toast) restores the previous `repo` line and checksum
lines byte for byte, then syncs. Undo label: `Change Git URL of acme/tools`.
For `skill.local.mod` and your own files, Undo lasts until you quit (§8.4).

**States**

| State | What shows |
|---|---|
| Opened | Focus in `New URL`; version, apply-to, review, and files are dimmed with `Find versions at the new URL first.` |
| Looking up | `Looking up versions at {host}…` `[Cancel]` under the field. |
| Comparing | §8.3 *Comparing* state, naming both URLs: `Comparing acme/tools v1.2.0 and me/tools v1.2.1…` |
| Offline | Banner inside the sheet: `You're offline. Changing the Git URL needs a connection to check the new URL.` `Find Versions` disabled. |
| Git access error | §9.6 inline form under `New URL`, with its next steps. |
| File changed outside Skillmod | Reload strip (F18); selections are kept. |

**Keyboard.** `Tab` order: New URL → `Find Versions` → Version → Apply to →
`Add as Separate Source…` (when shown) → review list → review divider → diff
pane → `Cancel` → primary. `Enter` in the URL field runs `Find Versions`;
`⌘Enter` applies when the primary button is enabled; `Esc` closes the sheet
and cancels any lookup (nothing is written).

### 8.9 Verify skills

Read-only check, matching `skillmod verify`. Entry points: Repository menu →
`Verify Skills`, command palette `Verify Skills`, the Sources tab `Verify…`
button, the Activity popover (`Verify` on any workspace), and the
checksum-mismatch and moved-tag errors (F14).

- Runs in the background for the current workspace and the enabled agents;
  cancellable; changes nothing. Progress in the header: `Verifying…`.
- Results sheet:

  ```text
  ┌ Verify product ──────────────────────────────────────────────────────────┐
  │ Checked just now. Nothing was changed.                                   │
  │                                                                          │
  │ ✓ Checksums              7 of 7 downloads match skill.sum and           │
  │                          skill.local.sum                                 │
  │ ✓ Downloaded copies      7 copies unchanged since download               │
  │ ✕ Skill format           1 problem                              [Show ▾] │
  │     helper — The description is missing.                                 │
  │ ✓ Skillmod's links       9 recorded, 9 present                           │
  │ ⚠ Link targets           1 link points somewhere unexpected     [Show ▾] │
  │     .claude/skills/lint → /tmp/lint (expected the v1.2.0 download)       │
  │                                                                          │
  │                         [Copy Details]   [Sync to Repair]   [Done]       │
  └──────────────────────────────────────────────────────────────────────────┘
  ```

- One line per check, in this order: Checksums, Downloaded copies, Skill
  format, Skillmod's links, Link targets. Each is `✓`, `⚠`, or `✕` with a
  count; failures expand to the affected items.
- `Sync to Repair` appears only when every failure is one a sync can fix
  (missing or wrong links). It never appears for checksum or downloaded-copy
  failures: those show `Ask whoever maintains {source}. You can pick another
  version.` with `Change Version…` per source, and no override.
- The latest result is kept in the Activity popover.

---

## 9. Feedback surfaces

### 9.1 Banners (in-view, persistent while the condition holds)

A banner is a full-width strip with radius 8, the status background (§12.4),
a 16 px status icon, text (at most 3 lines; longer text ends with `Details…`),
and its buttons right-aligned on the last line. Banners can't be dismissed
unless the table says so; each one disappears by itself as soon as its
condition ends. They live in two slots:

- **Workspace slot**: directly below the repository header, above the
  Skills/Sources tabs, so it shows on both tabs and in *Me everywhere*. Order:
  *Sync failed*, *Sync partly failed*, *Offline*.
- **Skills slot**: below the summary line (§3 order). Order: *Teammate
  preview* (§5.4.1), *Manifest can't be read*, *Team checksums missing*,
  *Agent facts unverified*. (The *not set up* banner, §5.6, stays above the
  summary line.)

| Condition | Slot, color | Copy | Actions |
|---|---|---|---|
| Sync failed (whole sync) | workspace, danger | `Couldn't sync {repo}. {short reason} Your changes are saved in {file}; your agents may still see the old skills.` (*Me everywhere*: `Couldn't sync your Me everywhere skills. …`) | the reason's next step from §9.6 or F14 (one button), `Details…`, `Retry` |
| Sync partly failed | workspace, danger | see *Sync partly failed* below | `Show Affected Skills`, `Details…`, `Retry` |
| Offline | workspace, info (`wifi-off`), one line | see *Offline* below | — |
| Manifest can't be read | Skills, danger | `skill.mod has a problem on line {n}: {message}. Skillmod shows what it can and won't change this file until it's fixed.` | `Open skill.mod`, `Reload` |
| Repository folder missing | replaces workspace | Title `Can't find {repo}`, body `{path} was moved or deleted.` | `Locate…`, `Stop Watching` |
| Team checksums missing | Skills, warn | see §9.5 (one line per source) | per source `Trust…`; `Ask a Teammate (Copy Message)` |
| Agent facts unverified | Skills, info, dismissible per agent | `Skillmod hasn't checked these facts about {Agent} against its documentation: {fact list, e.g. "whether it follows links, how it picks between same-name skills"}. They may differ in practice.` | `Details` (Settings window → Agents, that agent's facts open) |
| Team changes not committed | Team group header and Sources tab (not a banner; §4.5) | | |
| Files changed outside Skillmod (on watch) | none — see 9.3 toast | | |

**Offline** (data: D19, D28). The app is offline when core reports no network
connection, not when one host fails: a single unreachable host while others
answer is *can't reach host* (§9.6), shown on that source only.

- Copy, one line: `You're offline. Skills already downloaded still work.
  Adding skills, checking for updates, and new versions need a connection.`
- While offline, the app's own syncs run in offline mode (downloads and Git
  caches only). A skill whose version isn't downloaded yet is not a failure:
  it shows *Waiting for sync* with the right column `Waiting for sync · needs a
  connection to download` (muted, not attention), and the banner adds a second
  line: `{k} skills here aren't in place yet because they haven't been
  downloaded. Skillmod places them when you're back online.` `[Show Them]`.
  The header reads `Offline — {k} skills wait for a connection` (§4.3) and the
  sidebar shows `◌` with the tooltip `{k} skills wait for a connection`. The
  *Sync partly failed* banner isn't shown for these.
- Disabled while offline, each with the tooltip `You're offline.`: `Check for
  Updates`, `Find Versions` (§8.8), version lookups (only downloaded versions
  are offered, §8.2), and `Trust…` for a version that isn't downloaded
  (§9.5).
- **Back online**: the banner disappears; every workspace that has skills
  waiting for a connection syncs again automatically (frozen for `skill.sum`,
  §9.5); if at least one does, toast `You're back online. Syncing {n}
  repositories that were waiting.` (no actions).

**Sync partly failed** (per-source placement, F14; data: D15):

```text
┌─────────────────────────────────────────────────────────────────────────────┐
│ ✕ 3 skills couldn't be put in place. Everything else is in place.           │
│   acme/tools v1.3.0 — Your SSH key isn't loaded.  review, lint [Copy Command]│
│   platform/skills v0.4.1 — No repository at https://github.com/plat/sk….    │
│                                                 oncall  [Change Git URL…]   │
│                           [Show Affected Skills]  [Details…]  [Retry]       │
└─────────────────────────────────────────────────────────────────────────────┘
```

- Title: `{k} skills couldn't be put in place. Everything else is in place.`
  (`1 skill couldn't…`; *Me everywhere*: `{k} of your skills couldn't…`).
- One line per failing source, at most 3: `{source} {version} — {short
  reason}`, the affected skill names in secondary text, and that reason's first
  next-step button from §9.6 or F14. More than 3: `and {n} more sources ·
  Details…`.
- Failures that aren't about a source (unmanaged folder in the way, symlinked
  parent, name clash in a group, format problem) get one line per skill:
  `{name} — {short reason}` with its fix button from F14.
- `Show Affected Skills` filters the list to those rows and then reads `Show
  All`. `Retry` re-runs the sync; while it runs the button reads `Retrying…`
  (disabled) and the banner stays. `Details…` opens the Activity entry.
- *Waiting for your OK* skills are never part of this banner (they have their
  own, §9.5), and neither are skills waiting for a connection while offline.
- The attention banner (§5.3) still counts *Couldn't be placed* for the
  selected agent; its `Show only these` and this banner's `Show Affected
  Skills` both lead to the same rows.

### 9.2 Inline errors

Field-level errors appear under the field in danger color, with an icon, and
are announced to assistive tech when supported. Operation errors inside sheets
appear above the buttons.

### 9.3 Toasts

Bottom-center of the main pane, max 2 stacked, 6 s (paused on hover/focus;
toasts with `Undo` last 10 s). Never used for errors that need action.

| Event | Copy |
|---|---|
| Edit applied | see each flow; always with `[Undo]` |
| Undo | `Undid: {edit label}.` `[Redo]` |
| External change detected and view refreshed | `skill.mod changed outside Skillmod. View updated.` (or the file name that changed) |
| Synced after external change | `Synced after skill.mod changed.` |
| Update check | `{n} updates available` `[Show]` / `Everything is up to date.` |

Every toast for an edit to a team file names the commit step (`Teammates get it
after you commit skill.mod and skill.sum.`) and offers `[Show Changes]`. The
toast is a reminder only; the persistent indicator is §4.5.

### 9.4 Activity popover

Opened from the toolbar `Activity` button or the sync line. Shows running
operations with progress and `Cancel`, then the last 20 finished operations
with time, result, and `Retry` for failures. Error rows expand to show the
full error report with `Copy Details`. Each workspace row has a `Verify` item
in its context menu (§8.9); the latest Verify result is listed like any other
operation.

```text
RUNNING
 ⟳ Syncing product — downloading acme/tools v1.3.0 (2 of 3)      [Cancel]
RECENT
 ✓ Synced infra                                          2 min ago
 ✕ Couldn't sync api-server — can't reach github.com      5 min ago [Retry]
 ✓ Added review to Team (product)                         9 min ago
```

The toolbar button shows a spinner while anything runs and a danger dot if the
most recent result for any repository failed.

### 9.5 Checksums and automatic sync

**Rule: automatic sync never writes the committed `skill.sum`.** Syncs the app
starts on its own (launch, adding a repository, a watched file changing after
`git pull` or a branch switch, a fresh clone) run *frozen for the repository
layer* (D23): a team declaration whose checksum is missing from `skill.sum` is
not downloaded-and-trusted. Its skills show *Waiting for your OK* (§5.8.1);
every other skill is placed normally (per-source placement, F14).

Only these user actions write `skill.sum`, and each names the file before it
happens:

- an edit the user makes in the app that changes a team declaration (Add to
  Team, Change Version for Team, Share with Team, Manage for Team, Change Git
  URL) — the new checksum appears in the file summary or the toast;
- `Trust and Record Checksum…` below.

Automatic sync may still record checksums in `skill.local.sum` and the user
`skill.sum`, because those declarations belong to this user alone and are
never committed.

**Trust is per source, never all at once.** Each missing checksum is approved
on its own, after the user has seen that source's URL, version, commit, and
skills. There is no `Trust All` button, menu item, or palette action, and
trusting one source never records another's checksum (decision 26).

**Banner** (warn, Skills slot §9.1, persistent while any skill waits):

```text
┌─────────────────────────────────────────────────────────────────────────────┐
│ ⚠ 3 team skills aren't in place: skill.sum has no checksum for 2 sources.   │
│   Usually someone forgot to commit skill.sum.                               │
│   acme/tools v1.3.0          review, lint                        [Trust…]   │
│   platform/skills v0.4.1     oncall                              [Trust…]   │
│                                            [Ask a Teammate (Copy Message)]  │
└─────────────────────────────────────────────────────────────────────────────┘
```

- Title: `{n} team skills aren't in place: skill.sum has no checksum for {k}
  sources.` (`… for {source} {version}.` when k = 1), then `Usually someone
  forgot to commit skill.sum.`
- One line per source: `{source} {version}`, the skills waiting on it
  (secondary), and `Trust…`, which opens the sheet for **that source only**.
  At most 4 lines; then `Show {m} more` expands the list in place.
- After a source is trusted, its line disappears and focus moves to the next
  line's `Trust…` (or, if none is left, the banner disappears and focus goes to
  the skill list).
- `Ask a Teammate (Copy Message)` copies: `skill.sum in {repo} is missing
  checksums for {source} {version}{, …}. Could you run skillmod sync and commit
  skill.sum?` The button reads `Copied` for 2 s.

Other entry points, all for one source: the *Waiting for your OK* status card's
`Trust and Record Checksum…` (§5.8.1) and the row's `⋯`; the command palette,
which lists one action per waiting source, `Trust {source} {version}…`.

**Trust and Record Checksum sheet** (640 wide; one source)

```text
┌ Trust acme/tools v1.3.0? ───────────────────────────────────────────────────┐
│ Your team's skill.mod uses acme/tools v1.3.0, but skill.sum has no checksum │
│ for it.                                                                     │
│                                                                             │
│ From      https://github.com/acme/tools.git                                 │
│ Version   v1.3.0 · commit 3f2a1c9e0b7d… · tagged Nov 28, 2026               │
│ Skills    review, lint (used here)                                          │
│ Compared  with v1.2.0, the version in the last commit's skill.sum           │
│                                                                             │
│ WHAT CHANGES                                   v1.2.0 → v1.3.0              │
│  review        Changed · 3 files  (+24 −6)                       [Show ▾]   │
│  lint          No changes                                                   │
│                                                                             │
│ If you trust it, Skillmod records its checksum in skill.sum and puts its    │
│ skills in place. Committing skill.sum tells teammates this exact content is │
│ the one to use.                                                             │
│                                                                             │
│ skill.sum   + github.com/acme/tools v1.3.0 h1:…                             │
│                                                                             │
│ 1 more source is waiting: platform/skills v0.4.1. You'll trust it on its    │
│ own.                                                                        │
│                                                                             │
│                      [Cancel]   [Trust and Record in skill.sum]             │
└─────────────────────────────────────────────────────────────────────────────┘
```

- **Opening the sheet downloads the version** into the download cache (never
  into the repository) so the user can check it: `Downloading acme/tools
  v1.3.0 to check it…` with `Cancel`. Nothing is placed and nothing is written
  until the primary button. Once downloaded, the sheet shows the commit, the
  tag date, the skills, and the exact `skill.sum` line with the real hash.
- **What changes** is the §8.3 review component (decision 20), shown inline:
  - When the last commit's `skill.sum` (at `HEAD`) has a checksum for an
    earlier version of this source, it compares that version with this one
    (`Compared  with v1.2.0, the version in the last commit's skill.sum`).
  - When it doesn't (a source new to the team), it lists the new version's
    skills and files as `New` (each file openable in the diff pane as all
    added lines), with `Compared  nothing: this source is new to skill.mod.
    Look through its files before you trust it.`
- `1 more source is waiting: …` appears when others wait; it is a reminder,
  not a button.
- **Primary** `Trust and Record in skill.sum` is disabled while downloading
  or comparing, and on any blocking problem. Initial focus is `Cancel` while
  the download runs, then stays on the review list; the primary button never
  takes focus by itself, so the user can't confirm by pressing `Enter` without
  moving to it (`⌘Enter` is not offered in this sheet).
- **Blocking problems**: the source-binding conflict (`{source} {version} was
  already downloaded from a different URL ({url}).` with `[Change Git URL…]`),
  a format problem in a used skill, and the §9.6 Git access errors (each with
  its next step and `[Try Again]`).
- **Offline**: if the version is already downloaded, the sheet works offline;
  otherwise `You're offline. Skillmod needs to download acme/tools v1.3.0 to
  check it.` and the primary button stays disabled.
- **External change**: if `skill.sum` gains the checksum while the sheet is
  open (a `git pull`), the sheet shows `skill.sum now has this checksum —
  probably from a teammate's commit. Nothing to do.` and closes on `OK`.
- After trusting: the line is written to `skill.sum`, then a sync places the
  source's skills. Toast `Recorded the checksum for acme/tools v1.3.0 in
  skill.sum. Commit it so teammates get the same verified content.` `[Show
  Changes]` `[Undo]`; the not-committed indicator (§4.5) appears. Undo label:
  `Trust acme/tools v1.3.0`; Undo removes exactly that line and the skills go
  back to *Waiting for your OK*.
- **Keyboard**: `Tab` order: review list → review divider → diff pane →
  `Cancel` → primary. `Esc` closes and cancels the download.

### 9.6 Git access errors

Every Git operation (finding versions, downloading, comparing, syncing,
checking for updates, trusting) reports failures with the same kinds, copy,
and next steps (data: D24). Skillmod runs Git without prompts: it never asks
for a password, a passphrase, or to trust a new SSH host, because a background
app can't show Git's terminal prompts. Those cases fail with a clear next step
instead.

`{host}` is the URL's host (`github.com`), `{url}` the full URL, `{source}` the
short name. *Short* is used in rows, the header, banners, and the Activity
list; *inline* under a sheet field and in status cards and Details.

| Kind | Short | Inline (long form) | Next steps |
|---|---|---|---|
| Can't reach host | `Can't reach {host}.` | `Skillmod couldn't connect to {host}. Check your internet connection or VPN, then try again.` | `[Try Again]` |
| Repository not found | `No repository at {url}.` | `{host} says there's no repository at {url}. Check the address for typos. If the repository is private, {host} may say this when your account can't see it: check that Git is signed in to an account that has access.` | sheets: `[Edit URL]`; sources and sync: `[Change Git URL…]`; `[Copy Details]` |
| Sign-in needed (HTTPS) | `{host} needs you to sign in.` | `Git has no saved sign-in for {host}, and Skillmod doesn't ask for passwords. Sign in once in a terminal — run the copied command and follow Git's prompts, or use your host's command-line tool — then try again.` | `[Copy Command]` (`git ls-remote {url}`), `[Try Again]` |
| Sign-in refused (HTTPS) | `{host} didn't accept your sign-in.` | `Git's saved sign-in for {host} was refused. It may have expired, or this account may not have access to {source}. Sign in again in a terminal, then try again.` | `[Copy Command]` (`git ls-remote {url}`), `[Try Again]` |
| SSH key not loaded | `Your SSH key isn't loaded.` | `Git needs your SSH key to reach {host}, but the key isn't loaded in ssh-agent, and Skillmod can't ask for its passphrase. Load it in a terminal with the copied command, then try again.` | `[Copy Command]` (`ssh-add`), `[Try Again]` |
| SSH key refused | `{host} refused your SSH key.` | `{host} didn't accept the SSH keys on this computer. Check that your key is added to your {host} account, and that the account can access {source}.` | `[Try Again]`, `[Copy Details]` |
| Unknown SSH host | `{host} isn't a known SSH host yet.` | `This computer hasn't connected to {host} over SSH before, and Skillmod won't trust a new host on its own. Connect once in a terminal with the copied command and check the fingerprint it shows against {host}'s published one, then try again.` | `[Copy Command]` (`ssh -T {ssh user}@{host}`, the user from the URL, usually `git`), `[Try Again]` |
| SSH host key changed | `{host}'s SSH identity changed.` | `The key {host} presented doesn't match the one this computer saved. The host may have changed its key, or someone may be intercepting the connection. Skillmod won't connect. Check with whoever runs {host} before you change anything.` | `[Copy Details]` only; danger styling; no override |
| Offline | `You're offline.` | `{What the user tried} needs a connection.` | none; §9.1 *Offline* |
| Other Git failure | `Git couldn't reach {source}.` | `{Git's own message, first 3 lines}` | `[Copy Details]`, `[Try Again]` |

- **In sync failures for a team source**, the long forms of *repository not
  found*, *sign-in refused*, and *SSH key refused* end with: `If you think you
  should have access, ask whoever added it to skill.mod. Affected skills:
  {names}.`
- **Local paths and `file://` URLs**: *repository not found* reads `There's
  no Git repository at {path}.` with `[Edit URL]` / `[Change Git URL…]`; the
  sign-in kinds don't apply.
- **Copy Command** copies exactly the command shown in the table; the button
  then reads `Copied` for 2 s. The commands are shown in the inline text too,
  in monospace, so the user can read them before copying.
- `Try Again` repeats only the failed operation (one source's lookup or
  download), not the whole sheet. In sync failures, `Retry` re-runs the sync.
- If core can't tell two kinds apart, it reports the more general one (*sign-in
  refused* covers *SSH key refused*; *other* covers the rest). The app never
  guesses a kind from Git's text itself (D24).

---

## 10. Core flows

Each flow lists steps, what the user sees, and outcomes. "Toast" refers to
§9.3.

### F1. First launch — choose agents

1. Window opens to a welcome sheet (no sidebar content behind it).

   ```text
   Welcome to Skillmod
   Skillmod puts the right skills in front of your coding agents —
   shared with your team, or only for you.

   Which agents do you use?
   ☑ Claude Code       Found ~/.claude
   ☑ Codex             Found ~/.codex
   ☐ Gemini CLI        Not found on this computer
   ☐ GitHub Copilot    Not found on this computer
   ☐ Cursor            Not found on this computer

   Skillmod places skills in the folders these agents read.
   You can change this any time in Settings.
                                                     [Continue]
   ```

   - Pre-checked = agents whose user configuration folder exists (contract
     default). If none exist: copy above the list becomes `Skillmod didn't find
     any agents on this computer. Choose the ones you use.` and nothing is
     pre-checked. `Continue` is enabled even with none checked (the setting is
     saved empty; the empty state in §5.7 follows).
   - If agent settings already exist (e.g. the CLI ran first), skip this step.
2. `Continue` saves the setting and shows step 2 in the same sheet:

   ```text
   Add a project
   Choose a project you work in (a Git repository) to see which skills your
   agents load there.

   Skillmod will put links to this project's team skills in .claude/skills
   and .agents/skills, and keep those links out of Git. Nothing is committed.
   This is called syncing: it only changes this computer. It doesn't commit,
   push, or pull.

   [Choose Folder…]     or drop a folder here

   [Skip for Now]
   ```

   The folder list in the second paragraph is computed from the agents just
   chosen (the folders Skillmod will write for the project scope).
3. After choosing a folder → Flow F2. `Skip for Now` opens *Me everywhere*.
4. **Launched with a path** (`skillmod app <path>`): after step 1, the given
   path is added through F2 directly and step 2 is skipped. The step-2
   explanation is shown instead as the first-add note (F2 step 7).

### F2. Add a repository

1. Entry points: sidebar `+`, `⌘O`, File → `Add Repository…`, dropping a
   folder onto the window, `skillmod app <path>`.
2. Native folder picker, title `Choose a project (Git repository)`, button
   `Add`.
3. Validation:
   - Inside a Git work tree but not its root: use the root silently and show it
     in the toast: `Added product (~/code/product).`
   - Not a Git repository: alert `That folder isn't a Git repository.` body
     `Skillmod works with Git repositories so it can keep your own files out of
     commits. Choose another folder.` `[Choose Another…]` `[Cancel]`.
   - Already watched: select it in the sidebar; no error.
4. The repository appears in the sidebar, selected, Skills tab, first enabled
   agent. Loading state (§11) while reading.
5. If the manifests need it, a sync starts automatically (fresh clone: header
   shows `Skills aren't in place yet on this computer` → `Syncing…`). This
   sync is frozen for the team's `skill.sum` (§9.5).
6. No `skill.mod` is created by adding a repository.
7. **First-add note.** The first time the user adds a repository (and whenever
   F1 step 2 was skipped), an info line appears under the header until
   dismissed: `Skillmod puts links to skills in {dirs} and lists them in
   .git/info/exclude so they're never committed. Your team's .gitignore isn't
   changed.` `[Got It]`

### F3. Add skills from a Git repository by name

1. `+ Add Skills` (header), `⌘N`, or command palette.
2. Sheet §8.1. Enter source → check `Saved as {identity} from {url}` →
   `Find Skills` → versions load, `Latest` is pre-selected → skills load for
   that version (or from the local folder, if one is in use).
3. Check one or more skills by name; pick a folder for names found in several
   places; or `Add by Folder Path…` for a skill the scan didn't reach.
4. Choose who gets them in the footer; the primary button now names the scope.
   Read any predicted problems.
5. `Add {n} Skill(s) {scope}` → manifest (and checksum) written → sync runs →
   rows appear selected → toast with Undo. For Team, the not-committed
   indicator appears and stays until the user commits.
6. If the sync fails for this source, its skills appear as *Couldn't be
   placed* with the reason, and the sync failure banner appears (F14).

### F4. See what an agent sees

1. Select a repository (home = Skills tab).
2. Read the summary line: count and startup cost (and, if a sync is pending,
   how many changes are waiting).
3. Switch agents with the agent bar or `⌘1`…`⌘9`. The list, counts, banner,
   and inspector update in place; the selected skill stays selected if it
   exists for the new agent, otherwise selection clears with the inspector
   showing `"{name}" isn't something {Agent} would load here.`
4. Select any row for the inspector's explanation.
5. (P1) Scope menu → `Preview as a Teammate` to see what a fresh clone gets.

### F5. Share an Only-me-here skill with the team

1. Select an *Only me here* skill → `Share with Team…`.
2. Confirmation §8.4 with file summary. If the source is declared only in
   `skill.local.mod`, the summary includes moving its declaration and checksum
   too. If the team already uses this source at a different version, the sheet
   adds: `The team uses {source} {team version}; you use {your version}.
   Sharing uses the team's version.` with a radio to instead `Change the team
   to {your version}` (shows the Change version review inline). If the skill
   exists only in your local folder, sharing is blocked (§8.4).
3. Confirm → files written → sync → toast `Shared review with the team.
   Teammates get it after you commit skill.mod and skill.sum.` `[Show
   Changes]` `[Undo]`. Not-committed indicator appears.

### F6. Move a team skill to Only me here

1. Select a *Team* skill → `Move to Only Me Here…`.
2. Confirmation §8.4 (explicitly points to Turn Off for Me Here as the
   alternative).
3. Confirm → toast `Moved review to Only me here. Teammates lose it after you
   commit skill.mod.` `[Show Changes]` `[Undo]`.

### F7. Turn off a team skill only for me here

1. Select a *Team* skill → `Turn Off for Me Here` (no confirmation; it affects
   only the user and is undoable). Works from any agent tab; it applies to all
   of the user's agents in this repository.
2. Row dims, status `Turned off for you`; summary count drops on every agent
   tab that loaded it.
3. Toast `Turned off review for you in this repository (all your agents). Your
   team still has it.` `[Undo]`.
4. To reverse: `Turn Back On` on the same row, or in Sources → Turned off.

### F8. Change version and review before applying

1. From a skill → `Change Version…`, or Sources card → `Change Version…`, or
   an `↑ v1.3.0` update link.
2. Sheet §8.3: choose version (update link pre-selects it) → review loads →
   inspect per-skill and per-file changes.
3. Fix or acknowledge warnings; blocking problems disable the button.
4. `Switch {scope} to {version}` → write → sync → toast with Undo (Team toast
   names the commit step).

`Check for Updates` (Sources tab) followed by `Update All…` (P1) opens a
combined review: one collapsible section per source with an update within its
major version, and commit or non-version-tag pins that can move to their first
stable version. Major updates are never included in Update All; they need
individual review.

### F9. Adopt an unmanaged skill

1. Select a *Found in folders* row → `Manage with Skillmod…`.
2. Sheet §8.6: source → version → automatic match against the copy on disk →
   choose who gets it (defaults to Team if Git tracks the folder) → see where
   the existing folder will be moved and whether it's committed.
3. Confirm → manifest written, existing folder moved to Skillmod's backups
   (outside every agent folder), sync creates the link → row moves to its new
   group → toast with the backup path, `Reveal`, and Undo. If the folder was
   committed, the toast and not-committed indicator tell the user to commit
   `skill.mod`, `skill.sum`, and the removal together.

### F10. Resolve a name clash

A clash is two entries with the same name in different places one agent reads.
(An *Only me here* skill replacing a team skill of the same name is not a
clash; it's Skillmod's rule, shown as *Replaced for you*, and needs no fix.)

1. Banner `1 hidden` → `Show only these` → select the hidden row.
2. Inspector shows the status card and the comparison (§5.8.3).
3. Offered fixes depend on the pair:

   | Winner / loser | Offered fixes |
   |---|---|
   | Only me here replaces Team (same name) | Not a clash. Status *Replaced for you* on the team row. Only fix offered: `Remove Mine…` (to go back to the team's). |
   | Me everywhere vs Team | `Turn Off the Team One for Me Here` (in this repository), `Remove Mine from Every Repository…`. Note: `Repositories can't turn off your Me everywhere skills, because agents read your home folder directly.` |
   | Me everywhere vs Only me here | `Remove Mine…` (the Only me here one), `Remove Mine from Every Repository…` |
   | Skillmod skill vs Found in folder | `Manage with Skillmod…` (adopt; moves the copy to backups) or `Reveal in Finder` |
   | Two found-in-folder skills | `Reveal in Finder` for each; no edit |
   | Managed by your organization vs any other (Claude Code: the organization's wins) | No fix for the organization's skill: `Skillmod can't change skills your organization manages. Ask your administrator if you need yours instead.` For a hidden team skill, `Turn Off the Team One for Me Here` is offered, so it stops being listed as hidden for you. Not counted as attention (§5.3.3). |
   | Repository root vs a nested folder (Claude Code and Codex load both) | `Reveal in Finder` for each. If one is a Skillmod skill and the other is found in a folder: `Manage with Skillmod…` isn't offered for the nested copy, because Skillmod places links only at the repository root; the card says `Remove or rename one of them in its folder to stop {Agent} loading both.` |
   | Same name in one group (blocked at sync) | Error: `Two skills named "{name}" in {group}: {source A} and {source B}. Remove one.` Actions `Remove…` on each |

4. After a fix, the view recomputes; the toast includes Undo.

The app never picks a winner on the user's behalf and never renames a skill.

### F11. Resolve a skill loaded twice

Cause sentences and fixes:

| Cause | Sentence | Fix | Counts as attention? |
|---|---|---|---|
| Skillmod placed links in two folders this agent reads (because of the agent mix) | `Skillmod put it in both folders so that {other agents} can see it. {Agent} reads both.` + the rule outcome from §5.3.1 (uses one / shows both / unknown) | None needed. One info line for the whole list (§5.3.1) + `Agent Settings…` | No |
| A managed link and an unmanaged copy in different folders | `There's also an unmanaged copy in {dir}.` | `Manage with Skillmod…` (on the copy), `Reveal in Finder` | Yes |
| Parent-folder copy | `A parent folder also has "{name}".` | `Reveal in Finder` | Yes |
| Nested-folder copy (the agent loads both, e.g. Claude Code, Codex) | `{nested dir} also has "{name}". {Agent} loads both when it works in {folder}.` | `Reveal in Finder` | Yes |

### F12. Fix a broken link

- Managed link: `Sync to Repair` → sync. If sync can't repair it (e.g. local
  folder deleted), the error says `{folder} doesn't exist anymore.` with
  `Stop Using Local Folder…` or `Choose Folder…`.
- Unmanaged link: Skillmod doesn't touch it. `Reveal in Finder` and the copy
  `Skillmod didn't create this link, so it won't remove it.`

### F13. Fix a format problem

- Found in folder or local folder: `Open SKILL.md` → user edits → watcher
  refreshes the view within 1 s of saving (P0 for local folders and found
  folders; D17).
- From a downloaded version: `Change Version…` or `Remove…`. The app never edits
  downloaded files.

### F14. Sync status and retry

1. Any edit, external manifest change, or `Sync Now` (`⌘R`) queues a sync for
   that repository (latest wins). Syncs the app starts on its own follow §9.5.
2. Header and sidebar show `Syncing…`; the Activity popover shows steps.
3. On success: `✓ Synced just now`.
4. **Per-source placement.** A failure in one source (e.g. a private
   repository the user can't access) does not block other sources: their
   skills are placed, and the failing source's skills show *Couldn't be
   placed* with the reason (D15, Q17). The header shows `✕ Couldn't sync
   everything. {short reason}` and the *Sync partly failed* banner (§9.1)
   lists the affected skills. A failure that stops the whole sync (e.g. the
   manifest can't be read) shows *Sync failed*.
5. On any failure the edit stays saved; sidebar `✕`. `Retry` re-runs the
   sync. `Details…` opens the Activity entry with the full error and `Copy
   Details`.
6. `Cancel` during sync: `Sync cancelled. Some skills may not be in place.`;
   state becomes *Needs sync*; rows show what is actually on disk (§5.2).

Reason copy (short form for the header and the row; long form in details and
the status card), with next steps:

| Error kind | Short reason | Long form / actions |
|---|---|---|
| Git access (can't reach host, repository not found, sign-in needed or refused, SSH key not loaded or refused, unknown SSH host, SSH host key changed) | the §9.6 *short* form | the §9.6 *inline* form, ending for team sources with `If you think you should have access, ask whoever added it to skill.mod. Affected skills: {names}.`; the §9.6 next steps, then `[Retry]` `[Copy Details]` |
| offline, version not downloaded | `Needs a connection to download.` | not a failure: *Waiting for sync* while offline (§9.1) |
| missing checksum (team, automatic sync) | `Waiting for your OK: no checksum for {source} {version}.` | §9.5 `[Trust and Record Checksum…]` |
| checksum mismatch | `{source} {version} doesn't match its recorded checksum. It may have been changed.` | `Skillmod won't use it. Ask whoever maintains {source}. You can pick another version.` `[Change Version…]` `[Verify…]` `[Copy Details]` — no override |
| moved tag | `The tag {tag} now points to a different commit.` | `Skillmod stays on the commit it recorded. Ask whoever maintains {source} why the tag moved. You can pick another version.` `[Change Version…]` `[Verify…]` `[Copy Details]` — no override |
| source binding conflict | `{source} {version} was already downloaded from a different URL ({url}).` | `Skillmod won't mix two sources under one name and version. Use a different name for the fork, or pick another version.` `[Change Git URL…]` `[Copy Details]` |
| unmanaged collision | `{path} already exists and wasn't created by Skillmod.` | `Skillmod can't put "{name}" there while that folder exists.` `[Manage with Skillmod…]` `[Reveal in Finder]` |
| symlinked parent | `{dir} is a link; Skillmod won't place skills inside it.` | `[Reveal in Finder]` |
| name clash in a group | `Two skills named "{name}" in {group}.` | F10 last row |
| invalid mapped skill | `"{name}" has a format problem.` | §5.8.2 list; `[Change Version…]` or `[Open SKILL.md]` for local folders |
| local folder missing | `Local folder {path} doesn't exist.` | `[Stop Using Local Folder…]` `[Choose Folder…]` |
| cancelled | `Cancelled.` | — |
| other | `Something went wrong.` | full text; `[Copy Details]` |

Security-relevant failures (checksum mismatch, moved tag) use danger styling
and never offer a one-click override.

### F15. Change enabled agents

1. Settings window → Agents, or `Set up {Agent}` from §5.6.
2. Toggling an agent shows a confirmation (a sheet on the Settings window when
   toggled there; on the main window when started from §5.6): `Start placing skills for {Agent}?
   Skillmod will add links in {dirs} in {n} repositories and your home folder.`
   / `Stop placing skills for {Agent}? Skillmod removes the links it created
   in {dirs} that no other enabled agent needs.`
3. Confirm → saved → all watched repositories and the user scope resync.

### F16. Me everywhere skills

1. Sidebar → `Me everywhere`.
2. Same Skills/Sources tabs; `Add Skills` writes the user files.
3. Clashes with watched repositories are listed (§7).

### F17. Undo and redo

- Every edit made in the app pushes an entry labeled with plain words (`Add
  review to Team`, `Turn off review for you`, `Switch acme/tools to v1.3.0`).
- Stacks are per workspace (each repository and *Me everywhere*). `⌘Z` /
  `⇧⌘Z` act on the workspace currently shown; Edit menu items read `Undo
  {label}` / `Redo {label}`. Stacks last for the app session; confirmations
  that remove from untracked files say so (§8.4).
- Undo restores the exact previous file contents, then syncs. Undoing an
  adopt also moves the folder back (§8.6).
- If a file changed outside the app since the edit: alert `Can't undo
  "{label}"` body `skill.mod changed outside Skillmod after this edit. Undoing
  now would overwrite that change. Nothing was changed.` `[Show What
  Changed]` `[OK]`. The entry stays on the stack.
- Undo is not offered for: adding/removing repositories in the sidebar
  (reversible directly), agent settings, cleaning up downloads.

### F18. External file change

1. The watcher notices `skill.mod`, `skill.local.mod`, their sums, the user
   files, `SKILL.md` files in local and found folders, or Git `HEAD`/index
   changes (for §4.5).
2. The view reloads; toast `skill.mod changed outside Skillmod. View updated.`
3. If a sync is needed, it starts automatically (F14, frozen for the team's
   `skill.sum` per §9.5). Until it finishes, rows show what is on disk with
   `… after sync` notes (§5.2).
4. If a sheet is open on stale data, a strip appears at the top of the sheet:
   `skill.mod changed while this was open. [Reload]` — the primary button is
   disabled until reload. Reloading keeps the user's selections where they
   still apply.
5. If the new file can't be parsed, the manifest-error banner (§9.1) appears;
   edits to that file are disabled with the tooltip `Fix skill.mod first`.

### F19. Write a new skill (author)

Persona: a skill author who maintains `acme/tools` and uses it in `product`.

1. **Point the source at your working copy.** In `product`, select any skill
   from `acme/tools` → `Use a Local Folder…` → choose `../tools` → *Only me
   here* (default) → `Use Local Folder Only for Me Here`. Rows from
   `acme/tools` now show `✎ Your local folder ../tools (only you)`; the
   inspector says `For you only. The team uses v1.2.0.`
2. **Write the skill.** In `../tools`, create `skills/changelog/SKILL.md`. No
   commit or tag is needed yet.
3. **Add it.** `+ Add Skills` → source `acme/tools` → section 2 reads `✎
   Scanning your local folder ../tools (used instead of v1.2.0)` → `changelog`
   is listed. If its `SKILL.md` has a format problem, the checkbox is disabled
   and the first violation is shown; fixing the file updates the row within
   1 s (watcher). With *Team* selected, the row says `Only in your local
   folder — not in v1.2.0 yet.` and can't be checked; with *Only me here* it
   can. → `Add 1 Skill Only for Me Here`.
4. **Iterate.** Edits to `changelog`'s files reach the agents immediately.
   Renaming it (`name:`) shows *Waiting for sync · Name changed to "…"* and
   re-syncs automatically.
5. **Release.** Commit and tag `v1.3.0` in `../tools`.
6. **Go back to versions.** `Stop Using Local Folder…` → choose `Switch to
   v1.3.0` → review → confirm. (If `Go back to v1.2.0` were chosen,
   `changelog` would block the confirmation: it isn't in v1.2.0.)
7. **Share.** Select `changelog` → `Share with Team…` → the confirmation offers
   to change the team to v1.3.0 (F5) → confirm → toast names the commit step;
   the not-committed indicator stays until `skill.mod` and `skill.sum` are
   committed.

A skill with no Git repository at all can't be managed (Q5); the adopt sheet
points authors at this flow.

### F20. Move a source to a new Git URL

1. Sources tab → the source's card → `⋯` → `Change Git URL…` (or the
   inspector's `Change…` beside the Git URL, or `Change Git URL…` offered by a
   *repository not found* error).
2. Sheet §8.8: type or paste the new URL → `Enter` (`Find Versions`) → the
   version picker lists the new URL's versions, `Latest` chosen → the review
   compares the current snapshot with the new one.
3. Choose *Team* or *Only me here* (Team sources only); read the review and
   the file summary.
4. `Switch Team to {new short} {version}` → write → sync → toast naming the
   commit step, with `Show Changes` and `Undo`.
5. If the version is already downloaded from the old URL, the sheet blocks and
   offers another version or `Add as Separate Source…`.

### F21. Trust a team source's missing checksum

1. A fresh clone or `git pull` brings a team source with no `skill.sum` entry.
   The automatic sync places everything else; the source's skills show
   *Waiting for your OK*; the §9.5 banner lists each waiting source.
2. `Trust…` on one source's line (or the card's `Trust and Record
   Checksum…`) → the sheet downloads that version and shows URL, commit,
   skills, and what changes since the last committed checksum.
3. `Trust and Record in skill.sum` → one line written → sync places that
   source's skills → toast with `Show Changes` and `Undo`. Focus moves to the
   next source's `Trust…`; each is approved on its own.
4. Alternatively `Ask a Teammate (Copy Message)` and wait: when the teammate's
   `skill.sum` arrives with `git pull`, the banner clears by itself.

### F22. Sync after git checkout and git pull (Git hooks)

1. Settings window → Repositories → the repository's row → check `Sync after
   git checkout and git pull` (or Repository menu → the same item, or the
   command palette `Sync After Git Checkout and Pull: Turn On`).
2. Skillmod installs its lines in the repository's `post-checkout` and
   `post-merge` hooks (§16.2); the row shows where they were installed.
3. Uncheck to remove only Skillmod's lines. Nothing to undo with `⌘Z`;
   toggling again reverses it.

### F23. Preview what a teammate gets

1. Skills tab → scope menu → `Preview as a Teammate` (or `⌥⌘P`).
2. The info banner and the summary describe a teammate's view for the
   selected agent; switch agents with the agent bar.
3. Fix what they'd hit (for example trust a waiting source, or commit
   `skill.sum`) after stopping the preview, then preview again.
4. `Esc` or `Stop Preview` returns to the previous scope.

---

## 11. States for every view

| View | Loading | Empty | Offline | Error | Unsynced | External change |
|---|---|---|---|---|---|---|
| Sidebar | Repos listed immediately from saved list; indicators show `⟳` until first status read | `No repositories yet` + `Add Repository…` | no change per row; Activity shows offline | `⊘` per row | `◌` | indicator updates live |
| Skills tab | Summary line replaced by `Reading skills…`; 6 skeleton rows (no shimmer if Reduce Motion) for ≤ 300 ms delay before showing | §5.7 | Offline banner; list still computed from disk and downloads | manifest-error banner; repo-missing screen; view error: `Couldn't work out what {Agent} sees. {reason}` + `Try Again` | header `{n} changes waiting for sync`; rows show what is on disk with `… after sync` notes; new skills `Waiting for sync` | toast + reload; selection preserved |
| Inspector | Section skeletons; status card first | `Select a skill to see where it comes from.` | update hints hidden; `Change Version…` lists only downloaded versions with note `Offline — showing downloaded versions only.` | card shows the error | *Comes from* shows `in place now` / `after sync` versions; new skills: card `Waiting for sync` | refreshes in place; if the skill disappeared: `"{name}" is no longer here.` |
| Sources tab | skeleton cards | §6.4 | `Check for Updates` disabled, tooltip `You're offline.` | per-card error line, e.g. `Can't read versions: {reason}` | cards unaffected | reload |
| Add skills sheet | per-section spinners with Cancel | see §8.1 | `You're offline…` (only downloaded versions offered) | inline in the section | n/a | strip + Reload (F18) |
| Change version | `Comparing…` | n/a | only downloaded versions; review works if both are downloaded | `Couldn't compare: {reason}` + `Try Again` | n/a | strip + Reload |
| Settings window → Agents | — | — | — | `Couldn't save settings: {reason}` (strip at the top of the tab, `Try Again`) | — | if `settings.toml` changed outside, reload and show the strip `Agent settings changed outside Skillmod. This shows the new settings.` (no toast: toasts belong to the main window) |
| Settings window → Repositories (hooks) | per-row `Checking Git hooks…` | `No repositories yet.` `[Add Repository…]` | unaffected (hooks are local files) | per-row line, §16.2 | — | hook files edited outside: the row re-reads its state when the window gains focus |
| Settings window → Storage | `Measuring downloads…` | `No downloads yet.` | unaffected | `Couldn't measure downloads: {reason}` `[Try Again]` | — | — |
| Teammate preview | §5.4.1 | §5.4.1 | §5.4.1 | §5.4.1 | n/a (shows the after-sync state) | recomputed; preview stays on |
| Version picker | §8.2 | only *Latest* and *Pin a specific commit…* | downloaded versions only | §8.2 + §9.6 | n/a | n/a |
| Change Git URL | `Looking up versions at {host}…`, then `Comparing…` | n/a | `Find Versions` disabled with the §8.8 note | §9.6 inline under `New URL`; `Couldn't compare: {reason}` | n/a | strip + Reload |
| Trust and Record Checksum | `Downloading {source} {version} to check it…` | n/a | works if downloaded; otherwise §9.5 note | §9.6 inline + `Try Again` | n/a | closes with `Nothing to do` if the checksum arrived |

Loading skeletons appear only if loading exceeds 300 ms, to avoid flicker.

---

## 12. Visual design

### 12.1 Direction

Restrained and native-feeling: it should look like a well-made macOS developer
utility (Xcode organizer, Activity Monitor, Tower) rather than a web dashboard.
Dense but calm: lots of information per screen, low visual noise, generous
alignment, almost no decoration. Use gpui-component standard controls,
restyled with the tokens below.

- No cards with shadows inside the main list; groups are separated by headers
  and hairlines.
- No color for origin; color only for status and the single accent.
- One accent color for primary buttons, selection, focus, links.
- Icons are 16 px line icons, 1.5 px stroke, secondary color unless they carry
  status.

### 12.2 Typography

System UI font (`.SystemUIFont` / SF Pro on macOS, Segoe UI on Windows, the
desktop default on Linux). Monospace: SF Mono / Menlo / Cascadia Mono /
DejaVu Sans Mono for paths, versions, commits, diffs, and directive lines.

| Token | Size / line height | Weight | Use |
|---|---|---|---|
| `type.title` | 20 / 26 | Semibold | Workspace title (repo name) |
| `type.heading` | 15 / 20 | Semibold | Sheet titles, inspector skill name |
| `type.body` | 13 / 18 | Regular | Default text, rows |
| `type.body-strong` | 13 / 18 | Medium | Skill names in rows |
| `type.secondary` | 12 / 16 | Regular | Descriptions, captions, subtitles |
| `type.group` | 11 / 14 | Semibold, +0.4 tracking, uppercase | Group headers, inspector section labels |
| `type.mono` | 12 / 16 | Regular | Paths, versions, diffs |

Text scale: `⌘=` / `⌘-` / `⌘0` scale all type and spacing tokens by 85%, 100%,
115%, 130%, 150%. Layout must remain usable at 150% (rows grow; pane widths
and the slide-over threshold scale up with the text, so the inspector becomes
a slide-over earlier; §4.1.2).

### 12.3 Spacing and sizing

Base unit 4 px. Tokens: `space.1`=4, `space.2`=8, `space.3`=12, `space.4`=16,
`space.6`=24, `space.8`=32.

| Element | Value |
|---|---|
| Row height | 28 (Compact, default), 32 (Comfortable) |
| Row horizontal padding | 12 |
| Group header height | 28, top margin 12 |
| Pane padding | 16 |
| Sheet padding | 24; width 640 (Add skills, Change version 720) |
| Control height | 24 small, 28 regular |
| Corner radius | 6 controls and sheets, 4 chips, 8 banners |
| Hairline | 1 px `color.border` |
| Focus ring | 2 px `color.focus`, 2 px offset, radius +2 |
| Pane divider | 1 px hairline; 8 px hit area centered on it; 2 px `border.control` on hover, `accent` while dragging, `focus` with a 4 × 24 grip when focused (§4.1.3, §4.1.4) |
| Pane widths | §4.1.1 (sidebar 180–320, main ≥ 480, inspector 300–480; slide-over below 1100) |

### 12.4 Color tokens

All text/background pairs used for essential text meet WCAG 2.1 AA (4.5:1);
values were checked. `text.tertiary` is for non-essential decoration only
(timestamps beside other text, disabled controls).

| Token | Light | Dark | Use |
|---|---|---|---|
| `bg.window` | `#FFFFFF` | `#1E1E20` | main pane, inspector |
| `bg.sidebar` | `#F4F4F6` | `#252528` | sidebar |
| `bg.raised` | `#FFFFFF` | `#2C2C30` | sheets, popovers, menus |
| `bg.hover` | `#F0F0F3` | `#2A2A2E` | row hover |
| `bg.selected` | `#E2ECFB` | `#22364F` | selected row (window focused) |
| `bg.selected-inactive` | `#ECECEF` | `#323236` | selected row (window not focused) |
| `border` | `#D9D9DE` | `#3A3A3F` | hairlines |
| `border.control` | `#8A8A92` | `#6E6E76` | input and checkbox outlines (≥3:1) |
| `text.primary` | `#1C1C1E` | `#F2F2F5` | |
| `text.secondary` | `#5F5F66` | `#AEAEB5` | descriptions, captions |
| `text.tertiary` | `#7A7A82` | `#8C8C94` | non-essential only |
| `accent` | `#0B5FCC` | `#5AA2FF` | primary buttons, links, selection, update hints, not-committed dot |
| `accent.text-on` | `#FFFFFF` | `#0B1A2E` | text on accent buttons |
| `focus` | `#0B5FCC` | `#5AA2FF` | focus ring |
| `status.ok` | `#1D7A3A` | `#5CC27A` | Loaded (inspector only), Synced |
| `status.ok.bg` | `#E6F4EA` | `#1E3325` | |
| `status.warn` | `#8F5300` | `#F2B14C` | Hidden, Loaded twice, Needs sync, Waiting for your OK, name clash |
| `status.warn.bg` | `#FFF3DC` | `#3A2E1A` | |
| `status.danger` | `#C0262D` | `#FF7A7A` | Broken link, Format problem, Couldn't be placed, Sync failed, missing |
| `status.danger.bg` | `#FDECEC` | `#3D2224` | |
| `status.info` | `#0B5FCC` | `#5AA2FF` | Offline, not set up, informational banners |
| `status.info.bg` | `#E7F0FD` | `#1D2D44` | |
| `status.muted` | `text.secondary` | `text.secondary` | Turned off, Waiting for sync, Replaced for you, expected duplicates, Can't be inspected |

Follow the system appearance by default; Settings → Appearance offers
`System`, `Light`, `Dark`. Respect "Increase contrast": swap `text.secondary`
for `text.primary` and `border` for `border.control`.

### 12.5 Status semantics

| Status | Color | Icon | Row treatment |
|---|---|---|---|
| Loaded | none | (none in rows; `check` in inspector) | normal |
| Turned off | muted | `circle-slash` | dimmed name |
| Waiting for sync | muted | `clock` | dimmed name |
| Couldn't be placed | danger | `circle-x` | dimmed name (counted as attention) |
| Waiting for your OK | warn | `shield-question` | dimmed name (counted as attention) |
| Replaced for you | muted | `replace` | dimmed name (not attention) |
| Hidden | warn | `eye-off` | dimmed name |
| Hidden by your organization's skill | muted | `eye-off` | dimmed name (not attention, §5.3.3) |
| Reserved name | warn | `ban` | dimmed name (counted as attention) |
| Same name at root and nested folder, agent loads both | warn | `copy` | normal name |
| Loaded twice | warn | `copy` | normal name |
| Loaded twice (expected) | muted | `copy` | normal name (not attention) |
| May not follow link | muted | `link-2-off` in right column | normal name (not attention) |
| Sync pending (version differs) | warn text in right column | — | normal name |
| Same name, agent shows both | warn | `copy` | normal name |
| Broken link | danger | `unlink` | normal name |
| Format problem | danger | `triangle-alert` | normal name |
| Can't be inspected | muted | `circle-help` | italic label |
| Local folder | none (not a problem) | `pencil` in right column | normal |
| Update available | accent text | `arrow-up` | normal |
| Syncing | — | spinner | — |
| Sync failed | danger | `circle-x` | — |
| Needs sync | warn | hollow dot | — |
| Offline | info | `wifi-off` | — |
| Waiting for a connection (offline) | muted | `clock` | dimmed name (not attention) |

### 12.6 Iconography

Use the Lucide-based icon set that ships with gpui-component. Where a named
icon is missing, the app team picks the closest and records the substitution
in the app's icon map. Origin icons (`users`, `user`, `globe`, `folder`,
`circle-help`) appear in group headers and the inspector's *Who gets it*, never
as the only cue. No emoji in the product UI (the wireframes use emoji only as
shorthand).

### 12.7 Motion

Only functional motion: 120 ms ease-out for inspector slide-over, showing or
hiding the sidebar or inspector, and resetting a divider (double-click,
`Enter`, `Reset Layout`); sheet appearance per platform; row highlight fade
(600 ms) after an add. Dragging a divider follows the pointer with no easing,
and the switch between docked and slide-over inspector while the window is
resized is instant. With "Reduce motion", all transitions are instant and
spinners become a static `…` progress label.

---

## 13. Keyboard, command palette, accessibility

### 13.1 Shortcuts

| Shortcut | Action |
|---|---|
| `⌘K` | Command palette |
| `⌘O` | Add repository… |
| `⌘N` | Add skills… (to the current workspace) |
| `⌘R` | Sync now (current workspace) |
| `⇧⌘R` | Sync all |
| `⌘U` | Check for updates (current workspace) |
| `⇧⌘V` | Verify skills (current workspace) |
| `⌘F` | Filter skills |
| `⌘I` | Show/hide inspector |
| `⌘1`…`⌘9` | Select agent tab |
| `⌥⌘1` / `⌥⌘2` | Skills tab / Sources tab |
| `⌥⌘↑` / `⌥⌘↓` | Previous / next workspace in sidebar |
| `⇧⌘M` | Go to Me everywhere |
| `⌃⌘S` | Show/hide sidebar |
| `←` `→` (`↑` `↓` in a review), `⇧` + arrow, `Home` / `End`, `Enter` | On a focused divider: resize by 8 / 32 px, go to minimum / maximum, reset to default (§4.1.4) |
| `⌘Z` / `⇧⌘Z` | Undo / Redo (current workspace) |
| `⌘.` | Cancel the running operation for the current workspace |
| `⌥⌘P` | Preview as a teammate / stop the preview (Skills tab of a repository; §5.4.1) |
| `⌘,` | Open the Settings window, or bring it to the front (§16) |
| `⌘=` / `⌘-` / `⌘0` | Larger / smaller / default text |
| `↑` `↓` | Move selection in the list |
| `←` `→` | Collapse / expand group (on a group header) |
| `Enter` | Open SKILL.md (View, read-only, for downloaded copies) |
| `Space` | Toggle inspector focus |
| `⌘⌫` | Remove selected skill… (confirmation always) |
| `Esc` | Close sheet / popover / slide-over; clear filter |

Menu bar mirrors these (File, Edit, View, Repository, Skill, Window, Help).
The Repository menu adds a checkable item `Sync After Git Checkout and Pull`
for the current repository (§16.2).

**Which window the shortcuts act on.** Workspace shortcuts (`⌘N`, `⌘R`, `⌘U`,
`⇧⌘V`, `⌘F`, `⌘I`, `⌘1`…`⌘9`, `⌥⌘P`, `⌘Z`, and so on) act on the main window
and are disabled while the Settings window is the key window. App-wide ones
work from either window: `⌘,`, `⌘O`, `⇧⌘R`, `⌘K` (brings the main window
forward and opens the palette), `⌘Q`. In the Settings window: `⌘W` closes it,
`⌘1`…`⌘4` or `⌃Tab` / `⌃⇧Tab` switch its tabs, and `Esc` closes only an open
popover or sheet inside it (a settings window has no Cancel).

### 13.2 Command palette

`⌘K` opens a centered palette, 560 px wide, with a single field
`Type a command or search skills…`.

- Results are mixed and sectioned: `Skills` (in the current workspace, then
  other workspaces), `Repositories`, `Actions`.
- Selecting a skill navigates to it and opens the inspector.
- Actions are context-aware (they act on the selected skill if any): `Add
  Skills…`, `Add Repository…`, `Sync Now`, `Sync All`, `Check for Updates`,
  `Turn Off for Me Here`, `Move to Only Me Here…`, `Share with Team…`, `Change
  Version…`, `Change Git URL…`, `Use a Local Folder…`, `Manage with
  Skillmod…`, `Verify Skills`, `Trust and Record Checksum…`, `Show Changes
  Not Committed`, `Preview as a Teammate` (P1), `Show Agent: {Agent}`, `Show
  Only What Needs Attention`, `Open skill.mod`, `Open skill.local.mod`,
  `Remove Unused Sources…`, `Clean Up Downloads…`, `Agent Settings…`, `Undo
  {label}`, `Show Sidebar` / `Hide Sidebar`, `Show Inspector` / `Hide
  Inspector`, `Reset Layout` (§4.1.4), `Stop Preview` (while previewing),
  `Trust {source} {version}…` (one per waiting source, §9.5), `Sync After Git
  Checkout and Pull: Turn On` / `…: Turn Off` (§16.2), `Settings…`.
  There is no action that trusts several sources at once.
- Each action shows its shortcut at the right.
- Fuzzy match on words; recently used actions first when the field is empty.

### 13.3 Focus order

Main window, `Tab` order: toolbar sidebar toggle → toolbar `Activity` →
toolbar search field → sidebar list → sidebar divider → workspace header
(not-committed indicator, Add skills) → workspace-slot banner buttons (§9.1)
→ tabs → agent bar (Skills tab only) → summary line actions (`Sync Now` when
pending) → Skills-slot banner buttons → attention banner button → list
toolbar (filter, scope, show-not-loaded) → skill list → inspector divider →
inspector (status card fix button → section links → action buttons →
Technical details) → toolbar inspector toggle. Within a banner, buttons follow
reading order (per-source buttons top to bottom, then the banner's own). A collapsed or hidden pane and its divider are skipped. In a
review (§8.3), the review divider sits between the file list and the diff
pane. `⇧Tab` reverses. Lists are single tab stops
navigated with arrows (roving focus). Sheets trap focus; initial focus is the
first empty required field, or the primary button for confirmations — except
destructive confirmations, where initial focus is `Cancel`.

Focus is always visible (§12.3 focus ring). Selection and focus are distinct:
the focused row has the ring; the selected row has `bg.selected`.

### 13.4 Accessibility

- **Never color alone**: every status has an icon and words (row right column,
  tooltip, inspector card).
- **Contrast**: §12.4 values meet AA; icons that convey status meet 3:1.
- **Text scaling**: §12.2; no text in images; nothing clipped at 150% —
  truncate with ellipsis and full text in tooltip.
- **Hit targets**: at least 24 × 24 px. Pane dividers are the one exception
  (8 px wide, with keyboard and menu equivalents; §4.1.3, §18 item 16).
- **Screen readers — what the pinned GPUI can do.** The app is pinned to
  gpui 0.2.2, which has **no platform accessibility API**: no roles, no
  accessible names, no live regions, no AccessKit tree. VoiceOver, Narrator,
  and Orca can't read the app's content at all with this pin, and nothing in
  this spec can change that. gpui 0.3.0 adds an AccessKit 0.24 API (roles,
  `aria_label`, values, numeric ranges, selected and expanded states, actions)
  on all three platforms, but the app can't move to it until a gpui-component
  release built on gpui 0.3.0 exists (`docs/architecture.md`, "Toolchain and
  GPUI pin"). gpui 0.3.0 also has no announce call; announcements would need a
  hand-built live-region node, which nobody has tried yet.
- **What this build round delivers** (P0):
  - **The accessibility contract as data** (§13.5): every label, value, state,
    and announcement string is computed by the app as plain data from the
    same view model that draws the screen, and unit-tested, like the divider
    labels and the announcement queue that exist today. Nothing in it needs
    GPUI to support accessibility.
  - **Visible equivalents now**: every icon-only control has a tooltip whose
    text is exactly its §13.5 label (plus the shortcut), shown on hover and
    after 500 ms of keyboard focus. Statuses are always in words (never color
    or icon alone). Everything an announcement would say is also on screen:
    in a banner, the header's sync line, a toast, or the Activity popover.
  - Keyboard-only operation, visible focus, text scaling, contrast, and
    reduced motion as below.
- **Deferred until the app runs on a GPUI with an accessibility API** (no
  date; blocked on gpui-component): exposing §13.5 roles, names, values, and
  states to the platform; spoken announcements; the dividers' separator role
  (§4.1.4); checking with VoiceOver, Narrator, and Orca. When that upgrade
  lands, connecting §13.5 is the first accessibility task, using an element ID
  plus a role on every exposed element (gpui 0.3.0 exposes only elements that
  have both), and announcements go through one shared live-region node.
  The app's README keeps this list of what isn't exposed.
- **Resizing without a pointer**: every divider works from the keyboard, and
  every collapse has a shortcut and a menu command (§4.1.4).
- **Keyboard only**: every flow in §10 is completable without a pointer.
- **Reduced motion / increased contrast**: §12.4, §12.7.

### 13.5 Accessibility contract (labels, states, announcements)

The app produces these strings as data now (§13.4) and exposes them when GPUI
allows. Roles are the AccessKit roles to use then. `{…}` placeholders follow
the visible copy.

**Labels and states**

| Element | Role (when exposed) | Label | Value / state |
|---|---|---|---|
| Sidebar workspace row | `TreeItem` in a `Tree` | `{repo}` or `Me everywhere`, then the indicator's tooltip when there is one: `api-server, 1 needs attention: Codex 1` | selected |
| Skills / Sources tab | `Tab` in a `TabList` | `Skills`, `Sources` | selected |
| Agent tab | `Tab` | `{Agent}, loads {n} skills` + `, needs attention` when it has the dot | selected |
| Group header | `Heading` (level 3), with a disclosure button | `{Group}, {n} loaded{, m not loaded}` (e.g. `Team, 7 loaded, 1 not loaded`) | expanded / collapsed |
| Skill row | `Row` in a `Grid` (or `ListItem`) | `{name}, {status}, {who gets it}, {source and version}`, e.g. `notes, hidden, Claude Code uses the one from Me everywhere, Team, acme/tools v1.2.0`; `review, loaded, Team, acme/tools v1.2.0` | selected; the description is its accessible description |
| Status card | `Group` | the card title, e.g. `Claude Code doesn't load this skill.` | the body is its description |
| Banner | `Status` (info, warn) or `Alert` (danger) | the banner text | — |
| Toast | `Status` | the toast text | — |
| Sheet | `Dialog` (confirmations: `AlertDialog`) | the sheet title | — |
| Settings window | `Window` with a `TabList` | `Settings` | selected tab |
| Icon-only buttons | `Button` | `Hide Sidebar` / `Show Sidebar`; `Hide Inspector` / `Show Inspector` / `Show Inspector for "{name}"` / `Close Inspector`; `More actions for {name}`; `Activity`, plus `, {n} running` or `, last sync failed`; `Copy Git URL`; `Close Diff`; `Add Repository`; `Close` | pressed state for toggles |
| Version picker | `ComboBox` with a `ListBox` | `Version` | the chosen version as shown |
| Version option | `ListBoxOption` | `{version}, {stable \| pre-release \| other tag saved as commit {short}}, {date}{, current}{, new major}{, downloaded}` | selected |
| Section header in the picker | `Group` with a disclosure | `Pre-releases, {n}` | expanded / collapsed |
| Add skills checkbox | `CheckBox` | `{name}, {description}, {folder}` | checked; disabled reason as description (e.g. `The description is missing.`) |
| Scope control (Who should get them?) | `RadioGroup` | `Who should get them?` | selected option |
| Hooks checkbox (§16.2) | `CheckBox` | `Sync {repo} after git checkout and git pull` | checked / unchecked / mixed (partly installed) |
| Divider | `Splitter` | `Resize sidebar` / `Resize inspector` / `Resize file list and diff` | `Sidebar width 220 pixels, from 180 to 320`; numeric value, min, max; orientation (§4.1.4) |

**Announcements** (polite unless marked *assertive*; at most one per 300 ms;
a newer one of the same kind replaces a queued older one):

| Event | Announcement |
|---|---|
| A sync finishes after the user asked for it (`Sync Now`, `Retry`, an edit) | `Synced {repo}.` |
| A sync fails (whole or partly) | *assertive*: `Couldn't sync {repo}. {short reason}` / `{k} skills couldn't be put in place in {repo}.` |
| An edit is applied | the toast text without its buttons |
| Undo / redo | `Undid: {label}.` / `Redid: {label}.` |
| Filter results settle (500 ms after typing stops) | `{n} skills shown.` / `No skills match.` |
| Agent tab changes | `{Agent}. Loads {n} skills in {repo}.` |
| Teammate preview starts / stops | `Previewing what a teammate's {Agent} sees.` / `Preview stopped.` |
| Goes offline / back online | `You're offline. Skills already downloaded still work.` / `Back online.` |
| A checksum is trusted | `Recorded the checksum for {source} {version}. {m} sources still wait.` |
| An inline error appears in a sheet | *assertive*: the error's inline text |
| A lookup in a sheet finishes | `Found {n} versions.` / `Found {n} skills.` / `Comparison ready: {n} skills change.` |
| Hooks toggled | `Git hooks installed in {repo}.` / `Git hooks removed from {repo}.` |
| Pane shown / hidden, divider value after keyboard resizing | §4.1.4 |

Automatic syncs the app starts on its own aren't announced when they succeed.

---

## 14. Data the screens need (for the app and core teams)

The app must not compute domain facts itself. The app team should check each
item against the core API; anything missing is a request to the core team.

| # | Screen | Data needed |
|---|---|---|
| D1 | Skills tab | Effective view per (repository, agent), **computed from what is on disk now**: entries with name, description, origin, location (agent-read dir; link target; source identity; version; local-folder flag and the file that sets it), status (incl. winner reference and rule for hidden; both dirs for twice; violations for invalid), token estimate; totals; unknown places; caveats for unknown agent facts **by fact** (same-name rule, follows symlinks, parent walking). Per managed entry: **declared vs on-disk state** (declared version, on-disk version, pending add/remove/rename). **Replaced for you** reported separately from shadowed: a team mapping overridden by a local `map` of the same name, with a reference to the local entry and no agent rule. |
| D2 | Skills tab | **Turned-off team skills** as entries (with status Turned off) so they can be shown and turned back on. If the view omits them, core should expose them alongside the view. Also every `disable` directive per file, whether it currently suppresses something, and whether a local `map` re-enables it (Sources → Turned off). |
| D3 | Skills tab | Per-entry available actions with the suggested fix first (`EntryAction`), so the app doesn't decide what is fixable. |
| D4 | Agent bar, sidebar | Per-agent loaded count and attention count for all enabled agents in one call, plus the union across enabled agents for the sidebar; attention excludes expected duplicates and symlink caveats. |
| D5 | Inspector "Other agents" | Status of the same skill name for each agent. |
| D6 | Inspector rule ⓘ | Clash rule source and verification date from the agent table; unknown facts; the "follows symlinks" fact as yes / no / unreliable / unknown. |
| D7 | Duplicate cause | Whether a duplicate is caused by Skillmod's own projection into two read directories (expected) vs an unmanaged copy vs a parent directory vs a nested folder; for the expected case, the agent's outcome (uses one copy, and which directory wins / shows both / unknown). |
| D8 | Me everywhere | User-scope view per agent (user-level entries only) and the list of watched repositories that have a same-name skill. |
| D9 | Sources tab | Declarations per layer with identity, version, URL, local folder, used-by skill names, unused flag; update availability within major, newest major, and first stable tag for commit/non-semantic pins. |
| D10 | Add skills | Version list with stable / pre-release / non-semantic tags (with resolved commit) and what `latest` resolves to; snapshot scan **or local-folder scan** with name, description, directory, violations (never name≠folder for snapshots); names occurring in multiple directories; **whether the scan hit its depth or directory-count limit**; validation of a single directory given by path; for a local-folder scan, whether each skill exists in the pinned version. |
| D11 | Add skills | **Dry-run prediction**: for a proposed set of mappings and target group, the resulting status per enabled agent (hides/hidden/both/same-group error), **Replaced-for-you** outcomes, and **unmanaged collisions** (an unmanaged folder already at a target link path). |
| D12 | Change version, Change Git URL | Diff between two snapshots of a source (same or different URL): per-skill (changed/added/removed/renamed, description change, new violations) and per-file line counts and text diff; whether used directories exist in the new version. |
| D13 | Adopt | Match result between an unmanaged folder and a skill in a snapshot (identical / differs with file list); **the exact backup path core will use** (under the state directory, guaranteed outside every agent-table directory); whether the folder is at a path Skillmod will place a link for the chosen scope; **whether Git tracks the folder**; ability to move the backup back on undo. |
| D14 | Confirmations | A preview of file changes (lines added/removed per file, plus folder moves) for share/move/remove/adopt/change URL, before writing. |
| D15 | Sync status | Per workspace: synced / needs sync (with count of pending changes) / syncing / failed / partly failed / never synced; **per-entry placement errors** (error kind, short and long text) with per-source isolation; last sync time; progress events with human step text. |
| D16 | Banners | Manifest parse diagnostics with line numbers; team declarations lacking a checksum in `skill.sum` (for §9.5). |
| D17 | Watcher | Change notifications for manifests, sums, user files, `settings.toml`, Git `HEAD` and index (for D20), and **P0**: `SKILL.md` inside local folders and found folders. |
| D18 | Undo | Edit labels (or enough structure to build them) and the revision-check failure reason. |
| D19 | Offline | A connectivity signal or an error kind that distinguishes offline from other failures. |
| D20 | Not-committed indicator | Read-only: whether `skill.mod` / `skill.sum` differ from `HEAD` or are untracked, and the line diff against `HEAD`. Must not modify the index or working tree. |
| D21 | Preview as a teammate (P1) | The `--repo-only` effective view for an agent, plus found-in-folder entries limited to Git-tracked folders, with each team entry's status **as after a teammate's automatic sync** (frozen for `skill.sum`): loaded / waiting for OK / format problem / reserved name / clash outcome. For versions not in the cache: an optional download checked against `skill.sum` (never without a checksum), and offline, the mapped directory as a stand-in for the name. Never writes in the repository or changes links. |
| D22 | Add skills, Change Git URL | Derivation of identity and URL from user input; whether an identity/version is already cached from a different source binding. |
| D23 | Automatic sync | A sync mode that is frozen for the repository layer only (missing `skill.sum` entries are reported per entry, not written), and an operation that records **one** source/version's checksum in `skill.sum` on request (no batch form). For the trust sheet: download a declared version into the cache without placing or recording it, returning its commit, tag date, skills, and the `h1:` line it would record; the version recorded for the same source in `HEAD`'s `skill.sum`, if any. Verify (`skillmod verify`) results per check with affected items. |
| D24 | Git access errors (§9.6) | An error kind for every Git failure: offline, can't reach host, repository not found, sign-in needed (HTTPS), sign-in refused (HTTPS), SSH key not loaded, SSH key refused, unknown SSH host, SSH host key changed, server refuses fetch by commit ID, other — plus host, URL, SSH user, and Git's own message. Git must run without prompts (no terminal, no askpass, SSH in batch mode) so these fail instead of hanging. Where Git's output can't tell two kinds apart, core reports the more general one. |
| D25 | Git hooks (§16.2) | Per repository: whether Skillmod's block is in `post-checkout` and in `post-merge` (on / off / partly), whether each hook file has other content, the hooks directory Git will actually run (`core.hooksPath` or `.git/hooks`, shared by linked worktrees), whether that directory is the one install writes to, and install / remove operations that touch only Skillmod's block. Best effort: whether `skillmod` resolves on the PATH Git hooks run with. |
| D26 | Agent facts (§5.3.1, §5.5, §5.8) | From the agent table, per agent: clash rule by kind of pair (managed vs user vs project, project folder order, root vs nested folder), reserved entry names (Claude Code: `synced`, `anthropic-skills`), whether skill folders are searched recursively, whether nested-folder skills apply only to files there, organization-managed and admin folders and whether they are readable, and the place kinds for account-synced (`~/.claude/skills/synced`) and MCP-provided skills. Effective-view entries for organization-managed skills (origin, folder) when readable; a status for reserved names; nested-folder entries with their folder. |
| D27 | Version picker (§8.2) | Per tag: kind (stable / pre-release / other), the commit it points to, and the commit date; whether each version is in the download cache; lookup of a full commit ID (40 or 64 hex) returning its subject line, author name, date, and the version tags pointing to it, or *not found*, or *server refuses fetch by ID*; a list of branch names so the picker can recognise one typed as a search (names only; branches are never pinned). |
| D28 | Offline (§9.1) | Beyond D19: a per-entry "needs a connection to download" state for skills whose version isn't cached during an offline sync, distinct from a placement failure; a notification when connectivity returns. |

---

## 15. Spec questions (ambiguities in design.md and the choices made here)

- **Q1. Default "who gets it" when adding skills.** design.md is silent.
  Chosen (revised): the user's last choice in this repository, remembered
  across sessions; the first time, *Only me here*. The primary button always
  names the scope. Adding a repository never creates `skill.mod`.
- **Q2. Local layer without a committed manifest.** Can `skill.local.mod`
  exist when `skill.mod` doesn't? Chosen: yes; adding an *Only me here* skill
  creates only `skill.local.mod`. Needs confirmation from core.
- **Q3. Share with team when the source's declaration lives only in the local
  layer.** Chosen: move the declaration and its checksum to the committed files
  too; if the team already declares the source at another version, ask which
  version to use.
- **Q4. Own version override** ("Apply to: Only me here" in Change version) is
  allowed by the merge rules (local `repo` wins) but not named in the app's
  action list. Marked P1.
- **Q5. Adopting a skill that has no Git source.** design.md's adopt says
  "into a manifest", which requires a source and version. Chosen: adopt
  requires a source; authors are pointed at F19.
- **Q6. Undoing an adopt.** Chosen (revised): undo restores manifests, removes
  Skillmod's link, and moves the folder back from backups; if the original path
  is occupied it stops and names the backup path. Needs core support (D13).
- **Q7. Duplicates caused by Skillmod's own projection** (e.g. Copilot reads
  `.claude/skills` and `.agents/skills`). design.md requires reporting it but
  offers no fix. Chosen (revised): reported once as an info line and on rows,
  but not counted as needing attention (§5.3.1). Revision 4: the line follows
  the agent's rule, since Copilot (first found wins) uses only the
  `.agents/skills` copy and Cursor's rule is unknown.
- **Q8. Checksums and automatic sync.** Chosen (revised): automatic syncs are
  frozen for the repository layer and never write the committed `skill.sum`;
  missing entries show *Waiting for your OK* with an explicit `Trust and
  Record Checksum…`. Only user edits and that action write `skill.sum`.
  Requires D23; if core can only freeze all layers, the app freezes all layers
  for automatic syncs and the trust action covers local and user sums too.
- **Q9. Stop watching a repository.** Does Skillmod remove the links it
  created? Chosen copy says yes (only owned links). If core prefers to leave
  links, change the copy to `Links Skillmod created stay until you remove them
  with skillmod sync.`
- **Q10. Dismissing known issues.** Not offered: real issues stay visible as
  long as they exist. Issues the user can't fix (expected duplicates, symlink
  caveats) are kept out of the attention count instead (§5.3.1, §5.3.2).
- **Q11. Viewing agents that aren't enabled.** design.md defines the view for
  an agent; it doesn't restrict to enabled agents. Chosen: allowed with a
  banner.
- **Q12. Non-repository folders.** Chosen: the app only watches Git
  repositories, because the user's own files are excluded via
  `.git/info/exclude`.
- **Q13. Hooks.** `skillmod hooks install` / `remove` is a per-repository
  checkbox, `Sync after git checkout and git pull`, in Settings → Repositories,
  mirrored in the Repository menu and the command palette (§16.2). Off by
  default because the app already syncs watched repositories; useful when the
  app isn't running.
- **Q14. Update All** includes within-major updates and commit/non-version-tag
  pins moving to their first stable version (matching `update`).
- **Q15. Team-group local folder.** `replace` is allowed in the committed
  layer; offered with a warning since teammates need the same path.
- **Q16. `disable` in the committed `skill.mod`.** The CLI allows it, but in
  the merged repository view nothing sits below the team list for it to
  suppress, and design.md says a local `map` "re-enables a name". Chosen: show
  every committed disable in Sources → Turned off, labeled `has no effect` when
  core reports it suppresses nothing; never offer to create one from the app.
  Needs a ruling from the spec owner on its exact semantics.
- **Q17. Partial sync failure.** design.md doesn't say whether one failing
  source blocks the whole sync. Chosen: per-source placement — other sources
  are placed; the failing source's skills show *Couldn't be placed*. Needs core
  confirmation (D15).
- **Q18. Identity for `file://` and path sources.** design.md requires a stable
  identity but doesn't say how to derive one from a local path. Chosen: the
  user must type it; no guess is made.
- **Q19. Changing a source's URL when the version is already cached.** The
  cache rejects an identity/version whose source binding differs, even for a
  pure move with identical content. Chosen: block with an explanation and
  suggest another version or a separate name. This blocks the most common
  Change Git URL case (a repository that moved, same version), so revision 4
  asks the spec owner for a `design.md` change: accept a new source binding
  for an existing identity/version when the downloaded tree hash matches the
  cached one (and the checksum, where one is recorded).
- **Q20. Backup location for adopt.** design.md says nothing. Chosen: under the
  user state directory (`<state>/backups/{repo}/{timestamp}/{name}`), owned by
  core.
- **Q21. Account-synced skills.** design.md lists `~/.claude/skills/synced` as
  a source Claude Code manages. Can Skillmod list what's inside? Chosen: shown
  as a *Can't be inspected* place, not counted, until core confirms the folder
  layout is documented and stable enough to read.
- **Q22. Reserved names.** Claude Code never loads `synced` or
  `anthropic-skills`. Chosen: a *Reserved name* status (attention); adding
  such a skill warns in a repository and is blocked in *Me everywhere* with
  Claude Code enabled, because the link would land on
  `~/.claude/skills/{name}`, which Claude Code uses itself. Needs core to
  refuse that link too.
- **Q23. Skills hidden by organization-managed skills.** Chosen: not counted
  as attention (the user can't change it), but stated on the row and in one
  info line (§5.3.3).
- **Q24. Pinning a branch's current commit.** Users will type branch names in
  the version search. design.md lets only `latest` read a moving ref
  (`HEAD`). Chosen: explain and ask for a full commit ID; no one-click branch
  pin. If the spec owner wants it, design.md must allow a one-time resolution
  of a named branch to a commit.
- **Q25. What a teammate preview reads.** Chosen: the files on disk (including
  uncommitted changes, with a note), because that is what `--repo-only`
  reads. P2: an "as of the last commit" variant.
- **Q26. When the app is offline.** Chosen: only when core reports no network
  (D19, D28); one unreachable host is *can't reach host*, not offline.
- **Q27. Hooks under `core.hooksPath`.** If the repository's Git uses another
  hooks folder (Husky and similar), hooks in `.git/hooks` never run. Chosen:
  core installs into the folder Git will run (D25); if it can't, the row warns
  (§16.2) instead of pretending the hooks work.

---

## 16. Settings window

### 16.1 The window

Settings is **its own window**, not a sheet and not an overlay on the main
window (decision 28). The main window stays fully usable while it is open,
and nothing in the main window is dimmed or blocked.

```text
┌ ● ● ●                    Settings                    ┐
│   [Agents]  [Repositories]  [Storage]  [Appearance]   │  ← tab bar, 44 px
├────────────────────────────────────────────────────────┤
│                                                        │
│  (tab content, scrolls inside the window)              │
│                                                        │
└────────────────────────────────────────────────────────┘
```

- **Opening.** `⌘,`, the app menu's `Settings…` (macOS; `Edit → Settings…` on
  Windows and Linux), the command palette `Settings…`, and the deep links:
  `Agent Settings…` and `Choose Agents…` open the Agents tab; the agent-facts
  banner's `Details` opens Agents with that agent's facts panel open; the
  sidebar's `Repository Settings…` opens Repositories with that repository's
  row selected and scrolled into view; `Clean Up Downloads…` opens Storage
  with the dry run started.
- **One instance.** If the window is already open, these bring it to the front
  and switch to the requested tab; they never open a second window.
- **Size and position.** 680 × 560, fixed (not resizable, §4.1.1); content
  scrolls inside. The first time, it opens centered over the main window; after
  that, at its last position (saved in the app's user state next to the main
  window frame, clamped to a visible screen). On macOS it has a close button
  only (minimize and zoom disabled). Title `Settings`.
- **Tabs.** A tab bar at the top: `Agents`, `Repositories`, `Storage`,
  `Appearance`. The last tab used is remembered. `⌘1`…`⌘4` and `⌃Tab` /
  `⌃⇧Tab` switch tabs (§13.1).
- **No Save button.** Every change applies at once. Changes that need a
  confirmation (enabling or disabling an agent, F15; `Stop Watching…`;
  deleting downloads) show a sheet **attached to the Settings window**.
- **Closing.** `⌘W` or the close button. `Esc` closes only a popover or sheet
  inside it. Closing the main window doesn't close Settings; quitting closes
  both. On platforms where closing the last main window quits the app, Settings
  closes with it.
- **Focus.** On opening, focus goes to the first control of the tab. `Tab`
  order: tab bar (one stop, arrows move between tabs) → the tab's controls in
  reading order.
- **External changes.** If `settings.toml` changes outside Skillmod while the
  window is open, the Agents tab reloads and shows a strip at its top:
  `Agent settings changed outside Skillmod. This shows the new settings.`
- **Errors** appear as a strip at the top of the tab (danger): `Couldn't save
  settings: {reason}` `[Try Again]`. The previous value stays shown as the
  saved one.
- If GPUI can't make the window fixed-size or non-minimizable, record it in
  the app's README; the rest still applies.

### 16.2 Repositories and the Git hooks toggle

A list of watched repositories, one block per repository:

```text
product                                                      ~/code/product
[✓] Sync after git checkout and git pull
    Installed in .git/hooks: post-checkout, post-merge. Only on this
    computer; teammates turn this on themselves.
                                                            [Stop Watching…]
─────────────────────────────────────────────────────────────────────────────
api-server                                                     ~/work/api
[ ] Sync after git checkout and git pull
    Runs skillmod sync after you switch branches or pull, even when Skillmod
    isn't open. Only on this computer.
                                                            [Stop Watching…]
```

The checkbox runs `skillmod hooks install` when checked and `skillmod hooks
remove` when unchecked, for that repository only. It applies immediately, with
no confirmation: it changes only this computer and is reversed by unchecking.
It isn't on the `⌘Z` stack. Skillmod adds or removes only its own marked lines;
it never replaces or deletes a hook someone else wrote.

Secondary line by state (data: D25):

| State | Checkbox | Secondary line |
|---|---|---|
| Off | unchecked | `Runs skillmod sync after you switch branches or pull, even when Skillmod isn't open. Only on this computer.` |
| Installing / removing | disabled, spinner | `Installing hooks…` / `Removing hooks…` |
| On | checked | `Installed in {hooks dir}: post-checkout, post-merge. Only on this computer; teammates turn this on themselves.` |
| On, next to existing hooks | checked | `Added to your existing {hook names} hook. Your own lines are kept.` (plus the line above) |
| Partly installed (one hook lacks Skillmod's lines, or they were edited) | mixed (`–`) | `Only {hook} has Skillmod's lines. [Repair]` — `Repair` and checking the box both install both. |
| Git runs hooks from another folder that Skillmod can't install into (`core.hooksPath`) | unchecked, enabled | warn: `Git in this repository runs hooks from {path} (core.hooksPath), so hooks in .git/hooks won't run. Add "skillmod sync" to the hooks in {path} yourself.` |
| Linked worktrees exist | as above | adds `Applies to every worktree of this repository.` |
| `skillmod` not found on PATH (best effort) | as above | adds, warn: `The hooks run the skillmod command, and Skillmod couldn't find it on your PATH. Until it's installed there, the hooks do nothing.` |
| Repository folder missing | disabled | `Can't find {path}.` |
| Error | previous state | danger: `Couldn't change the Git hooks: {reason}` `[Try Again]` |

The same toggle is reachable without the Settings window: the Repository menu's
checkable item `Sync After Git Checkout and Pull` and the command palette's
`Sync After Git Checkout and Pull: Turn On` / `…: Turn Off`, both for the
current repository. From there the result shows as a toast (no `Undo`; the
toggle is its own reverse): `{repo} now syncs after git checkout and git pull,
on this computer.` / `Removed Skillmod's Git hooks from {repo}.` Errors show
the same text as an alert.

`Stop Watching…` opens the §8.4 confirmation (as a sheet on the Settings
window). If Skillmod's hooks are installed, its body adds: `Skillmod's Git
hooks stay in {repo}. Turn them off first if you don't want them.`

Empty: `No repositories yet.` `[Add Repository…]` (opens the folder picker,
then F2 in the main window).

### 16.3 Agents

```text
Choose which agents Skillmod places skills for.
☑ Claude Code     reads .claude/skills, ~/.claude/skills                        ⓘ
☑ Codex           reads .agents/skills, ~/.agents/skills                        ⓘ
☐ Gemini CLI      reads .agents/skills, .gemini/skills, ~/.agents/skills, …     ⓘ
☐ GitHub Copilot  reads .github/skills, .agents/skills, .claude/skills, …       ⓘ
☐ Cursor          reads .agents/skills, .cursor/skills, .claude/skills,
                  .codex/skills, …                                              ⓘ
Skillmod places links in: .claude/skills, .agents/skills
```

Folder lists are in the agent table's precedence order and truncate with `…`
(full list in the tooltip and the facts panel).

`ⓘ` opens a facts panel per agent: folders (project, user, in order), parent
folder walking, nested folders, whether skill folders are searched in
subfolders, same-name rule (for each kind of pair), reserved names, follows
links, organization-managed or admin folders, other sources (plugins,
built-in, extensions, account-synced, MCP), each with `Checked {date} —
{source}` or `Not yet checked`, and `Unknown` where unknown. Examples of fact
lines:

- `Same name in different places: your organization's first, then your home
  folder, then the repository.` (Claude Code)
- `Same name at the repository root and in a nested folder: loads both.`
  (Claude Code, Codex)
- `Never loads skills named: synced, anthropic-skills.` (Claude Code)
- `Project folders, first found wins: .github/skills, .agents/skills,
  .claude/skills (Copilot CLI; other surfaces may differ).` (GitHub Copilot)
- `Searches subfolders of its skill folders. Skills in nested project folders
  apply only to files there.` (Cursor)

### 16.4 Storage

`Downloads use {size} in {path}.` `[Clean Up Downloads…]` → dry
run: `{n} downloads ({size}) aren't used by any watched repository or your
skills.` `[Delete {size}]`. Note: `Repositories Skillmod doesn't watch may
still need some of these; they'll be downloaded again when needed.`

Below it, a **Locations** table (matching `skillmod env`):

| Row | Value | Controls |
|---|---|---|
| `Downloads` | cache path | `Copy`, `Reveal` |
| `Settings and your skills` | config path | `Copy`, `Reveal` |
| `Skillmod's records and backups` | state path | `Copy`, `Reveal` |

When a path comes from `SKILLMODCACHE`, `SKILLMODCONFIG`, or `SKILLMODSTATE`,
the row adds `Set by {VARIABLE}` in secondary text. `Copy All` copies the same
text as `skillmod env`.

### 16.5 Appearance

Theme (System/Light/Dark), Text size (slider 85–150%), Density
(Compact/Comfortable). Changes apply to the main window at once; the Settings
window follows the theme and text size too, but its size stays fixed (content
scrolls).

---

## 17. What the app must never do

1. Overwrite a file that changed since the app read it (manifests, sums,
   settings). Stop, explain, offer reload.
2. Hide a skill the agent might load, or a source it can't inspect. Unknown is
   shown as unknown.
3. Guess an agent fact. Unknown facts are labeled unknown.
4. Delete, rename, or modify anything it didn't create — unmanaged skills,
   unmanaged links, foreign Git hooks — except the explicit, confirmed adopt
   move to Skillmod's backups.
5. Edit downloaded skill content or make cache files writable.
6. Commit, push, stage, or switch branches. It may tell the user what to
   commit.
7. Edit the team's `.gitignore` (the user's own files go in
   `.git/info/exclude`).
8. Store "latest", a branch, or a short commit in a manifest.
9. Offer a one-click bypass for checksum mismatches or moved tags.
10. Roll back a written manifest because a sync failed.
11. Run network or file operations on the UI thread, or without a way to
    cancel.
12. Use color as the only signal, or show jargon ("projection", "overlay",
    "pseudo-version", "layer") as primary labels.
13. Resolve a name clash silently or rename a skill.
14. Change enabled agents silently.
15. Write the committed `skill.sum` (or `skill.mod`) during a sync it started
    on its own. Only an edit the user made, or `Trust and Record Checksum…`,
    writes those files.
16. Call a team change "shared" before it is committed. Say what to commit.
17. Let the user select a skill with any format problem for adding.
18. Present Skillmod's own merge rule as an agent's rule.
19. Put an adopt backup anywhere an agent reads (inside any skills folder in
    the agent table).
20. Record more than one source's checksum in one action. There is no
    "Trust All" (§9.5).
21. Ask for a password or passphrase, accept a new SSH host key, or connect
    past a changed SSH host key on the user's behalf (§9.6).
22. Put a link in `~/.claude/skills` under a name Claude Code reserves
    (`synced`, `anthropic-skills`), or treat `~/.claude/skills/synced` as a
    skill (§8.1, §5.5).
23. Replace or delete Git hook content Skillmod didn't write (§16.2).

---

## 18. Design decisions

Where this revision does not follow a review recommendation exactly, the
reason is recorded here (one line each).

1. **Scope control in a pinned footer, not moved to section 1.** Predicted
   clashes depend on the selected skills, so scope sits next to the button.
   The footer never scrolls, the button names the scope, and the default is
   now *Only me here*. Together these fix the hidden-default problem.
2. **Local-only URL for Team warns, with a required checkbox, instead of a hard
   block.** Shared drives and identical paths across machines are legitimate,
   so the user must confirm them explicitly rather than being refused.
3. **No on-disk undo history for untracked manifests.** The confirmations say
   Undo lasts until quit. This keeps user state small, and every removal can be
   redone with Add Skills.
4. **Issues still can't be dismissed (Q10).** Unfixable conditions (expected
   duplicates, symlink caveats) are kept out of the attention count instead,
   which removes the noise without hiding real problems.
5. **Labels are "Only me here" / "Me everywhere"**, not "This repo, only me" /
   "All my repos". They are short, differ at the first word, and "Me
   everywhere" works as a sidebar destination where "All my repos" reads like
   a list of repositories.
6. **Unmanaged collision in Add skills blocks that skill rather than warning.**
   Writing a manifest that is certain to fail sync breaks "fail before
   writing". `Manage It Instead…` is the way forward.
7. **"Leave it" in adopt is removed, not just reworded, when the folder is
   where Skillmod's link must go.** No outcome of leaving it is useful.
8. **Preview as a teammate and Add Source Without Skills are P1, not P0.** They
   are parity and confidence features. The P0 build already shows the
   not-committed state, which is the core risk.
9. **Committed `disable` is displayed but never created by the app** (Q16).
   Its semantics in the committed layer are unclear in design.md.
10. **The Skills tab shows on-disk truth, not the declaration.** The primary
    question is what the agent loads now, and pending changes are annotated.
11. **Pane sizes are one global layout, not per repository or per window.**
    Every workspace has the same panes, so switching repositories never moves
    a divider (§4.1.5).
12. **A pane squeezed by a small window keeps its saved width.** Only user
    actions change saved widths, so panes always return to where the user put
    them (§4.1.2).
13. **The inspector gives up space before the sidebar.** The sidebar is
    navigation; inspector detail is still readable in the slide-over. The 1100
    threshold (320 + 480 + 300) means the sidebar is never squeezed at 100%.
14. **The slide-over threshold ignores whether the sidebar is shown.** Hiding
    the sidebar shouldn't flip the inspector between docked and slide-over.
15. **Arrow keys on a divider never collapse a pane.** Collapsing is `⌃⌘S` /
    `⌘I`, so holding an arrow key can't make a pane disappear.
16. **Divider hit areas are 8 px, below §13.4's 24 px.** Keyboard and menu
    equivalents exist, and a wider area would steal clicks from rows and
    scrollbars.
17. **Sheets and the same-name comparison aren't resizable.** Sheets are
    dialogs with fixed widths; the comparison wraps and stacks instead. The
    review's file list and diff are the one split inside a sheet.
18. **The review diff sits below the file list, not beside it.** At 720 px,
    a side-by-side split would leave unified diffs too narrow to read.
19. **Pane widths scale up with larger text but not down with smaller text.**
    Scaling down would break the 480 px main-pane minimum.

Revision 4 — answers to the GUI engineer's open questions (20–25) and other
choices made for this build round:

20. **Diff views for Change Git URL and Trust are specified now, not
    deferred; adopt's is P1.** All three use the one §8.3 review component
    (`review_split`), so specifying them costs little. §8.8 and §9.5 are built
    this round (features 1 and 3), so item 86 stays Change Version only and new
    items 102 and 111 cover their reviews. §8.6 `Show Differences` isn't in
    this round; item 140 tracks it as P1.
21. **`⌘I` in an open slide-over closes it for now; it doesn't hide the
    inspector for later.** The slide-over is transient and opens on selection
    by design; hiding it for later at narrow widths would leave the user with
    no detail and surprise them when the window widens. The menu item reads
    `Close Inspector` while the slide-over is open, so the label is truthful.
    Confirms the engineer's reading of §4.1.1.
22. **The slide-over doesn't dim the main pane, and a press outside it closes
    it: accepted, with two refinements.** The list stays live so people can
    scan and pick rows: a press on a row selects it and keeps the slide-over
    open; any other press closes it and still does its normal job (never
    swallowed). A left border and shadow mark it as floating (§4.1.1).
23. **Visibly shrinking a squeezed pane saves the smaller width: intended.**
    The divider starts where the user sees it, and what they see at release
    is what is saved; any other rule makes the divider jump. A drag that
    doesn't move the divider saves nothing (§4.1.2).
24. **Pane toggles stay in a 36 px toolbar below the standard title bar.** It
    works the same on all three platforms and needs no custom window chrome.
    A transparent title bar on macOS is P2, after a check by eye on a real
    display (the build machine's screen was locked, so nobody has seen it).
25. **When a skill is selected and the inspector is hidden or closed, the
    inspector toggle shows an accent dot** and its tooltip names the skill.
    Nothing opens by itself: the user hid the inspector on purpose (§4.1).
26. **Team checksums are trusted one source at a time; no Trust All.** Each
    trust is a security decision about one URL and one commit. A bulk button
    would turn the review into a formality. The banner lists each source with
    its own button and moves focus to the next one, so several are still quick
    from the keyboard.
27. **Teammate preview reads `skill.mod` on disk, not the last commit**, and
    says when it includes uncommitted changes. That is what `--repo-only`
    reads, and the not-committed indicator already covers the gap (Q25).
28. **Settings is a separate, fixed-size, non-modal window with no Save
    button**, as platform settings windows are. Confirmations attach to it as
    sheets; deep links open the right tab.
29. **Accessibility: build the contract as data now; expose it later.** gpui
    0.2.2 has no accessibility API and no gpui-component release supports
    gpui 0.3.0. Depending on an unreleased gpui-component commit would put the
    whole app on a moving API for a feature that also needs live regions
    nobody has tried. Labels and announcements are produced and tested now,
    tooltips show the labels, and exposing them is the first task after the
    upgrade (§13.4).
30. **A skill hidden by an organization-managed skill isn't counted as
    attention.** The user can't change it; an info line and the row say what
    happened (§5.3.3). Same reasoning as decision 4.
31. **Expected duplicates follow the agent's rule.** Copilot uses one copy of
    the two Skillmod places, so "seen twice" would be wrong there; the info
    line has three forms (§5.3.1).
32. **Git never prompts, so authentication problems get a next step instead
    of a terminal.** Each kind says what happened in plain words and offers
    the exact command to run, with `Copy Command` (§9.6).

---

## 19. Acceptance checklist for engineering

This is the handoff contract. Each item is a UI behavior the app team must
demonstrate (manual script or automated UI test) before the build is accepted.
Items tagged (P1) may ship after the first usable build; all others are P0.
Copy in quotes must match §0's exactness rule.

**Navigation and layout**

1. On launch with saved state, the last selected workspace opens on the Skills
   tab with the last selected agent for that workspace.
2. Order on screen is header → Skills/Sources tabs → agent bar → summary →
   banners → toolbar → list. The agent bar is not rendered on the Sources tab.
3. Below 1100 px window width (at 100% text size) the inspector is a
   slide-over that closes with `Esc`.
4. Sidebar indicators follow §4.2 priority. A healthy repository shows no
   indicator. `⚠ {n}` counts the union across enabled agents and does not
   change when a different agent tab is selected.
5. Expected duplicates and symlink caveats never contribute to the sidebar
   `⚠`, the agent tab warning dot, or the attention banner.

**Summary and list truth**

6. With Claude Code and Codex enabled and a synced repository, the summary
   reads `{Agent} loads {n} skills in {repo}.` and `{n}` equals the sum of the
   groups' `loaded` counts.
7. After changing a team version in `skill.mod` outside the app and before
   sync completes (or with sync cancelled), the row reads `{old} in place ·
   {new} after sync`, the summary shows `{m} changes waiting for sync.`, and
   the count reflects the on-disk state.
8. A newly declared, not yet linked skill shows *Waiting for sync* (muted, not
   counted as attention).
9. A skill whose placement failed (e.g. an unmanaged folder at the link path)
   shows *Couldn't be placed · {reason}* in danger color and is counted in the
   attention banner, with `Manage with Skillmod…` and `Reveal in Finder` on its
   card.
10. With Cursor selected (symlink fact unreliable), the summary reads `Cursor
    should load …`, the §5.3.2 info line is shown naming the fact and its
    source, and every Skillmod-link row has the `· may not follow link` suffix.
11. *(Replaced by item 89 in revision 4: Copilot uses one of the two copies,
    so "seen twice" no longer applies to it.)*
12. Every non-Loaded row has a status icon and a status phrase in the right
    column; no status is shown by color alone.
13. Group headers show `{n} loaded` and ` · {m} not loaded` when applicable.
14. `Show skills not loaded` off hides Hidden, Replaced for you, Turned off,
    and Waiting for sync rows, but never Couldn't be placed or Waiting for your
    OK rows.

**Same-name handling**

15. An *Only me here* skill with the same name as a team skill makes the team
    row read `Replaced for you · your Only me here version is used`. The row is
    muted and not counted as attention. Its card contains no agent rule
    sentence, and no `Turn Off the Team One…` action is offered.
16. *(Replaced by item 90 in revision 4: the Claude Code rule sentence now
    includes organization-managed skills.)*
17. The comparison (§5.8.3) is shown when either same-name entry is selected,
    and the two rows are never merged.

**Not committed**

18. After any app edit that changes `skill.mod` or `skill.sum`, `● Not
    committed` appears in the header, on the Team group header, and on the
    Sources tab. It disappears within 2 s of the user committing both files in
    a terminal.
19. `Show Changes` displays a read-only diff of `skill.mod`/`skill.sum`
    against `HEAD` and never stages or commits anything.
20. Every toast for a team edit contains `commit skill.mod and skill.sum`. No
    toast or label says a team change is "shared" unless it is committed.
21. Changes to `skill.local.mod` never trigger the not-committed indicator.

**Add skills**

22. The footer (scope control + primary button) stays visible while the skill
    list scrolls.
23. First use in a repository defaults to *Only me here*. After the user picks
    *Team* and adds, reopening the sheet (also after an app restart) defaults
    to *Team* for that repository only.
24. The primary button reads `Add 1 Skill Only for Me Here` / `Add 1 Skill to
    Team` / `Add 1 Skill for Me Everywhere` according to the scope, and is
    disabled with 0 skills selected.
25. A skill with a missing description, an over-long description, or any name
    violation has a disabled checkbox. The row shows the first violation, and
    the tooltip lists all of them.
26. A downloaded skill whose folder name differs from its `name` is selectable
    and shows no format problem.
27. After a source is entered, `Saved as {identity} from {url}` is shown.
    `Edit` reveals both fields. A `file://` or path input requires a typed name
    before `Find Skills` is enabled.
28. Typing a URL whose identity is already declared with a different URL
    shows the blocking message with `Change Git URL…` and `Edit Name`.
29. Team + `file://`/path source shows the warning, and the primary button
    stays disabled until the checkbox is checked or the scope changes.
30. When the scan hits its limit, `Stopped after {n} folders; some skills may
    be missing.` is shown with `Add by Folder Path…`.
31. `Add by Folder Path…` validates the directory with core. A valid directory
    adds a selected row; an invalid one shows the §5.8.2 or path error copy.
32. A selected skill whose name matches an unmanaged folder at a target link
    path shows the unmanaged-folder line. That skill blocks the primary button,
    and `Manage It Instead…` opens §8.6 prefilled.
33. With a local folder in use for the source, section 2 reads `Scanning your
    local folder {path} (used instead of {version})`. A skill that exists only
    in that folder is listed, can't be checked under *Team*, and can be checked
    under *Only me here*.
34. (P1) `Add Source Without Skills` writes only the source declaration and
    shows the §8.1 toast.

**Checksums and sync**

35. A fresh clone whose `skill.sum` lacks an entry for a team source: the
    automatic sync places all other skills. The affected skills show *Waiting
    for your OK*, the §9.5 banner appears, and `skill.sum` is byte-identical
    before and after.
36. `Trust and Record Checksum…` shows the source, version, URL, and the
    `skill.sum` line. It writes only after confirmation and shows the
    not-committed indicator afterwards.
37. One unreachable source (auth failure) leaves the other sources' skills
    placed. Its skills show *Couldn't be placed*, the banner lists them, and
    the long reason contains `ask whoever added it to skill.mod` (§9.6;
    wording revised in revision 4).
38. Checksum mismatch and moved-tag errors offer `Change Version…`, `Verify…`,
    and `Copy Details`, and no override.
39. `Cancel` during a sync leaves the manifest written and the state *Needs
    sync*. Rows show what is on disk.
40. Every sync control has the tooltip `Put skills in place on this computer.
    Doesn't commit, push, or pull.`

**Verify**

41. `Verify Skills` is reachable from the Repository menu, `⇧⌘V`, the command
    palette, the Sources tab, and the Activity popover. It modifies no file (no
    file's modification time changes).
42. The results sheet lists the five checks in order with ✓/⚠/✕ and counts.
    `Sync to Repair` appears only when all failures are link-related.

**Adopt**

43. The backup path shown in the sheet is under Skillmod's state directory and
    matches the toast and the Activity entry. After adopting, no agent's view
    shows the backup.
44. For an unmanaged folder at a path where Skillmod will place a link, the
    sheet offers no "Leave it" option.
45. For an unmanaged folder elsewhere, "Leave it" names the agents that will
    see two skills.
46. For a Git-tracked folder, the committed-folder warning is shown, *Who*
    defaults to *Team*, and *Files* lists the move as `(committed: shows as
    deleted)`.
47. Undo after adopt restores the manifests and moves the folder back. If the
    original path is occupied, nothing is moved and the backup path is shown.

**Local folders and authoring**

48. A team skill redirected in `skill.local.mod` shows `✎ Your local folder
    {path} (only you)`, and the inspector shows `For you only. The team uses
    {version}.`
49. Saving a `SKILL.md` in a local folder updates the row's description,
    startup cost, and format problems within 1 s.
50. Changing `name` in a local-folder `SKILL.md` shows *Waiting for sync ·
    Name changed to "{new}"* and triggers a sync that renames the link.
51. `Stop Using Local Folder…` offers `Go back to {pinned}` and, when newer
    exists, `Switch to {newest}`. A skill missing from the chosen version blocks
    the confirmation.
52. F19 can be completed end to end without leaving the app except to edit
    files and run `git tag`.

**Actions and copy**

53. On any agent tab, `Turn Off for Me Here` removes the skill from every
    enabled agent's view in that repository. The toast reads `Turned off review
    for you in this repository (all your agents). Your team still has it.`
54. The inspector footer always shows `Actions apply to all your agents in this
    repository.` (or `…in every repository.` in *Me everywhere*).
55. Downloaded copies offer `View SKILL.md (Read-Only)`, never `Open
    SKILL.md`, and the inspector offers `Use a Local Folder to Edit…`.
56. Found-in-folder inspectors show the "Skillmod can't turn this off…"
    sentence and no Turn Off action.
57. Remove confirmations for `skill.local.mod` and user files include the
    "Undo is available only until you quit Skillmod" sentence.
58. No primary label, button, group header, or toast contains "personal",
    "everywhere skills", "layer", "projection", "overlay", "mapping",
    "pseudo-version", or "Not in place yet". Check with a string-table grep.
59. `Move to Only Me Here…` and `Turn Off for Me Here` show their two-line
    descriptions in every menu.

**Sources tab**

60. Each card shows `{identity} · from {url}`. `⋯` includes `Change Git URL…`.
61. Change Git URL lists versions from the new URL, shows the §8.3-style
    review, and blocks with the binding-conflict copy when core reports the
    version is cached from another URL.
62. Commit pins with a stable tag available show `↑ {version} (first
    tagged)`.
63. Every `disable` entry appears under *Turned off* with the §6.3 copy. A
    leftover local disable has a working `Remove`.

**First run and onboarding**

64. First launch step 2 says `Choose a project you work in (a Git
    repository)` and lists the exact folders Skillmod will write for the
    chosen agents.
65. `skillmod app <path>` on first launch skips step 2 and adds `<path>`, and
    the first-add note appears under the header.

**Robustness (unchanged from revision 1, still required)**

66. An external edit to any manifest while a sheet is open disables the
    primary button and shows the reload strip. A write never overwrites an
    external change (§8.7).
67. Every network or file operation runs off the UI thread and has a working
    `Cancel`. The UI stays responsive (no frame over 100 ms) during a sync of
    10 sources.
68. All flows in §10 can be completed with the keyboard only, focus is always
    visible, and destructive confirmations open with focus on `Cancel`.
69. Text scaling to 150% leaves no clipped text; truncated text has a tooltip.
70. Settings → Storage shows the cache, config, and state paths with `Copy`
    and `Reveal`, and `Set by {VARIABLE}` when overridden.
71. (P1) `Preview as a Teammate` shows only committed skills and Git-tracked
    found folders, is read-only, and exits with `Esc`.

**Resizable panes (§4.1.1–§4.1.5)**

72. The sidebar, inspector, and slide-over dividers each show a 1 px line with
    an 8 px hit area centered on it. The `↔` cursor appears on entering the hit
    area and stays for the whole drag. The line turns 2 px `border.control`
    after 150 ms of hover and `accent` while dragging. No scrollbar sits under
    a hit area.
73. Dragging resizes live and stops at the limits: sidebar 180–320, inspector
    300–480. A press without movement changes nothing. Releasing within 6 px of
    the default lands exactly on the default.
74. At window widths 900, 1099, 1100, 1280, and 1920, and with every
    combination of saved widths (sidebar 180/320, inspector 300/480, each shown
    and hidden), the main pane is never narrower than 480 and a shown
    sidebar's width equals its saved width (100% text size).
75. Narrowing the window shrinks the main pane first, then the docked inspector
    down to 300. At 1099 the inspector becomes the slide-over, instantly. Widening
    again restores every pane to exactly its saved width; the saved values in
    user state don't change while the window is resized.
76. With the main pane at 480 and the inspector docked, dragging the sidebar
    wider narrows the inspector (not below 300), and dragging the inspector
    wider stops without changing the sidebar.
77. Dragging the sidebar more than 60 px past its minimum collapses it during
    the drag; dragging back brings it back at 180. Releasing while collapsed
    keeps it collapsed, and `⌃⌘S` then restores the width it had before the
    drag. The same works for the inspector (hides below 240, restored with
    `⌘I`) and for the slide-over (closes, like `Esc`).
78. A collapsed sidebar comes back with `⌃⌘S`, the toolbar button, View →
    `Show Sidebar`, and the command palette. A hidden inspector comes back with
    `⌘I`, the toolbar button, View → `Show Inspector`, the command palette,
    and `Space` on a selected row. Selecting a skill doesn't re-show a hidden
    docked inspector.
79. Double-clicking a divider, or pressing `Enter` on a focused one, resets it
    to its default. `Esc` during a drag returns the divider to where the drag
    started. `Reset Layout` resets every divider and shows the sidebar and the
    inspector.
80. Each divider is reached with `Tab` at the §13.3 position and shows the
    focus line and grip. `←`/`→` move it 8 px, `⇧` + arrow 32 px, `Home`/`End`
    go to the minimum/maximum, and arrow keys never collapse a pane. Hidden
    panes and their dividers are skipped by `Tab`.
81. After quitting and relaunching, the sidebar and inspector widths, their
    shown/hidden state, and the review proportion are as the user left them.
    They are the same in two different repositories, in *Me everywhere*, and
    after switching to Sources and back.
82. Resizing, hiding, and resetting panes changes no file in any repository
    and no `skill.mod`, `skill.sum`, or `settings.toml` (no modification time
    changes); layout is stored only in user state.
83. Saved widths that don't fit: set sidebar 320 and inspector 480 at 1600 px
    wide, quit, relaunch at 900 px. The panes are squeezed per §4.1.2 without a
    message, and widening the window brings back 320 and 480. A saved width
    outside its range is clamped when read; an unreadable layout falls back to
    the defaults without an error.
84. The slide-over inspector resizes from its left edge within 300–480, uses
    the same saved width as the docked inspector, and never covers the sidebar.
85. At 150% text size: the threshold is 1650; at a 900 px window a shown
    sidebar is 270 and the main pane 630, and no text is clipped.
    Returning to 100% restores the saved 100% widths.
86. In Change version (§8.3), opening a file's diff shows the review divider
    (Change Git URL and Trust: items 102 and 111; adopt: item 140, P1): diff pane 60% by default, file list ≥ 96,
    diff pane ≥ 160, `↕` cursor, keyboard and double-click as above. The
    proportion holds when the window height changes and is the same in the
    next review and after a restart.
87. The same-name comparison has no divider. At inspector width 480 its value
    columns are equal; at 300 with 150% text it stacks one block per skill
    with nothing clipped.
88. Each divider's label (`Resize sidebar`), value, and range, the value
    announcement once after keyboard resizing, and `Sidebar hidden` /
    `Inspector shown` are produced as data and unit-tested (§13.5). Exposing
    them to screen readers is deferred with the rest of §13.4 (item 128), and
    the README lists the gap.

**Revision 4 — agent facts (design.md §Agents, re-verified 2026-12-09)**

89. With Claude Code and Codex enabled (links in `.claude/skills` and
    `.agents/skills`), GitHub Copilot's view shows exactly one §5.3.1 info line
    in the "uses one" form naming `.agents/skills`, and its affected rows end
    with ` · also in .claude/skills (expected)`. Cursor's view shows the
    "unknown" form with ` · in two folders (expected)`. Neither counts toward
    the attention banner, the agent tab dot, or the sidebar `⚠`.
90. A *Me everywhere* skill with the same name as a team skill, for Claude
    Code, shows the team row as *Hidden* with the rule sentence `Claude Code
    uses your organization's skills first, then the ones in your home folder
    (~/.claude/skills), then this repository's.` and an `ⓘ` with source and
    date.
91. A readable organization-managed Claude Code skill is listed under *Found
    in folders* as `Managed by your organization · {dir}`, offers only `View
    SKILL.md (Read-Only)` and `Reveal in Finder`, and, when it shares a name
    with a team or *Me everywhere* skill, that row reads `Hidden · Claude Code
    uses the one your organization manages` in muted color. Such rows aren't
    counted as attention, and the §5.3.3 info line names them. An unreadable
    managed folder is a *Can't be inspected* place.
92. The same skill name in `.claude/skills` and `packages/api/.claude/skills`
    shows, for Claude Code and for Codex (with `.agents/skills`), both rows as
    loaded with `Also in {other dir} · {Agent} loads both`, counted as
    attention, with the nested-folder rule sentence and the comparison.
93. A skill named `synced` or `anthropic-skills` in `.claude/skills` reads
    `Not loaded · Claude Code reserves the name "{name}"` in Claude Code's
    view (counted as attention) and loads normally in Codex's view.
    `~/.claude/skills/synced` never appears as a skill; Claude Code's *Can't be
    inspected* group lists `Synced from your Claude account` and `MCP servers`
    with the §5.5 secondary text, and neither is counted in the summary.
94. In Add skills, selecting a skill named `synced` shows the reserved-name
    warning for *Team* and *Only me here* (button stays enabled) and blocks it
    for *Me everywhere* when Claude Code is enabled.
95. With GitHub Copilot selected, a team skill also present in
    `.github/skills` as an unmanaged copy shows the team row *Hidden* with the
    Copilot rule sentence (`… .github/skills, then .agents/skills, then
    .claude/skills. Other Copilot surfaces may differ.`). A Cursor
    nested-folder entry ends with ` · only for files in {folder}`.
96. Settings → Agents lists Cursor reading `.codex/skills` and Copilot's
    project folders in the order `.github/skills, .agents/skills,
    .claude/skills`; the facts panels show the §16.3 fact lines for reserved
    names, nested folders, and subfolder search.

**Revision 4 — Git access errors (§9.6)**

97. With core returning each §9.6 kind (test doubles are fine), Add skills
    shows that kind's inline text and next-step buttons under the source
    field. *Repository not found* (`No repository at {url}.`, `Edit URL`) and
    *can't reach host* (`Can't reach {host}.`, `Try Again`) are different
    strings with different buttons.
98. Using an SSH URL with no key loaded in ssh-agent (and, separately, a host
    not in `known_hosts`): the operation fails within the normal timeout with
    no terminal prompt, dialog, or hang, and shows `Your SSH key isn't
    loaded.` (`Copy Command` copies `ssh-add`) or `{host} isn't a known SSH
    host yet.` (`Copy Command` copies `ssh -T git@{host}`). An HTTPS source
    with no saved sign-in shows `{host} needs you to sign in.` and never opens
    a password prompt.
99. In a sync, a team source failing with *repository not found*, *sign-in
    refused*, or *SSH key refused* shows the long form ending `If you think you
    should have access, ask whoever added it to skill.mod. Affected skills:
    {names}.` *SSH host key changed* uses danger styling with `Copy Details`
    only. On the Sources tab, a failed update check shows `Can't check for
    updates: {short reason}` under that card and the toast counts it.
100. The string table no longer contains `Git asked for credentials` or `Git
    couldn't sign in to`; every Git failure string comes from §9.6.

**Change Git URL (§8.8)**

101. `Change Git URL…` is reachable from the source card's `⋯`, the
    inspector's `Change…` link, the §8.1 different-URL block, the *repository
    not found* next step, and the command palette. The sheet opens with focus
    in `New URL`; the current URL gives `That's the current URL.`; `Enter`
    runs `Find Versions`, and the version picker lists versions from the new
    URL with `Latest` chosen.
102. Its review uses the review component: the header reads `{current short}
    {version} → {new short} {version}`, opening a file shows the review
    divider with the same saved proportion as Change Version, and identical
    content reads `Same files as now. Only where Skillmod downloads it from
    changes.`
103. Applying for *Team* rewrites the `repo` line in `skill.mod`, replaces the
    old checksum line in `skill.sum` (the file summary shows both), shows the
    Team toast with `Show Changes` and `Undo`, and the not-committed
    indicator. *Only me here* writes only `skill.local.mod` and
    `skill.local.sum`; `skill.mod` and `skill.sum` are byte-identical after.
    The primary button reads `Switch Team to {new short} {version}` / `Use
    {new short} {version} Only for Me Here`.
104. When the chosen version is cached from the old URL, the binding-conflict
    block appears (with the "only moved" sentence when it is the current
    version) and `Add as Separate Source…` opens §8.1 with the URL prefilled
    and `Name in skill.mod` open.
105. `Undo` restores the previous `repo` and checksum lines byte for byte.
    Offline, `Find Versions` is disabled with the §8.8 note. A Git failure
    shows the §9.6 inline text under `New URL`. `Esc` closes the sheet and
    writes nothing.

**Preview as a teammate (§5.4.1, P1)**

106. `Preview as a Teammate` is reachable from the scope menu, `⌥⌘P`, the View
    menu, and the palette; it's disabled in *Me everywhere* with the §5.4.1
    tooltip. The banner reads `Previewing what a teammate's {Agent} sees after
    cloning {repo} and syncing. …` and adds the uncommitted line when §4.5
    applies.
107. The preview omits *Only me here* and *Me everywhere* skills, untracked
    folders, and user-level folders; a team skill that is turned off or
    replaced for you shows as a teammate would get it; a team source missing
    from `skill.sum` shows *Waiting for your OK*. The summary reads `A
    teammate's {Agent} would load {n} skills in {repo}.`
108. In the preview no `⋯`, `Add Skills`, or fix button is shown, and the
    inspector ends with `Actions are off while you preview. [Stop Preview]`.
    Agent tab counts change; sidebar indicators don't. `Esc`, `⌥⌘P`, switching
    to Sources, and switching workspace all stop it. Previewing changes no
    file in the repository and no link (no modification times change).

**Trusting team checksums one source at a time (§9.5)**

109. With two team sources missing from `skill.sum`, the banner shows one line
    per source, each with its own `Trust…`. No `Trust All` exists in the
    banner, menus, or palette (string-table check). Trusting the first writes
    exactly one line to `skill.sum`; the second stays *Waiting for your OK*;
    focus moves to the second line's `Trust…`.
110. The sheet downloads before showing details (`Downloading {source}
    {version} to check it…`, cancellable), then shows the URL, commit, tag
    date, skills, and the exact `skill.sum` line. The primary button is
    disabled until the download and review finish, never has initial focus,
    and pressing `Enter` on the review list doesn't confirm.
111. Its review compares with the version in `HEAD`'s `skill.sum` when one
    exists, and otherwise lists the new source's files as `New`, with the
    "new to skill.mod" sentence. Opening a file shows the review divider with
    the shared proportion.
112. `Undo` after trusting removes exactly that line and the skills return to
    *Waiting for your OK*. If the checksum arrives through `git pull` while the
    sheet is open, it shows the "Nothing to do" message and writes nothing.

**Offline and partial-failure banners (§9.1)**

113. *Sync failed*, *Sync partly failed*, and *Offline* appear in the
    workspace slot (below the header, above the tabs) on both tabs and in *Me
    everywhere*, in that order; the Skills slot holds preview, manifest error,
    checksums, and agent facts in that order.
114. With two sources failing for different reasons, *Sync partly failed*
    shows one line per source with its §9.6 short reason, skill names, and its
    next-step button; with four sources it shows three and `and 1 more
    sources · Details…`. `Show Affected Skills` filters to them; `Retry` reads
    `Retrying…` while running; the banner goes away after the next successful
    sync. *Waiting for your OK* skills are never in it.
115. With core reporting offline: the one-line offline banner shows with no
    buttons and can't be dismissed; a skill whose version isn't downloaded
    shows `Waiting for sync · needs a connection to download` (muted, not
    attention) and no *Sync partly failed* banner appears for it; the header
    reads `Offline — {k} skills wait for a connection`; `Check for Updates`
    is disabled with `You're offline.`
116. When the connection returns, the offline banner disappears, waiting
    workspaces sync again without the user acting (with `skill.sum`
    byte-identical), and the toast reads `You're back online. Syncing {n}
    repositories that were waiting.` One unreachable host while others work
    never shows the offline banner.

**Git hooks toggle (§16.2)**

117. Checking `Sync after git checkout and git pull` installs Skillmod's lines
    in `post-checkout` and `post-merge` and shows `Installed in {hooks dir}:
    post-checkout, post-merge.` Unchecking removes only those lines: a hook
    that had other content before is byte-identical to its original after on
    then off.
118. A hook with Skillmod's lines in only one file shows the mixed state and
    `Repair`; a repository with `core.hooksPath` that core can't install into
    shows the warning instead of claiming success; a failure shows `Couldn't
    change the Git hooks: {reason}` with `Try Again`.
119. The Repository menu's checkable `Sync After Git Checkout and Pull` and
    the palette actions toggle the current repository and show the §16.2
    toasts. The toggle isn't on the `⌘Z` stack. `Stop Watching…` mentions
    installed hooks.

**Settings window (§16)**

120. `⌘,` opens Settings as a separate OS window (listed in the Window menu,
    reachable with the platform's cycle-windows shortcut); the main window isn't dimmed and still takes input.
    A second `⌘,` brings the same window forward; there is never a second
    Settings window and no overlay remains in the main window.
121. `Agent Settings…` opens the Agents tab, `Repository Settings…` opens
    Repositories with that row selected and visible, the agent-facts
    `Details` opens that agent's facts, and `Clean Up Downloads…` opens
    Storage with the dry run running.
122. The window is 680 × 560 and can't be resized; it reopens at its last
    position and tab after a restart. `⌘W` closes it, `Esc` doesn't, `⌘1`…`⌘4`
    and `⌃Tab` switch tabs, and workspace shortcuts (e.g. `⌘R`) are disabled
    while it is the key window.
123. Enabling an agent shows the F15 confirmation as a sheet on the Settings
    window. Editing `settings.toml` outside the app while it is open shows the
    §16.1 strip; a failed save shows `Couldn't save settings: {reason}` with
    `Try Again`.

**Accessibility (§13.4–§13.5)**

124. Unit tests check the §13.5 label for a skill row (`notes, hidden, Claude
    Code uses the one from Me everywhere, Team, acme/tools v1.2.0`), an agent
    tab, a group header, a version option, the hooks checkbox, and every
    icon-only button, against the exact strings.
125. Unit tests check that each §13.5 event queues its exact announcement,
    that same-kind announcements within 300 ms replace each other, and that a
    successful automatic sync queues nothing.
126. Every icon-only control shows a tooltip equal to its §13.5 label plus its
    shortcut, on hover and after 500 ms of keyboard focus.
127. The app's README lists what isn't exposed to screen readers (roles,
    names, values and states, spoken announcements, the dividers' separator
    role) and says it is blocked on a gpui-component release built on gpui
    0.3.0.
128. *(Deferred until the app runs on a GPUI with an accessibility API; not
    part of this round.)* With VoiceOver, Narrator, and Orca, every §13.5
    element is reachable with its role, label, and state, and the §13.5
    announcements are spoken.

**Version picker and Change version (§8.2–§8.3)**

129. The picker shows `Latest` first with its resolution text; *Stable* newest
    first, 5 rows plus `Show {n} more`; *Pre-releases* collapsed with a count
    (expanded when the pin is a pre-release, there's no stable tag, or a
    search matches); *Other tags* collapsed, each row `saved as commit {short}
    · {date}`; `Pin a specific commit…` last. Chips: `current`, `Major`,
    `Pre-release`; downloaded versions show the download icon.
130. Searching `1.3` finds `v1.3.0`; matches inside collapsed sections show;
    a 7–64 character hex string offers `Pin commit {text}…`; no match reads `No
    tag matches "{query}".`; typing `main` shows the branch explanation and no
    way to pin the branch.
131. Keyboard: `Space`, `Enter`, or `⌥↓` opens; arrows skip section headers;
    `Enter` chooses; `Esc` clears the search, then closes without changing the
    choice; `Home` / `End` go to `Latest` / `Pin a specific commit…`.
132. Pin a specific commit: 39 characters shows the short-ID message; `xyz…`
    shows the hex message; a valid 40- or 64-character ID shows the subject,
    date, and author; when `v1.2.0` points to it, `Use v1.2.0` is offered; an
    unknown ID and a server that refuses fetch by ID show their §8.2.1 copy.
133. Choosing a pre-release, an other tag, or a commit shows its helper line
    and §8.3 warning; the button reads `Switch Team to commit 3f2a1c9` for a
    commit; the *Currently* line of a commit pin reads `Currently commit
    3f2a1c9 · {date} (Team)`; choosing the current version disables the
    button with `That's the current version.`; `⌘Enter` applies.
134. Version lookup states: skeleton rows, then `Still looking up versions of
    {source}…` after 10 s; a source with no tags offers only `Latest` and `Pin
    a specific commit…`; offline lists only `DOWNLOADED ON THIS COMPUTER`; a
    failed lookup shows its §9.6 text and still offers downloaded versions.

**Layout decisions (§18, decisions 21–25)**

135. With the slide-over open, `⌘I` closes it, and the View menu item read
    `Close Inspector` before the press; the next selected skill opens it again.
    With the inspector hidden for later and the window below 1100, selecting a
    skill doesn't open the slide-over; `⌘I` opens it and clears hidden.
136. The slide-over doesn't dim the main pane and has a left border and
    shadow. A press on an uncovered row selects it and keeps it open; one
    press in the filter field closes it **and** focuses the field; scrolling
    the list doesn't close it.
137. With the inspector saved at 480 and shown squeezed at 340, dragging its
    divider to 320 and releasing saves 320, and widening the window brings it
    back to 320, not 480. A drag that can't move the divider saves nothing.
138. The 36 px toolbar below the title bar holds the sidebar toggle,
    `Activity`, the search field, and the inspector toggle, in that order,
    with the §4.1 tooltips; `Tab` order follows §13.3.
139. With a skill selected and the inspector hidden (or the slide-over
    closed), the inspector toggle shows the accent dot and the tooltip `Show
    Inspector for "{name}" (⌘I)`; the dot disappears when the inspector shows
    or the selection clears, and nothing opens by itself.
140. (P1) Manage with Skillmod's `Show Differences` uses the review component,
    with the review divider and the shared proportion (decision 20).

# Implementation status

Stages follow [FerroIDE_plan.md](FerroIDE_plan.md) §8. This file records what
each finished stage delivered, how its Definition of Done was checked, and
what deviated from the plan.

## Stage 0 — Foundations and technology spike

| Plan item | Delivered |
|---|---|
| Repository, Cargo workspace, `rust-toolchain.toml`, `deny.toml` | ✔ Rust 1.99, edition 2024, resolver 3; licenses and RustSec audit in `deny.toml` |
| Issue/PR templates, commit convention | ✔ `.github/ISSUE_TEMPLATE`, PR template, Conventional Commits in `CONTRIBUTING.md` |
| CI: Linux x64, Windows x64, macOS arm64 + x64; clippy, rustfmt, nextest, cargo-deny | ✔ `.github/workflows/ci.yml` (macOS x64 and spikes run nightly); not yet run on GitHub |
| Spike: window + dock with three panels | ✔ `spike_dock` |
| Spike: list with 1 M items | ✔ `spike_list` |
| Spike: GPUI Kit code editor with a 100k-line file | ✔ `spike_editor` |
| Measurements: startup, RAM, FPS, typing latency | ✔ `cargo xtask spike` → `docs/reports/spike-<os>-<arch>.json`; results below |
| Rendering test matrix (old Intel HD, NVIDIA, X11/Wayland, RDP, VM) | ✘ needs that hardware; see "Open items" |
| ADR-001…005 | ✔ [docs/adr](adr/) |

**Definition of Done — spike report and go/no-go:** see
[reports/stage0-spike.md](reports/stage0-spike.md) and
[ADR-001](adr/ADR-001-gui-framework.md): **go**, conditional on the Linux and
weak-hardware runs listed there.

## Stage 1 — GUI skeleton in the style of IntelliJ New UI

Everything runs on the mock services in `ferro_services` (synthetic data,
simulated latency and failures).

| Plan item | Delivered |
|---|---|
| Window: own title bar, one window = one project, many windows | ✔ GPUI Kit `TitleBar` (client-side on Linux, native buttons on Windows/macOS); New Window / Open open more windows |
| Main toolbar: project widget, VCS branch widget, run configuration selector with Run/Debug/Stop, search, settings | ✔ all dropdowns live on mocks (branch checkout, run lifecycle) |
| Tool-window stripes left/right; dock with dragging, pinning, modes; layout memory | ✔ stripes, drag between docks, resize, zoom (maximize), hide all; layout saved per project and restored. Partial: see deviations |
| Editor area: tabs (pinning, limit, group closing), horizontal/vertical splits, dragging tabs between splits | ✔ |
| Status bar: cursor, encoding, line separator, indentation, language, branch, LSP status, memory, background progress | ✔ cursor and memory are real; the rest mock |
| Action system and keymap: registry with ids, IntelliJ default keymap, Find Action | ✔ 48 actions; IntelliJ and VS Code presets for Windows/Linux and macOS, switchable at runtime |
| Themes: Ferro Dark, Ferro Light, High Contrast; semantic tokens; switch without restart; UI and font scaling | ✔ |
| Welcome screen: recent projects, New / Open / Get from VCS | ✔ with filtering |
| Menus: native on macOS, in-window on Windows/Linux, hamburger in compact mode | ✔ |
| i18n: Fluent, Polish and English from the first screen | ✔ catalogs checked for parity by a test |
| `ferro_storybook` | ✔ `cargo run -p ferro_storybook`, incl. slow/failing services |

**Definition of Done:**

| Criterion | How it is checked | Result |
|---|---|---|
| Complete window layout on three systems | Built and run on Windows 11 here; Linux/macOS via CI matrix | Windows ✔; Linux/macOS pending first CI run |
| Theme switch < 50 ms | `every_theme_switch_fits_the_50ms_budget` test; logged at startup | ✔ (≈0.1 ms measured in the app) |
| No frame drops while dragging panels on the weak profile | `spike_dock` resizes a dock every frame | see spike report; weak-profile run pending |
| Headless UI tests for dock and tabs | `crates/ferro_workspace/src/tests.rs` (11 tests) | ✔ |

### Deviations from the plan

- **Dock modes.** GPUI Kit's dock supports docked panels, dragging between
  docks and zoom. *Floating* and *separate window* tool-window modes are not
  available in GPUI Kit 0.9 and are deferred; "overlay" is approximated by
  zoom (Maximize Tool Window).
- **Collapsed bottom dock** keeps a 29 px strip of tab names
  (`gpui_base::dock::CLOSED_BOTTOM_STRIP`, structural in GPUI Kit). It is
  usable but duplicates the stripe buttons; a custom dock renderer can remove
  it later.
- **Search Everywhere (Shift Shift)** is Stage 2; in Stage 1 the toolbar
  search button and the `SearchEverywhere` action open Find Action. GPUI key
  bindings do not support a modifier-only double tap, so Shift Shift needs a
  custom key-event handler in Stage 2.
- **Settings** opens a quick-settings dialog (theme, language, keymap, UI
  size, compact mode); the full Settings window is Stage 2.
- **Window state storage** is a JSON file per project instead of SQLite
  (moves to SQLite in Stage 4, per ADR-003).
- **Extra crates** not named in the plan: `ferro_i18n` (Fluent, GUI-free)
  and `ferro_keymap` also hosts the action catalog.

### Open items

- Run the spikes on Linux (X11 and Wayland), macOS, an RDP session, a VM and
  the reference weak laptop; fill in [stage0-spike.md](reports/stage0-spike.md).
- First CI run on GitHub (no remote is configured yet).
- `conduct@ferroide.dev` in `CODE_OF_CONDUCT.md` is a placeholder address.

## Stage 2 — IDE components on mocks (milestone M1 "UI Preview")

Every view runs on the mock services in `ferro_services`. Stage 2 added the
`LanguageService`, `SearchService`, `DebugService` and `TerminalService`
contracts and extended the project, VCS, run and status services. The mocks
are deterministic and support simulated latency, failures and a synthetic
1,000,000-file project tree.

| Plan item | Delivered |
|---|---|
| Project tool window: virtual tree (1M nodes), file icons, context menu, drag & drop, Select Opened File, speed search | ✔ `panels/project.rs`; incremental row model, keyboard navigation, VCS status colors, inline rename / new directory |
| Editor view layer: highlighting, gutter (VCS markers, breakpoints, ▶ at `main` and tests), breadcrumbs, sticky lines, inlay hints, diagnostics, completion, Quick Documentation, Parameter Info, Quick Fix | ✔ `editor/` on GPUI Kit's editor; inlay hints partial (see deviations) |
| Quick Open / Command Palette with prefixes (none, `>`, `@`, `#`, `:`, `%`), recent first, preview | ✔ `quick_open.rs`; Shift Shift opens it in the JetBrains scheme |
| Settings window: categories, search, field editors, Apply / Reset, raw `settings.toml` | ✔ `settings_window.rs` (draft with Apply / Reset / OK / Cancel) |
| Keymap page: scheme selector (VS Code default, JetBrains, Zed, Sublime Text, Emacs), Vim mode toggle, binding table, search by name or keys, edit / reset, conflicts, user overrides, macOS variants | ✔ `keymap_page.rs`, `ferro_keymap` (schemes, `keymap.toml` overrides, conflict detection); Stage 1 `keymap = "intellij"` settings still load |
| Tool windows: Problems, Terminal (static), Run and Debug (console, test tree, variables, call stack), Commit, Git Log (graph), Structure, TODO, Notifications, Services | ✔ `panels/`, `vcs/` |
| Diff viewer (side-by-side and unified) and 3-way merge | ✔ `vcs/diff_view.rs` (GPUI Kit diff), `vcs/merge_view.rs` + `vcs/merge_model.rs` |
| Dialogs: Rename with preview, Find in Files with preview, New File, Run Configuration editor, Clone Repository | ✔ `dialogs/`, `find_in_files.rs` |
| Accessibility: keyboard navigation, labels, contrast | Partial: every new view is keyboard-navigable with accessible labels; no AccessKit audit or contrast check yet |

**Definition of Done (M1):**

| Criterion | How it is checked | Result |
|---|---|---|
| Complete, clickable IDE on mocks | Every view above is reachable from menus, the Command Palette and shortcuts | ✔ (Windows 11) |
| Headless UI tests for key interactions | `ferro_workspace` has 114 tests (`tests*.rs`); 188 across the workspace | ✔ |
| Every view fits the frame budget with 10× data | Performance tests per area, debug build: project tree with 1.14M rows (render of a visible range 0.55 ms), 460-commit log (graph layout 0.9 ms), 50k-line file (per-frame editor overlays ~9 µs), 880-row keymap table (3.5 ms per 6 filter passes), 20k diagnostics, 1,000 Quick Open results (3–6 ms) | ✔ for UI-thread work; release-build and weak-hardware runs pending |

### Deviations from the plan

- **Inlay hints** are drawn at the end of the line: GPUI Kit's editor cannot
  insert virtual text. True inline hints need `ferro_editor` (Stage 3).
  Overlays (glyph margin, sticky lines, hints) assume one display row per
  line and can drift with soft wrap or folds.
- **Writes to files** that are not open in an editor (Rename, Replace in
  Files) are previewed only; the mock project service has no file writing
  until Stage 4. Merge results are stored in the VCS mock.
- **Terminal** is display-only (Stage 8), **debugger stepping** only reports
  "not available" (Stage 10), **Vim mode** is a stored setting whose modal
  layer arrives with the editor core (Stage 3).
- **Search Everywhere over 1M files** takes ~12 s in a debug build in the
  fuzzy matcher; the 10× test is `#[ignore]` and meant for
  `cargo test --release -- --ignored million`. Real indexing is Stage 7.
- **Clone** shows a spinner, not progress (the mock sends no progress
  events); the welcome onboarding card is always shown (no first-run flag).
- **Translations** are split per area: `assets/locales/<lang>/{ferro,editor,search,panels,vcs,settings,dialogs}.ftl`.

### Open items

- Release-build and weak-profile measurements of the Stage 2 views.
- AccessKit roles and a contrast check of the three themes.
- Real implementations behind the same contracts from Stage 3 onward.

## Zed window layout (plan §8, Stage 1 v1.1)

The window now follows the Zed layout the plan describes for Stage 1,
replacing the IntelliJ New UI chrome built in Stage 1. The Stage 1 section
above describes the earlier layout.

| Plan item | Status |
|---|---|
| Slim single-row title bar: app menu (hamburger on Windows/Linux, native on macOS), project picker, branch picker; run configuration with Run/Debug/Stop, notification bell (unread dot), settings menu | ✔ `chrome.rs`; the in-window menu bar and the main-toolbar search icon are gone |
| Three docks, no tool-window stripes: left — Project, Commit, Git, Structure, Database; bottom — Terminal, Run, Debug, Problems, TODO, Build, Services; right — Notifications | ✔ `ToolWindowKind::default_placement` |
| Status bar = panel switcher: left-dock toggles, diagnostics counter (opens Problems), background task; cursor, indent, encoding, line separator, language, LSP, memory; bottom- and right-dock toggles | ✔ highlighted while the panel is visible |
| Moving a panel to another dock (right-click a toggle → Dock Left / Bottom / Right), remembered per project | ✔ `Workspace::move_tool_window`; layout version bumped to 2, so layouts saved by the old UI are discarded once |
| Pane tab bar: Back / Forward, `+` new file, split | ✔ new `ferro::GoBack` / `ferro::GoForward` actions with navigation history; bound in every scheme (VS Code Alt+←/→, JetBrains Ctrl+Alt+←/→, Sublime Alt+-; macOS variants) |
| Dock toggle buttons inside tab bars | Removed (`set_toggle_button_visible(false)`); the status bar owns them |

Deviations:

- **Back / Forward sit on the right** of the pane's tab bar, next to `+` and
  split: GPUI Kit's tab bar exposes only a trailing toolbar slot to panels.
  Moving them to the left needs a custom tab-bar renderer.
- **Navigation history** records file switches and jumps that move focus
  (Quick Open, Go to Line, search results, tab clicks), not every caret move.
- **No AI Agent panel yet**, so the right dock holds only Notifications by
  default.

Tests: `default_layout_follows_zed`, `status_bar_toggles_hide_show_and_switch_tool_windows`,
`panels_sit_in_the_zed_docks_and_can_move`, `back_and_forward_retrace_navigation`.

## Stage 3 — Editor core

The editor core is a new GUI-free crate, `ferro_text`. The editor tabs in
the window still draw text through GPUI Kit's editor (as in Stage 2), with
`ferro_text` underneath for files, saving and the text commands. Replacing
the view itself with our own `ferro_editor` element is left for later (see
"Deviations").

| Plan item | Delivered |
|---|---|
| Rope, transactions, undo/redo, anchors | ✔ `ferro_text::Buffer`: versioned edits, undo/redo grouped by typing pauses (300 ms) with selections restored, `Anchor`s with left/right bias that follow edits and undo |
| Multi-cursor: Ctrl+D, Ctrl+Shift+L, Alt+click, Ctrl+Alt+↑/↓ | ✔ `ops::select_next_occurrence` / `select_all_occurrences` / `add_cursor_vertical`, bound in every scheme; Alt+click comes from GPUI Kit |
| Column selection, clipboard with several cursors | ✔ `ops::column_selection`, `ops::copy/cut/paste` (one piece per cursor, whole-line copy); in the window GPUI Kit's Alt+drag and clipboard are used |
| Find / replace in file (regex) | ✔ `ferro_text::search`: plain or regex, case, whole word, `$1` / `${name}` replacements; the window keeps GPUI Kit's find bar |
| Duplicate / move / delete lines, line and block comments | ✔ `ops::*`, actions `ferro::DuplicateLineDown/Up`, `MoveLineUp/Down`, `DeleteLine`, `ToggleLineComment`, `ToggleBlockComment`; comment syntax per language in `ferro_text::comment` until Language Packs (Stage 5) |
| Unicode: graphemes, emoji, wide characters, basic bidi, IME, AltGr | ✔ grapheme-aware deletion and columns, display width of CJK/emoji/ZWJ sequences, base direction and visual runs (`unicode::visual_runs`); IME and AltGr input come from GPUI Kit's input handler |
| Soft wrap, indentation, visible whitespace, tabs | ✔ `display_map` (folds, word wrap, tabs); indent/outdent ops; *Show whitespace* setting and `ferro::ToggleWhitespace`, `ferro::ToggleSoftWrap` |
| Encoding detection, line separators | ✔ BOM → UTF-8 → UTF-16 without BOM → `chardetng`; LF / CRLF / CR detected (mixed reported); the status bar shows both and changes them (Reopen / Save with Encoding) |
| Atomic save, autosave on focus loss, external changes | ✔ temp file + fsync + rename (permissions and symlinks kept, read-only refused); autosave on blur / window deactivation / tab close, optionally after 1 s; a changed file reloads silently when unmodified, otherwise a bar offers Reload / Compare (diff view) / Keep Mine |
| Incremental display map, large-file mode | ✔ per-line layouts with a Fenwick tree over screen rows; files > 20 MB open without highlighting, analysis and soft wrap, > 500 MB as a read-only 4 MB preview |
| Vim mode prepared in the action system | Partial: every text command is an action with an id and a dedicated key context (`FerroEditor > Input`) a modal layer can bind to; the modal layer itself is P2 |

**Definition of Done:**

| Criterion | How it is checked | Result |
|---|---|---|
| Property-based tests for rope and undo | `crates/ferro_text/tests/properties.rs`: buffer vs a `String` model with undo/redo through every state, anchors, incremental display map vs a fresh one, encodings, line separators, search | ✔ 7 properties, 256 cases each |
| Fuzzing of editing operations | `ferro_text::fuzz::run` turns bytes into editor commands (typing, deletion, cursors, line ops, comments, clipboard, undo/redo, column selection) and checks invariants after each; run by proptest (96 sessions × up to 200 commands) | ✔ (see deviations for `cargo fuzz`) |
| Typing latency within budget on a 100k-line file, weak profile | `tests/typing_latency.rs` (asserts p99 < 8 ms debug / 2 ms optimized) and `cargo run -p ferro_text --release --example typing_latency` | Core per keystroke, release, this machine: p50 4.6 µs, p99 0.82 ms (a line break rebuilds the row index, O(lines)); initial layout of 100k lines 128 ms. Weak-profile and key-to-pixel runs pending |

Tests: `ferro_text` has 64 unit tests, 7 property tests and the latency
test. `ferro_workspace/src/tests_files.rs` adds 7 headless tests (saving in
the original format, encodings and separators, changes on disk, project
files, closing modified tabs, line commands, Ctrl+D with typing, shortcuts).

### Deviations from the plan

- **The view is still GPUI Kit's editor.** It exposes only its active
  selection, so line commands (move, duplicate, comment) act on the first
  cursor when there are several; Select Next Occurrence keeps its own list.
  GPUI Kit keeps its own undo stack and display map; `ferro_text`'s are used
  by the core and its tests and are ready for `ferro_editor`.
- **`ropey` 2.0 beta instead of 1.x**: the exact version GPUI Kit's editor
  uses, so both share one rope type and snapshots pass without copying.
- **No `cargo fuzz` target**: it needs a nightly toolchain; the same driver
  runs under proptest on stable. A `cargo fuzz` target can call
  `ferro_text::fuzz::run` unchanged.
- **Closing a modified tab saves it** (as IntelliJ IDEA does), also with
  autosave set to "Only on Save and when a tab closes"; there is no
  "Save changes?" prompt.
- **External changes** are noticed when the window regains focus and through
  project-service events; a file watcher comes with `FsProjectService`
  (Stage 4).

### Open items

- ~~The `ferro_workspace` changes were not compiled on the development
  machine~~ (antivirus locks new build-script executables under `target/`).
  They are now built and tested by CI on all four platforms; the wrong
  import path of the multi-cursor actions that broke every CI job since
  51796da was fixed, and the debug typing-latency check got the full 16 ms
  budget (the macOS Intel runner measured p99 ≈ 8.7 ms).
- Weak-profile and key-to-pixel measurements on the 100k-line file.
- `ferro_editor`: our own view on top of `ferro_text` (true inline hints,
  all cursors visible to commands, one undo stack).

## Stage 4 — Project, files and state

FerroIDE opens folders from disk. A project opened with **Open…**, from the
welcome screen or as `ferroide <folder>` runs on `FsProjectService` and
`FsSearchService`; the other services (language, VCS, run, debug, terminal)
stay mocks until their stages. `--demo` still opens the mock project.

| Plan item | Delivered |
|---|---|
| `FsProjectService`: background scanning with `ignore`, `notify` watcher with a debouncer, file operations, delete to the system trash | ✔ new crate `ferro_project`: listings respect `.gitignore` / `.ignore` / `.git/info/exclude` and hide `.git`; a parallel scan builds a `FileIndex` that the watcher keeps current; the watcher coalesces a burst into one event per path (50 ms debounce) and drops ignored paths; create, rename / move, delete to the trash (`trash`), atomic saves (`ferro_text::file::write_atomic`) |
| Workspace state in SQLite: open files, layout, cursor positions, Back / Forward, recent files, Recent Locations | ✔ new crate `ferro_db` (`rusqlite`, bundled SQLite, versioned migrations): the dock layout (with the open tabs), carets per file, Back / Forward, recent files (seed Quick Open), visited locations, recent projects (welcome screen, with the branch from `.git/HEAD`). Stage 1–3 JSON layouts are imported once. The Recent Locations *popup* is not built yet (see deviations) |
| Settings: global and project-level, JSON Schema with suggestions, live reload, migrations | ✔ `.ferroide/settings.toml` overrides `[editor]` per project; `settings.schema.json` generated with `schemars` plus a `#:schema` directive; `version` key with `ferro_settings::migrate`; `settings.toml`, `keymap.toml` and project settings reload when edited outside the IDE |
| Keymap persistence (`[keymap] base`, `keymap.toml`, live reload) | ✔ (base and overrides were stored since Stage 2; live reload is new) |
| Multiple root directories | ✔ `ProjectService::add_root` / `remove_root`, **File ▸ Add Folder to Project…**, the tree shows each root; search prefixes paths with the root name; reopened with all roots |
| Trusted projects | ✔ a folder never trusted opens in safe mode with a bar (**Trust Project** / **Stay in Safe Mode**); Run / Debug are refused until it is trusted; trust is stored per folder and covers subfolders |

**Definition of Done:**

| Criterion | How it is checked | Result |
|---|---|---|
| A 100k-file project opens in < 1 s, first tree level immediately | `ferro_project` tests `a_large_project_shows_its_first_level_immediately` (20k files, every CI run) and `hundred_thousand_files_open_within_a_second` (`cargo test -p ferro_project --release -- --ignored hundred_thousand`) | Linux (WSL2, ext4), release: first level **0.4 ms**, full index of 100k files **120 ms** |
| Changes on disk visible within < 200 ms | `outside_changes_arrive_within_the_budget` (create, modify, delete by another program; asserts < 1 s on CI) | Linux: **~52 ms** for each kind of change |

Tests: `ferro_project` 8 (+2 on request), `ferro_db` 8, `ferro_settings` 8
(3 new), and `ferro_workspace/src/tests_projects.rs` with 5 headless window
tests: a folder from disk (tree, README, Quick Open), safe mode and trust,
project settings with live reload, adding and removing root folders, and
layout / carets / Back / recent files surviving a reopen.

### Deviations from the plan

- **Recent Locations popup** (IntelliJ Ctrl+Shift+E): visits are recorded
  in the database, but the popup itself comes with the navigation work of
  Stage 7; adding a mode without a prefix to Quick Open needs its parser
  reworked.
- **LSP and tasks in safe mode**: language servers and tasks are still
  mocks, so only Run / Debug check trust today; the real ones (Stages 6 and
  8) must call `projects::is_trusted`.
- **Ignored files are hidden** from the project tree instead of being shown
  dimmed (`ProjectOptions::show_ignored` exists, without a UI switch yet).
- **The watcher is recursive** over the whole root, including ignored
  directories (one inotify watch per directory on Linux); the events are
  filtered afterwards. Large `node_modules` / `target` trees can reach the
  inotify limit; watching only non-ignored directories is a later
  optimization. Nested `.gitignore` files apply to listings and the scan,
  only the root's to watcher events.
- **"Suggestions" from the JSON Schema** come from TOML editors that read
  the `#:schema` directive (Taplo); FerroIDE's own completion for
  `settings.toml` needs the LSP layer (Stage 6).
- **VCS, run configurations and diagnostics** of a project from disk are
  still the demo mocks.

### Open items

- Measure the 100k-file DoD on Windows (NTFS + antivirus) and macOS.
- The Stage 4 window tests run in CI only (the development machine cannot
  build GPUI, see Stage 3).

## Stage 5 — Syntax and Language Packs v1 (milestone M2 "Fast editor")

Two new GUI-free crates and a `languages/` folder of built-in packs. GPUI
Kit's editor highlights with the packs' grammars and queries; a syntax tree
per editor tab, kept current on a background thread, serves everything
else. Projects opened from disk get a tree-sitter `LanguageService` instead
of the mock until language servers arrive (Stage 6).

| Plan item | Delivered |
|---|---|
| `ferro_syntax`: tree-sitter 0.26, incremental parsing, highlight queries, injected languages | ✔ `SyntaxTree::reparse` finds the edit by comparing the old and new rope (common prefix / suffix) and reparses incrementally; `highlights(range)` for a visible range, innermost capture wins; injections parsed on first use, nested up to four levels (`#set! injection.language`, `@injection.language`, `injection.combined`): HTML + JavaScript + CSS, code blocks in Markdown (by fence info string or alias), SQL in Python / Rust / Go strings |
| File structure, code folding, bracket matching, auto-pairs, smart indentation, Expand / Shrink Selection | ✔ outline from `outline.scm` or `tags.scm` (Structure tool window, breadcrumbs); folds from `folds.scm` (bracketed multi-line nodes otherwise) applied to the editor's fold gutter; the bracket pair at the caret is framed; auto-closing pairs (never in strings or comments) and Enter indentation patterns come from the manifest; `indents.scm` drives the new **Auto-Indent Lines**; **Expand / Shrink Selection** (VS Code Shift+Alt+→/←, JetBrains Ctrl+W / Ctrl+Shift+W, Zed, Sublime, Emacs; macOS variants), also inside injected languages |
| `ferro_languages`: manifest, detection (extension, file name, shebang, modeline), registry of built-in packs, grammars on demand (also WASM) | ✔ the Appendix B manifest (servers, debugger, run templates and test frameworks are parsed for later stages); detection by modeline (Vim / Emacs), file name, longest extension, shebang (version suffixes ignored), `first_line` regex; 20 built-in packs + Markdown's inline grammar, embedded at build time; user packs from `<config>/languages/` replace built-in ones; a pack's grammar and queries are built when its first file opens. WebAssembly grammars: see deviations |
| Fallback navigation: symbol index from `tags.scm`, ▶ icons from `runnables.scm` | ✔ `SyntaxLanguageService`: Go to Symbol in Workspace over a project index of definitions (re-indexed per file when its modification time changes); ▶ for `main` and tests in Rust, Python, Go, Java, C#, C/C++ (`main`), JavaScript / TypeScript (`test` / `it` / `describe`), Ruby (RSpec, Minitest). Also: syntax errors as diagnostics (Problems view), completion of the grammar's keywords and the file's words |

Languages (20): Rust, Python, JavaScript, TypeScript, TSX, Go, Java, C, C++,
C#, HTML, CSS, JSON, TOML, YAML, Markdown, Shell (bash/sh/zsh), Ruby, Lua,
SQL.

**Definition of Done (M2):**

| Criterion | How it is checked | Result |
|---|---|---|
| 15+ languages with highlighting | `ferro_languages` tests `every_builtin_pack_loads_and_compiles`, `fifteen_plus_languages_highlight` (keywords, strings, comments per language); `ferro_workspace` `every_pack_compiles_in_the_editor_highlighter` (GPUI Kit compiles each pack and alias) | ✔ 20 languages |
| Incremental parsing < 2 ms per edit, 10k-line file, medium profile | `incremental_parse_of_a_ten_thousand_line_file_fits_the_budget` (asserts the median < 2 ms optimized, < 25 ms debug); `cargo run -p ferro_languages --release --example reparse` | Windows, release, this machine: code in modules and `impl` blocks — typing in a name **median 145 µs**, p90 0.19 ms; typing that makes a syntax error 3.6 ms. Worst case, ~1,700 functions at the top level: 3.9–5.4 ms per edit (tree-sitter alone, measured with a plain `&str` too). Full parse of the 10k-line file 60–70 ms (on a background thread) |
| Suitable for everyday editing as a fast editor | Highlighting, structure, folding, brackets, auto-pairs, indentation, selection and the ▶ icons work without any language server | ✔ |

Tests: `ferro_languages` 8 unit + 12 syntax + 4 service tests;
`ferro_workspace/src/tests_syntax.rs` 6 headless window tests (every pack in
GPUI Kit's highlighter, detection by shebang / modeline / extension, comment
syntax from the pack, Expand / Shrink Selection, Auto-Indent Lines, the
tree-sitter service on a project from disk).

### Deviations from the plan

- **WebAssembly grammars** are recognized in manifests
  (`source = { wasm = "…" }`) but report "needs the extension host": loading
  them needs tree-sitter's `wasm` feature, i.e. wasmtime, which arrives
  with the extension host (Stage 11). Grammars named by `git` must match a
  built-in grammar for now.
- **Two parses per open file**: GPUI Kit's highlighter keeps its own tree
  for drawing; `ferro_syntax` keeps another for structure, folds, brackets
  and selection. They share grammars and queries. One tree for both comes
  with `ferro_editor`.
- **Smart indentation on Enter** uses the manifest's regex patterns (GPUI
  Kit's editing rules); the tree-based indentation of `indents.scm` runs on
  demand (Auto-Indent Lines), not on every Enter.
- **Folds** from `folds.scm` replace GPUI Kit's generic ones after each
  parse; right after an edit, GPUI Kit's own candidates show until the
  background parse finishes.
- **Incremental parsing in flat files**: files with thousands of top-level
  items (generated code) take 4–5 ms per edit in tree-sitter itself; the
  editor reparses on a background thread, so typing is not blocked.
- **Completion** without a language server offers keywords and words of
  the file; rename, hover, signature help, quick fixes and inlay hints
  need a language server (Stage 6). `--demo` keeps the mock language
  service.

### Open items

- Weak-profile measurement of the reparse budget.
- More packs (Kotlin, PHP, Swift, Dockerfile, Makefile…) as grammars are
  added; a pack registry to download them (Stage 11).

## Stage 6 — Code intelligence via LSP

A new GUI-free crate, `ferro_lsp`, is the language server client. A project
opened from disk now runs on `LspLanguageService`: the Language Pack of a
file names its servers (`[[language_servers]]`), they start on the first
request for one of their files, and the tree-sitter service of Stage 5
answers whenever no server can (none installed, untrusted project, crashed
for good, a language without one). `--demo` keeps the mock, which learned
Go to Definition and Find Usages.

| Plan item | Delivered |
|---|---|
| `ferro_lsp`: JSON-RPC over stdio, queues, cancellation, timeouts | ✔ `rpc`: `Content-Length` framing; a writer thread drains the outgoing queue (a busy server never blocks the caller), a reader thread matches responses; every request has a timeout, and a request future dropped before its answer sends `$/cancelRequest` (a newer completion, a closed popup) |
| Restart after a crash | ✔ the next request restarts a crashed server (at most three times in three minutes, then the fallback takes over and the status bar shows it crashed); its diagnostics are cleared |
| Multiple servers per file | ✔ a feature goes to the servers whose manifest lists it, or to all of them when none does (Python: basedpyright for navigation, ruff for formatting and fixes, both for diagnostics); completion and diagnostics are merged |
| Push and pull diagnostics | ✔ `publishDiagnostics` updates the editor through a new `LanguageService::subscribe` event (no polling); `textDocument/diagnostic` for servers that pull; the Problems view refreshes after a burst |
| `workspace/configuration`, client-side file watching | ✔ answered from `[lsp.servers.<id>.settings]` (dotted sections); watchers registered with `client/registerCapability` (globs, relative patterns, kinds) get the project watcher's events as `didChangeWatchedFiles`; also `workspace/applyEdit`, `workspaceFolders`, refresh requests, progress, `showMessage` |
| Document synchronization | ✔ every request carries the editor's text; the server gets `didOpen` or one incremental `didChange` (common prefix and suffix, in the negotiated UTF-16 / UTF-8 / UTF-32 encoding); `didSave`; `didClose` when a tab closes |
| Completion with resolve, snippets and auto-import | ✔ the first ten items are resolved (documentation, `additionalTextEdits`); an import edit is merged with the insertion into one edit; snippets are inserted as text (see deviations); items replace the typed word (GPUI Kit appended `insert_text` after it) |
| Quick Documentation, Parameter Info | ✔ hover, signature help (parameter offsets in UTF-16) |
| Go to Declaration / Type / Implementation | ✔ new actions Go to Definition, Declaration, Type Definition, Implementation; Ctrl+click and the Ctrl-hover underline through GPUI Kit's definition provider; one target opens (with Back), several go to a list |
| Find Usages with preview | ✔ a locations list (`locations.rs`): grouped by file, ±3 lines of context, Enter / double click opens |
| Rename with preview (F2) | ✔ the Stage 2 dialog on `textDocument/rename`; files that are not open are now written to disk (they were skipped) |
| Quick Fix / code actions (Ctrl+.) | ✔ code actions resolved lazily (`codeAction/resolve`) when chosen; commands run with `workspace/executeCommand`, and the edits the server applies meanwhile are applied too; edits to other files go to their editors or to disk |
| Formatting (document / range / on typing), Optimize Imports | ✔ Format Document (the selection when there is one), Optimize Imports (`source.organizeImports`); on-typing formatting is in the service but not triggered (see deviations) |
| Inlay hints, semantic tokens | ✔ inlay hints from the server (drawn at the end of the line, as in Stage 2); semantic tokens layered over tree-sitter through GPUI Kit's semantic-token provider, mapped to the theme's styles |
| Document and workspace symbols | ✔ Structure, breadcrumbs and `@` from `documentSymbol`; `#` / Go to Symbol in Workspace merges `workspace/symbol` of the running servers with the tree-sitter index |
| Call and type hierarchies | ✔ Call Hierarchy (callers) and Type Hierarchy (supertypes ↑, subtypes ↓) in the locations list |
| Code lens, links in documents | Partial: requested and converted by the service (`code_lenses`, `document_links`), not drawn (see deviations) |
| Problems panel, F8 / Shift+F8, linters as additional servers | ✔ panel and navigation from Stage 2, now with real diagnostics; linters run as extra servers of a pack (ruff) |
| Live Templates and Postfix Completion | ✔ `templates.rs`: built-in templates for Rust, Python, JavaScript / TypeScript, Go, Java, C / C++ and C#, offered by completion; postfix templates wrap the expression before the dot (`x.if`, `list.for`, `value.ok`); bodies in the LSP snippet format |
| Server installer | ✔ Code ▸ Install Language Server installs the active file's missing (or failing) servers into `<data>/servers/<id>` with npm, pip (a virtual environment), `go install`, `cargo install`, gem, `dotnet tool` or rustup; commands are looked up there first, then on `PATH`. Release archives: see deviations |
| LSP memory manager, power save mode | ✔ governor: `[lsp] max_servers` (default 6; the least recently used server stops), `idle_minutes` (30; restarts on demand); the status bar lists the real servers (starting / ready / crashed); Power Save Mode (Code menu, `[lsp] power_save`) skips inlay hints, semantic tokens and code lens |
| Safe mode (Stage 4 open item) | ✔ no server starts in an untrusted project; trusting it starts them, withdrawing trust stops them |

New actions, bound in every keymap scheme where the editor has one (VS
Code: F12, Ctrl+F12, Shift+F12 / Shift+Alt+F12, Shift+Alt+H, Shift+Alt+F,
Shift+Alt+O; JetBrains: Ctrl+B, Ctrl+Alt+B, Ctrl+Shift+B, Alt+F7,
Ctrl+Alt+H, Ctrl+H, Ctrl+Alt+L, Ctrl+Alt+O; Zed, Sublime Text, Emacs;
macOS variants), in the Navigate and Code menus and the Command Palette:
Go to Definition / Declaration / Type Definition / Implementation, Find
Usages, Call Hierarchy, Type Hierarchy, Format Document, Optimize Imports,
Install Language Server, Restart Language Servers, Power Save Mode.
Settings: a new `[lsp]` section (`max_servers`, `idle_minutes`,
`power_save`, `[lsp.servers.<id>]` with `enabled`, `command`, `args`,
`settings`, `initialization_options`), in the JSON Schema and applied when
`settings.toml` changes.

**Definition of Done:**

| Criterion | How it is checked | Result |
|---|---|---|
| Complete inner loop in Rust, Java, Python, TypeScript and Go | `crates/ferro_lsp/tests/real_servers.rs`: per language, hover, Go to Definition, completion, references, an error diagnostic and rename against the real server | TypeScript (vtsls) ✔ on Windows 11 here; rust-analyzer, basedpyright and gopls in the new CI job (not run on GitHub yet); Java (jdtls) has a test but no CI job yet (see open items) |
| Integration tests with real servers in CI | CI job `lsp` installs rust-analyzer (rustup), basedpyright (pip), vtsls (npm) and gopls (`go install`) in the installer's layout and runs those tests with `FERRO_LSP_REQUIRE` | Job added; a GitHub runner with the servers installed instead of container images |

Tests: `ferro_lsp` has unit tests (framing, URIs, UTF-16 / UTF-8 columns,
incremental changes, snippets, templates, conversions, install plans) and
`tests/service.rs` against an in-process fake server (`ferro_lsp::testing`,
feature `test-support`): synchronization after edits around an emoji,
pushed diagnostics as events, auto-import completion, lazy quick fixes and
commands with `applyEdit`, configuration, watchers, save and close, crash
and restart limits, safe mode, the governor, cancelled requests, power
save. `ferro_workspace/src/tests_lsp.rs` drives the window on the fake
server: diagnostics in the editor and the status bar, Go to Definition, the
Find Usages list, Format Document, `didSave`, edits to a closed file
written to disk, and an untrusted project starting its server once
trusted.

### Deviations from the plan

- **Snippets have no tab stops**: GPUI Kit's editor has no snippet session,
  so a snippet (from a server or a template) is inserted with its
  placeholders' default text and the caret ends after it.
- **Completion resolve is eager and limited**: GPUI Kit never asks to
  resolve an item, so the service resolves the first ten items of each
  answer (documentation, auto-import edits) within 800 ms.
- **Code lens and document links are not drawn**, and **on-typing
  formatting is not triggered**: GPUI Kit's editor cannot insert virtual
  lines or clickable ranges and does not report which character was typed.
  The service methods exist (`code_lenses`, `document_links`,
  `format_on_type`, `format_on_type_triggers`) for `ferro_editor`.
- **Hierarchies are one level deep**, in the locations list rather than an
  expandable tree tool window.
- **The installer does not download release archives** (clangd, jdtls,
  lua-language-server, marksman, taplo, standalone rust-analyzer): it says
  where to get them. Package managers verify their own downloads; there is
  no extra checksum. A deep install folder can hit Windows' path limit with
  pip (basedpyright bundles Node.js); `<data>/servers` is short enough.
- **Per-server memory** is read on Linux only (`/proc`); elsewhere the
  status bar shows the server without it.
- **Changed server settings** apply to servers started afterwards; Restart
  Language Servers applies them to running ones (no
  `didChangeConfiguration` on edit).
- **A rustup proxy without the component** looks installed: the server
  fails to start, the failure is kept with its last stderr line, and
  Install Language Server offers `rustup component add rust-analyzer`.

### Open items

- First run of the `lsp` CI job; a Java job (JDK and a jdtls download).
- `ferro_editor`: snippet sessions, code lens, links, on-typing
  formatting, inline hints.

## Stage 7 — Navigation and search

A new GUI-free crate, `ferro_index`, is the project index and the search
engine. A project opened from disk now runs on `ProjectIndex` as its
`SearchService` (it replaces Stage 4's `FsSearchService`), and the
tree-sitter fallback answers Go to Symbol from the index instead of parsing
the project on every query. `--demo` keeps the mocks.

| Plan item | Delivered |
|---|---|
| Quick Open on real data: files (nucleo) | ✔ `ferro_index::fuzzy` on `nucleo-matcher`: nucleo's query syntax (words, `^`, `$`, `'`, `!`), path bonuses, a file-name bonus for the last word; the next keystroke rescores only what the previous query matched; above 20k candidates the scoring runs on several threads |
| Classes and symbols (index + LSP `workspace/symbol`) | ✔ symbols of every file from the Language Packs' `tags.scm`/`outline.scm`, stored in the index; `#` / Go to Symbol in Workspace merges them with `workspace/symbol` of the running servers (Stage 6) |
| Actions, settings, text | ✔ `>` lists commands and, for a non-empty query, settings (Enter opens the Settings window searched for it); `%` is text search over the index |
| Find / Replace in Files: ripgrep libraries, regex, file masks | ✔ `grep-searcher` + `grep-regex` on whole files read in parallel (a byte-regex prefilter rejects non-matching files first); masks `*.rs, src/**, !target/**` (`globset`; plain text still means "path contains") |
| Scopes (project, directory, scope) | ✔ Project, Directory (a field, starting at the active file's folder), Open files, and named scopes from `[search.scopes]` (`tests = "tests/**, *_test.go"`) |
| Preview and replace with undo in one operation | ✔ the preview shows each match before → after with regex groups (`$1`, `${name}`); Replace All changes open files in their editors and the others on disk, and records the operation: **Navigate ▸ Undo Replace in Files** (`ferro::UndoReplaceInFiles`) restores every file still as the replacement left it and reports those changed since |
| `ferro_index`: persistent file and symbol index in SQLite | ✔ `<data>/index/<name>-<hash>.sqlite` per set of roots (files, symbols, TODO comments, trigrams); loaded at startup, so Quick Open (the stored file list), Go to Symbol and TODO answer before the scan ends; a different schema version is rebuilt, never migrated |
| Updated incrementally in the background, paused while typing | ✔ after the scan, size and modification time of every file are compared with the database, changed files are re-indexed and missing ones forgotten; then the watcher's events keep it current. Every keystroke in an editor pauses indexing for 500 ms (`SearchService::user_activity`). Progress is the status bar's background task |
| Optional trigram index for repositories above a few GB | ✔ `[search] trigram_index = "auto"` (on above 2 GB of files), `"on"`, `"off"`; literal queries search only files holding all their trigrams, plus files changed or not indexed yet. Regex queries scan everything |
| TODO panel | ✔ from the index; refreshes itself when indexed data changes |
| Bookmarks (Ctrl+Alt+K) | ✔ Toggle / Next / Previous Bookmark and **Bookmarks…** (a Quick Open list); stored per project in the state database (migration 2), drawn as a bar in the glyph margin. VS Code: Ctrl+Alt+K / L / J (the Bookmarks extension's keys); JetBrains: F11, Shift+F11 (macOS F3, ⌘F3); Sublime Text: Ctrl+F2, F2, Shift+F2 |
| Recent Locations | ✔ **Navigate ▸ Recent Locations…** (JetBrains Ctrl+Shift+E / ⌘⇧E): a Quick Open list of visited places, newest first, with the line's text; Quick Open gained modes without a prefix for this and Bookmarks |

**Definition of Done — the §6.2 budgets for Quick Open and Find in Files:**

| Budget | How it is checked | Result (Windows 11, 12 threads, release, antivirus on) |
|---|---|---|
| Quick Open, 100k files, < 30 ms (medium) / < 60 ms (weak) per keystroke | `cargo run -p ferro_index --release --example search_bench` types five queries character by character over 100k synthetic monorepo paths with `PathMatcher` (the code behind Quick Open) | p50 4.1 ms, p99 14.9 ms, worst keystroke 17.7 ms ✔ |
| Find in Files, 1 GB repository, < 1 s (medium) / < 3 s (weak) | the same example with `--mb 1024`: 20,971 files of 50 kB, warm OS cache, median of three runs; it also measures reading every file without searching | full scan (no match) 0.82–1.48 s between runs, reading alone 0.6–1.0 s on this machine; a query that fills the 2,000-line result limit 0.64–0.85 s. Weak profile ✔; medium profile at the budget, bounded by file I/O here (see open items) |

Tests: `ferro_index` 19 unit and headless tests (masks, replacement with
groups, parallel search in path order with the limit, nucleo ranking and
narrowing, trigrams; on real folders: symbols and TODO, ignored files,
surviving a restart and catching up with changes made while closed, edits
and removals followed live, scopes and masks, the trigram index, the typing
pause). `ferro_db` bookmarks; `ferro_workspace/src/search.rs` bookmark
order; `tests_search.rs` drives the window: Replace All on open and closed
files and its undo, regex groups, scopes, bookmarks, Recent Locations,
settings in the Command Palette.

### Deviations from the plan

- **Find in Files searches files on disk**, not unsaved editor text
  (autosave writes it when focus leaves the editor).
- **Files that are not UTF-8 are skipped by Replace All** rather than
  re-encoded; the notification counts them.
- **Bookmarks keep their line number**: they do not follow lines inserted
  above them until `ferro_editor` brings anchors to the view.
- **No Bookmarks tool window**: the list is a Quick Open mode.
- **The trigram index narrows literal queries only**; required literals of
  a regular expression are not extracted.
- **Stage 4's `FsSearchService` stays** in `ferro_project` (tests, tools)
  but windows no longer use it.

### Open items

- Medium-profile Find in Files on a machine without real-time antivirus
  scanning, and both budgets on the weak profile and on Linux/macOS.
- Release builds on this machine run out of memory with full parallelism
  (`cargo build -j 2` works); the benchmark was built without LTO.

## Stage 8 — Terminal, running and testing

Two new GUI-free crates replace the last mocks on the run path:
`ferro_terminal` (a PTY and terminal emulator behind `TerminalService`) and
`ferro_tasks` (run configurations, processes, build tools and test runners
behind `RunService`). A project opened from disk now runs on both; `--demo`
keeps the mocks, which learned the new contract (typed input is echoed,
build tool projects, ▶ runs, rerun failed). Both contracts were extended:
`TerminalSnapshot`, `TerminalEvent`, `NewTerminal`, `ShellInfo`,
`CommandBlock`, full SGR styles (`StyledSpan` with background, italic,
underline, dim, inverse; 256 and true colors); `RunConfiguration` with
`env_file`, `before_launch`, `compound` and `temporary`; `RunEvent::Tests`
and `ConfigurationsChanged`; `BuildProject` / `BuildTask`; and
`run_runnable`, `rerun_failed`, `build_projects`, `run_task`, `templates`,
`test_results_for`, `working_directory`. `ferro_services::links` finds file
locations in output lines.

| Plan item | Delivered |
|---|---|
| `ferro_terminal`: `alacritty_terminal` + GPUI renderer | ✔ one I/O thread per session owns alacritty's PTY (ConPTY on Windows with `polling`; `rustix::poll` on Unix) and feeds `vte` + `Term`; the view draws snapshots of the visible screen (theme colors, cursor shapes, selection, wide characters) and reports its size in cells. An output flood produces one redraw (a per-session dirty flag) |
| Multiple tabs | ✔ "Local", "Local (2)" … (lowest free number); an exited shell keeps its output with a badge; closing kills the process |
| Shell selection (bash, zsh, fish, PowerShell, cmd) | ✔ detected shells (pwsh, Windows PowerShell, cmd, Git Bash, WSL; `$SHELL`, bash, zsh, fish, sh) in the ▾ next to +; `[terminal] shell` sets the default |
| Clickable file paths | ✔ Ctrl+click opens the location under the pointer (`links`: compiler output, Rust, Python, Java/Kotlin frames, JS/TS, Go, C#/MSBuild, tsc, gcc/clang) |
| Shell integration (OSC 133: command boundaries, exit codes) | ✔ scripts loaded on top of the user's own configuration (bash `--rcfile`, zsh `ZDOTDIR`, fish `--init-command`, PowerShell 7/5.1, cmd `PROMPT`); a scanner robust to chunk boundaries records marks at absolute lines that survive scrolling and the scrollback limit. Green/red markers per command, Ctrl+Shift+↑/↓ jumps between commands |
| Input | ✔ xterm encoding of keys with modifiers, application cursor mode, AltGr characters, bracketed paste; Ctrl+Shift+C/V (Ctrl+C copies when there is a selection, Ctrl+V pastes on Windows); Shift+PageUp/PageDown and the wheel scroll the history (arrow keys on the alternate screen); double click selects a word |
| `ferro_tasks`: Run Configurations in `.ferroide/run/` (TOML, committable) | ✔ one file per configuration, written atomically, re-read when the folder changes (also edits made outside); malformed files are skipped with a warning. Temporary configurations (▶, build tasks, reruns) are kept in memory, the five most recent; editing one in the Run Configuration editor saves it |
| Templates per language and build tool | ✔ `templates()` feeds Add in the editor; without saved configurations the selector lists defaults from the build tools found |
| Environment variables, `.env` files | ✔ inherited → forced colors (`CARGO_TERM_COLOR`, `FORCE_COLOR`, …) → `env_file` (comments, `export`, quotes, `${VAR}`, `${VAR:-default}`, multi-line values) → `environment` |
| "Before launch" tasks, compound configurations | ✔ before-launch steps run one after another in the launching configuration's console and a failure abandons the launch; a compound starts its members, runs until all end and stops them together. Both are fields of the editor, with `.env` |
| Build tools: Cargo, Maven, Gradle, npm/pnpm/yarn, Go, CMake, dotnet | ✔ new **Build** tool window: projects found under the roots (respecting `.gitignore`) with their tasks — Cargo workspaces and members (build, check, test, clippy, doc, fmt, bench, run per binary), package.json scripts in file order (the lockfile picks npm/pnpm/yarn/bun), Maven phases and Gradle tasks (wrappers preferred), Go, CMake with presets, dotnet per project. Double click / Enter runs a task in the Run tool window; a button runs it in a new terminal |
| Test runner: result tree, navigation to a test, rerun failed, ▶ icons | ✔ cargo test and nextest (live), go test `-json` (live, shown as text), pytest (JUnit XML), Jest / Vitest (JSON), Maven Surefire / Gradle (JUnit XML), dotnet (TRX); locations from the report or found in the sources. ▶ in the gutter runs or debugs that test / `main` as a temporary configuration (Rust, Python, Go, JS/TS, Java/Kotlin, C#); **Run / Debug Test or Main at Caret** and **Rerun Failed Tests** |
| Console: ANSI colors, clickable stack traces, filtering and search | ✔ the Run tool window has a tab per run (a rerun reuses it), each with its console (colors, stderr in red, links, filter, follow, clear; 50k lines kept) and its live test tree; Rerun, Stop and Rerun Failed in its toolbar |
| Trust | ✔ ▶ runs, build tasks and reruns are refused in an untrusted project, like the run selector |

New actions, in the Run menu and the Command Palette: Run / Debug Test or
Main at Caret (VS Code Ctrl+; C / Ctrl+; Ctrl+C, JetBrains Ctrl+Shift+F10 /
Ctrl+Shift+F9, macOS Ctrl+Shift+R / Ctrl+Shift+D) and Rerun Failed Tests
(VS Code Ctrl+; E). Settings: a new `[terminal]` section (`shell`,
`scrollback`, `shell_integration`, `env`).

**Definition of Done — milestone M3 "Alpha" (daily work in Rust, Java,
Python, TypeScript and Go without leaving the IDE):**

| Criterion | How it is checked | Result |
|---|---|---|
| Terminal with real shells | `ferro_terminal` PTY tests start cmd, pwsh and Git Bash: echo, exit codes through OSC 133 (5 from pwsh, 4 from Git Bash), resize, `exit 7` → `Exited(7)`, typed commands, close and drop kill the shell; `tests_run.rs` drives the Terminal view on a real shell | ✔ Windows 11 here (four runs without flakes); the Unix path passes clippy for `x86_64-unknown-linux-gnu` but has not run |
| Running and testing Rust | `ferro_tasks/tests/run.rs`: real `cargo test` on a temp crate → a passing and a failing test at their lines, Rerun Failed runs only the failed one; `tests_run.rs`: ▶ on a test in a real Cargo project fills the Run tool window's test tree | ✔ |
| Processes | exit codes, stdout/stderr, `env_file`, a missing program, stop killing a child tree (heartbeat file), failing before-launch, compound | ✔ Windows |
| Java, Python, TypeScript, Go | parsers and command shapes unit-tested on realistic outputs (Surefire/Gradle JUnit XML, pytest xunit1, Jest/Vitest JSON, `go test -json`, TRX) | Partial: those toolchains are not installed here, so nothing ran for real (see open items) |

Tests: `ferro_terminal` 24 unit tests (OSC 133 split at every byte,
colors, wide characters, scrollback and marks, alternate screen,
synchronized updates, replies to device queries) + 7 PTY tests;
`ferro_services::links` for every format; `ferro_tasks` 47 unit + 6
integration tests; `ferro_workspace`: key encoding, link splitting, the
nearest runnable, and `tests_run.rs` in the window (run tabs, console and
filter, ▶ and the run selector, Build tool window, Run at Caret, terminal
input, paste and selection on the mock and on a real shell, cargo end to
end).

### Deviations from the plan

- **The terminal view draws rows of styled text**, not a custom GPU grid
  element; it still has to be measured against the frame budget on the
  weak profile.
- **Selection copies what is on screen**: a selection reaching into
  scrolled-off history is cut to the visible part.
- **No IME composition in the terminal** (no GPUI input handler yet);
  typed characters, AltGr and dead keys arrive as key characters.
- **cmd reports no exit codes** through shell integration; ConPTY on older
  Windows 10 builds may drop OSC 133, and then no markers are shown.
- **Runs have no stdin**, and a partial line without a newline appears
  once it ends.
- **Test locations are filled in when a run ends**; Maven, Gradle, pytest,
  Jest/Vitest and dotnet results appear at the end (report files); CMake
  has no test tree.
- **Build tool task lists are conventional** (Maven phases, common Gradle
  tasks) rather than asked from Maven or Gradle; Gradle subprojects are
  not separate entries; projects are discovered when the tool window opens
  (Reload refreshes them).
- **Debug runs normally** until the debugger (Stage 10).

### Open items

- Real runs of Java (Maven/Gradle), Python (pytest), TypeScript
  (Jest/Vitest) and Go tests, and the PTY tests on Linux/macOS: a CI job
  with those toolchains.
- Code signing in CI (plan §10.3) is not set up yet.
- A GPU grid element and IME input for the terminal.

## Stage 9 — Version control

A new GUI-free crate, `ferro_vcs`, is the Git backend behind `VcsService`:
reading through `gix` 0.90, writing and network operations through the
`git` CLI. A project from disk inside a repository runs on
`GitVcsService`; a folder outside one gets `NoRepository` (empty views
instead of the demo data). `--demo` keeps the mock, which learned the whole
new contract. The contract moved to `ferro_services::vcs` and gained, with
defaults: `repository_root`, `subscribe` (`VcsEvent::Changed` / `Progress`),
`base_text`, `commit_with` (`CommitRequest` with `PartialFile`s, amend,
author), `last_commit_message`, `rollback`, changelists, `log_filtered`
(`LogFilter`), `commit_details`, `commit_diff`, `file_at`, `blame`,
`file_history`, branch create / delete / rename, `checkout_revision`,
`create_tag`, `merge`, `rebase`, `cherry_pick`, `revert_commits`, `reset`
(`ResetMode`), `repository_state`, continue / abort, `remotes`, `fetch`,
`pull`, `push` (`PushOptions`), stash and shelf. `LineChange` carries
`old_lines`; `apply_line_changes` builds the text of a partial commit.

| Plan item | Delivered |
|---|---|
| Backend: reading via `gix` (status, diff, log, blame) | ✔ status (index and worktree, renames when staged, unmerged entries, untracked files respecting `.gitignore`), the log walk over all refs with `--decorate`-style refs and a cached graph, branches with ahead/behind, blobs at any revision, commit details (tree diff with renames), path and history filters, blame, conflict sides from index stages 1/2/3, remotes, the repository state from `.git` files |
| Writing and network via the `git` CLI | ✔ commit (partial commits through a temporary index; the real index of those paths is then reset, so the rest stays unstaged), amend, rollback, checkout / `switch --track`, branch, tag, merge, rebase, cherry-pick `-x`, revert, reset, continue / abort, fetch / pull / push with `--progress` parsed into progress events, stash, clone. Operations that stop on conflicts return `conflicts: true` |
| Authentication through system mechanisms | ✔ git runs with the user's configuration (credential helpers, ssh-agent, `core.sshCommand`), `GIT_TERMINAL_PROMPT=0`, null stdin, `GIT_EDITOR=true`, no console window on Windows; authentication failures are recognized and explained |
| Change markers in the gutter with hunk revert | ✔ markers from `line_changes` (HEAD text cached per file); a click on a marker opens Rollback (one undoable edit) / Show Diff / Copy Old Text; Next / Previous Change and Rollback Lines at the caret |
| Commit tool window: changelists, partial commits of individual lines | ✔ changelists (new, move — F6 —, delete; stored in `<git-dir>/ferroide/changelists.json`); a file expands into hunks and a hunk into lines, each with a checkbox; the unsaved editor text is committed when the file is open; amend (prefilled message), rollback with confirmation, Shelve, Stash, Commit and Push |
| Diff, 3-way merge with conflict resolution | ✔ diffs of the working copy, of a file in a commit, of a whole commit and of shelves; Resolve Conflicts lists conflicted files (Accept Yours / Theirs / Merge…); a repository state bar ("Merge in progress", "Rebasing 2/5") offers Continue / Abort |
| Log with graph and filters | ✔ paged loading through `log_filtered` (2,000, then 5,000 per page as the list nears its end, up to 200k), incremental graph layout, filters for text, author, path, branch and date sent to the service; details from `commit_details`; multi-selection; context menu: Copy Revision, Show Changes, Checkout Revision, New Branch / Tag, Cherry-Pick, Revert, Reset Current Branch to Here (Soft / Mixed / Hard / Keep) |
| Annotate (blame) | ✔ a column left of the glyph margin (hash, author, date per run of lines, age colours, uncommitted lines marked; click selects the commit in the log, double click opens its diff); optional inline blame of the caret line; a File History tab with Compare with Local |
| Branch widget in the toolbar | ✔ the title-bar widget shows ↑/↓ and opens a Git Branches popup: search, Update Project, Commit, Push, Fetch, New Branch, Checkout Tag or Revision; local and remote branches with Checkout, New Branch from, Rebase, Merge, Rename, Delete (force on "not fully merged"), Push |
| Stash and shelf | ✔ a Stashes & Shelf tab in the Git tool window (Apply / Pop / Drop; Unshelve / Unshelve and Keep / Delete with a patch preview); shelves stored under `<git-dir>/ferroide/shelf/`, applied with `git apply --3way` |
| Cherry-pick / revert / reset from the UI | ✔ from the log's context menu, several commits at once |
| Local History: snapshots on save and bulk operations (SQLite, size limit) | ✔ `ferro_db::LocalHistory` in its own `<data>/local_history.sqlite` (identical consecutive content stored once, files > 8 MB skipped, pruned to 200 MB / 30 days on open); snapshots on every save and before Replace in Files, reset, checkout, cherry-pick, revert, unstash and unshelve; a Local History tab with diffs and an undoable Revert |
| Changes made outside the IDE | ✔ the service watches the git directory (debounced 150 ms) and announces its own writes; the workspace reloads every VCS view; project file events refresh the Commit view and the gutter |
| Hosting integrations (P2): GitHub, GitLab | ✘ not started (P2) |

New actions (Git menu, Command Palette): Commit (JetBrains Ctrl+K), Push
(Ctrl+Shift+K), Update Project (Ctrl+T), Fetch, New Branch, Branches
(Ctrl+Shift+backtick), Rollback (Ctrl+Alt+Z), Shelve / Stash Changes,
Continue / Abort, Next / Previous Change (JetBrains Ctrl+Alt+Shift+↓/↑,
VS Code Alt+F5 / Shift+Alt+F5), Rollback Lines (VS Code / Zed
Ctrl+K Ctrl+R), Annotate with Git Blame (JetBrains Ctrl+Alt+Shift+B,
VS Code / Zed Ctrl+K Ctrl+B), Toggle Inline Blame, Show History, Show
Local History, Stashes & Shelf; Emacs `C-x v` chords; macOS variants.

**Definition of Done:**

| Criterion | How it is checked | Result |
|---|---|---|
| All typical Git workflows without a terminal | `crates/ferro_vcs/tests/git.rs` on real repositories with a local bare remote (status kinds, log, filters, diffs, blame, partial commit, amend, rollback, changelists, fetch / pull / push incl. a rejected push and upstream setup, merge conflict → resolve → continue, rebase abort, cherry-pick, revert, reset modes, stash, shelf, clone, events after an outside commit); `tests_vcs_ops.rs` and `tests_vcs_history.rs` drive each workflow in the window | ✔ real git in `ferro_vcs`, the mock in the window; the window has not been driven on a real repository end to end (see open items) |
| A log of 100k commits scrolls smoothly on the weak profile | `cargo test -p ferro_vcs --profile spike --test bench_log -- --ignored --nocapture` (100k commits from `git fast-import`); the 100k-commit graph test in `tests_vcs_history.rs` | Backend: first page cold 744 ms (153 ms with a commit-graph file), later pages 10 ms, `log(100000)` 0.95 s cold. Graph layout of 100k commits 48 ms release (19 ms in 5k pages); a frame scrolled deep into the list ~41 ms in the headless test window (its baseline is 15–20 ms). Weak-profile run pending |

### Deviations from the plan

- **gix 0.90**, not 0.91: 0.91 needs a `gix-attributes` the registry index
  here lacks. `stashes()` uses `git stash list`.
- **Unstaged renames** show as Deleted + Untracked until staged; history,
  path filters and blame do not follow renames.
- **No credential prompt**: without a credential helper, a fetch or push
  that needs a password fails with an explanation (Git Credential Manager
  on Windows may show its own window).
- **Gutter clicks** go to FerroIDE's own clickable copy of each marker in
  the glyph margin: GPUI Kit 0.9's gutter decorations are paint-only.
- **The branch popup is a modal dialog** with a two-column submenu, not a
  dropdown anchored to the widget.
- **Rollback and Shelve in the Commit view work on whole files**; partial
  rollback is per hunk in the editor. A rejected push offers no "update and
  retry" button.
- **Log filters**: with text, author, path or date filters, graph lines
  connect only the loaded commits; text no longer matches authors (there
  is an Author field).
- **Local History** is stored uncompressed; a snapshot identical to the
  last one keeps the earlier label; limits are not in Settings. Embedded
  diff panes (Compare with Local, Local History) are not restored from a
  saved layout, their tabs are.
- **Annotate and inline blame state** last for the session only.
- **The mock's `HEAD` texts never change**, so in `--demo` gutter markers
  remain after a commit.

### Open items

- Drive the window on a real repository end to end (a headless test on
  `GitVcsService`) and the 100k-commit scroll on the weak profile.
- Hosting integrations (GitHub / GitLab pull requests, review) — P2.
- A credential prompt (askpass) inside the IDE.
- Release builds with fat LTO run out of memory on this machine (`-j 2`
  with LTO off works).

## Stage 10 — Debugger

A new GUI-free crate, `ferro_dap`, is a Debug Adapter Protocol client and
the project's `DebugService` (`DapDebugService`). A project opened from
disk debugs through it; `--demo` keeps the mock, which learned the new
contract (a paused session in `greet` whose steps, resume, pause, stop and
restart work). The contract in `ferro_services::debug` grew: sessions
(`start` with a `DebugRequest` from a run configuration, `stop`,
`resume`, `pause`, `step` with `StepKind`, `run_to_cursor`,
`stop_info`), breakpoints with `condition`, `hit_condition`,
`log_message` and a `BreakpointStatus` (verified / unbound with the
adapter's reason), `update_breakpoint`, `remove_breakpoint`,
`shift_breakpoints`, muting, exception filters, frames loaded on demand
(`load_frames`, `select_frame` / `selected_frame`), `scopes` and
`children` (variables expanded lazily through references),
`set_variable`, `evaluate` with an `EvaluateContext`, watches, and a
typed console (`ConsoleEntry`). `DebugState` gained `Starting`;
`DebugEvent` gained `ThreadsChanged`, `Output`, `FrameSelected`,
`Ended(reason)` and `WatchesChanged`. `RunConfiguration` gained
`DebugSettings` (adapter, attach, JSON arguments; `[debug]` in the
configuration's TOML file) and `RunService` gained
`runnable_configuration`.

| Plan item | Delivered |
|---|---|
| `ferro_dap`: launch and attach | ✔ `launch` turns a run configuration into the adapter's arguments: `cargo run` / `cargo test` (a `cargo build` / `cargo test --no-run` with JSON messages finds the executable; test filters and arguments after `--` go to it), `python file` / `-m module` / `pytest`, `go run` / `go test -run`, `node` / `npx` / `npm run`, `dotnet run` (a `dotnet build` finds the assembly), any other program natively. `[debug] attach = true` sends `attach`; `[debug.arguments]` is merged over the arguments like a `launch.json` entry. Adapters over stdio or a local port; `runInTerminal` runs the debuggee with its output in the console; `startDebugging` child sessions (js-debug) with ids made unique per session |
| Breakpoints: conditional, logpoints, on exceptions | ✔ condition, hit count and log message per breakpoint (a right click in the glyph margin or Edit Breakpoint opens the properties dialog); verified / unbound state from the adapter, shown in the glyph (grey, with the reason as tooltip); the adapter's exception filters in the Breakpoints tab; Mute Breakpoints; breakpoints follow inserted and deleted lines; kept with watches and exception choices in `<data>/debugger/<project>.json` |
| Step Over / Into / Out, Run to Cursor | ✔ actions and toolbar; Run to Cursor without a session debugs the selected configuration and stops at the caret (a one-shot breakpoint) |
| Threads, call stack | ✔ threads with their state; the stack of the stopped thread (others on demand); library frames (no source, outside the project, or marked subtle) are collapsed; selecting a frame moves the editor and the variables |
| Variables (lazily expanded) | ✔ scopes, then children loaded when expanded; expansion is kept across steps; Set Value (F2 or double click) through `setVariable` |
| Watches | ✔ above the variables, evaluated again at every stop; Add to Watches takes the selection or the expression at the caret |
| Evaluate Expression (console and hover) | ✔ the debug console evaluates in the selected frame; Evaluate Expression (JetBrains Alt+F8) opens it with the expression at the caret; while paused the editor's hover shows `expression = value` above the language server's hover (`[debugger] hover_values`) |
| Inline values in the editor | ✔ values of the variables each line mentions, from up to 60 lines above the execution point (`[debugger] inline_values`); the execution point's line is tinted, with an arrow in the glyph margin (dimmer for an outer frame) |
| Debugger console | ✔ stdout / stderr / adapter messages / evaluations, coloured; ANSI sequences stripped; 20k entries kept |
| Adapters: CodeLLDB, GDB, debugpy, java-debug, js-debug, delve, netcoredbg | ✔ CodeLLDB (`--port`), lldb-dap (also `lldb-vscode`), GDB 14+ (`--interpreter=dap`), debugpy (the configuration's interpreter, FerroIDE's install, or `PATH`), js-debug (`dapDebugServer.js`), Delve (`dlv dap`), netcoredbg; looked up in `<data>/debuggers/<id>`, then on `PATH`; `[debugger.adapters.<id>] command / args` replaces the command or adds an adapter of one's own. Install Debugger installs debugpy (pip) and Delve (`go install`); the others name their release page. java-debug: see deviations |
| Debug configurations integrated with Run Configurations | ✔ Debug runs the selected configuration (or the ▶ runnable / test at the caret) under the debugger; `[debug]` in `.ferroide/run/<id>.toml` |

New actions (Run menu, Command Palette): Resume Program, Pause Program,
Step Over, Step Into, Step Out, Run to Cursor, Evaluate Expression, Add to
Watches, View Breakpoints, Edit Breakpoint, Enable / Disable Breakpoint,
Mute Breakpoints, Install Debugger. Debug resumes while paused, and Stop
stops the debug session first. Keys: VS Code F5 / F10 / F11 / Shift+F11 /
F6 / Ctrl+F10; JetBrains F9 / F8 / F7 / Shift+F8 / Alt+F9 / Alt+F8 /
Ctrl+Shift+F8 (macOS Cmd+Alt+R, Cmd+Shift+F8); Zed F5 / Shift+F5 / F10 /
F11 / Shift+F11 / F6; Emacs GUD `C-x C-a` chords. Settings: a new
`[debugger]` section (`inline_values`, `hover_values`, `adapters`).

**Definition of Done:**

| Criterion | How it is checked | Result |
|---|---|---|
| Debugging works in at least six languages | `crates/ferro_dap/tests/real_adapters.rs` with real adapters (skipped when missing, required with `FERRO_DAP_REQUIRE`); `launch.rs` unit tests for the launch arguments of every language; `tests/service.rs` and `ferro_workspace/src/tests_debug.rs` against the in-process fake adapter | Python with real **debugpy 1.8** on Windows 11 here: breakpoints, a conditional breakpoint, step into / over / out, locals and a dictionary expanded, evaluation, a stop on an uncaught exception, stop. Rust / C / C++ (CodeLLDB, lldb-dap, GDB), Go (Delve), JavaScript / TypeScript (js-debug; child sessions through the fake adapter) and C# (netcoredbg): launch arguments unit-tested, **not run against the real adapters**, none of which is installed here. Java: not supported (see deviations). **Partial** |
| An adapter crash does not affect IDE stability | the fake adapter dies mid-session (`crash`) in the service and window tests; a launch error; a real debugpy stopped while paused | ✔ the session ends with the adapter's exit code and last stderr lines (a notification and the Debug tool window), requests in flight fail instead of hanging, and a new session starts normally. Adapter I/O runs on its own threads with timeouts; a panic while handling a message ends the session, not the IDE |

Tests: `ferro_dap` 23 unit tests (framing, error messages, capabilities,
adapters and overrides, launch arguments per language, Cargo / dotnet
output, the state file, ids), 11 service tests on the fake adapter
(breakpoints, steps, variables, Set Value, conditions, hit counts,
logpoints, unbound breakpoints, Run to Cursor, exceptions, pause and stop,
stop on entry, a crash, a launch error, child sessions, persistence) and 2
tests with real debugpy; 5 mock tests; the `[debug]` table in
`ferro_tasks`; in `ferro_workspace` the editor helpers (expression at the
caret, inline values, line moves), 4 window tests in `tests_debug.rs` (the
whole flow from the run selector, a crash, breakpoints following Enter,
the demo session) and the Debug tool window on the mock in
`tests_panels.rs`.

### Deviations from the plan

- **DAP types are hand-written** for the requests and events FerroIDE
  uses (decoded leniently), not generated from the JSON schema.
- **Java is not debuggable yet**: java-debug runs inside jdtls as a
  plugin, started through `vscode.java.startDebugSession`, which needs the
  language service to load the plugin bundle and run that command.
- **One debug session at a time** (with its child sessions); Run and
  Debug can still run side by side.
- **Before-launch tasks are not run when debugging**; the Cargo and .NET
  builds that find the program are. `cargo test` building several test
  executables debugs the first (the console says which). `dotnet test`
  cannot be debugged (attach to the test host instead).
- **No stdin for the debuggee**; `runInTerminal` runs it with its output
  in the debug console.
- **Inline values match names**, not scopes: a shadowed variable, or a
  name used for something else on an earlier line, shows the value of the
  one in scope.
- **Breakpoints move with edits made in the editor**; edits made outside
  (a `git pull`) do not move them.
- **Install Debugger downloads no release archives** (CodeLLDB, js-debug,
  netcoredbg, lldb-dap), as in Stage 6.
- **No function, data or instruction breakpoints**, disassembly, memory
  view, Restart Frame or Jump to Line; Set Value needs the adapter's
  `setVariable`.
- **`[debugger] adapters` apply to projects opened afterwards**
  (`inline_values` and `hover_values` apply at once).

### Open items

- The new CI job `debuggers` runs `real_adapters.rs` with debugpy (not
  run on GitHub yet); real-adapter tests for CodeLLDB / GDB, Delve,
  js-debug and netcoredbg, and their installs in that job. The Unix
  process-group path of the adapter launcher has not run.
- java-debug through jdtls.
- Driving the window with a real adapter end to end (the window tests use
  the fake adapter).


## Stage 11 — Extension system (milestone M4 "Beta")

Two new crates. `ferro_extension_api` is the SDK: the WIT world
(`wit/extension.wit`, package `ferro:extension@0.1.0`) and Rust bindings
for guests built for `wasm32-wasip2`, with an `Extension` trait whose
methods all have defaults and a `register_extension!` macro.
`ferro_extensions` is the host, with no GUI dependency: manifests
(`extension.toml`), the component runtime on wasmtime, permissions, the
manager of built-in, installed and development extensions, signed
packages, the Git-based registry and the `ferro-ext` CLI. The guide for
authors is [extensions.md](extensions.md).

| Plan item | Delivered |
|---|---|
| Host: `wasmtime` + Component Model, API in WIT | ✔ wasmtime **36 LTS** (the line tree-sitter's optional `wasm` feature uses, so there is one wasmtime); `bindgen!` over the SDK's WIT; WASI 0.2 with no preopened folders, environment, arguments or sockets; stdout dropped, stderr kept to report panics. Components are compiled on their first call (lazy activation, never at startup) on a worker thread per extension |
| Registration of Language Packs | ✔ `languages = [...]` folders with `language.toml` + queries, added after the built-in packs and before the user's own; packs use linked grammars (see deviations) |
| LSP / DAP adapters | ✔ `[[language_servers]]` (added to the packs they serve) and `[[debug_adapters]]`, with a static command or `from_extension = true` — the component's `language-server-command` / `debug-adapter-command`, reached through new hooks: `ferro_lsp::CommandProvider` in `LspOptions` and `ferro_dap::AdapterProvider` in `DapOptions` (the user's `[lsp.servers]` / `[debugger.adapters]` overrides win) |
| Actions | ✔ `[[actions]]` run the component's `run-action` with the project, active file, language, selection and caret; the outcome can notify, replace the selection, open a location and refresh panels. Listed in the Command Palette (category = extension name) and bindable from the manifest (`keys`), never over a built-in binding |
| Themes, snippets, run templates | ✔ GPUI Kit theme files (listed in Settings → Appearance → Theme); `[[snippets]]` in completion by prefix (expanded with the LSP snippet → text conversion of Stage 6); `[[run_templates]]` offered when a marker file is in the project root |
| Data-driven panels (no GUI code) | ✔ `[[panels]]`: the component returns rows (id, parent, label, detail, icon, location, expanded); FerroIDE renders them in the new **Extensions** tool window (right dock) — tree, keyboard navigation, refresh, a row with a location opens it, others call `panel-activate` |
| Permissions: network, processes, file system, with user approval | ✔ `[permissions] filesystem = none/read/write` (the project only, `..` and links out refused), `process = [programs]` (a bare name from `PATH`; paths only with `*`), `network = [hosts]` (`*.domain` patterns; downloads through the system `curl`, redirects only with `*`). Effective = declared ∩ approved; built-in extensions are trusted. Approval in Settings → Extensions (or by installing from the registry, whose row lists the permissions); an update asking for more waits for approval |
| Memory and time limits | ✔ `StoreLimits` (default 64 MiB, trap on growth failure) and epoch interruption (default 5 s per call), both in `[extensions]`; host calls (process, download) have their own 30 s limit |
| An extension crash does not affect the IDE | ✔ a trap (panic, limit) discards the instance and the next call reloads it; three faults in five minutes disable it until **Enable Again**; a stuck host call is abandoned after the call's time plus 60 s; panics in host functions are caught on the worker thread. The IDE sees an error and shows a notification |
| Registry: index in a Git repository, package signatures, background updates | ✔ `index.toml` in a Git repository (shallow clone under `<data>/extensions/registry/`, refreshed with `git fetch`); packages are deterministic `.ferroext` (gzipped tar) files checked by SHA-256 and an Ed25519 signature over it against `[extensions] trusted_keys`; unpacking refuses links and paths out. Background check a minute after start and every `update_interval_hours`: updates that need no new permissions install, the others are listed |
| SDK: crate, project template, documentation | ✔ `ferro_extension_api`, `extensions/template/` (builds with `ferro-ext build`), [extensions.md](extensions.md); `ferro-ext build / check / pack / keygen / publish` |

Window: **Settings → Extensions** (Installed: origin, contributions,
permissions with Approve / Revoke, enable switch, Uninstall, last fault
with Enable Again; Registry: install / update with the permissions
shown), **File ▸ Extensions** (Extensions…, Install from File…, Install
from Folder… — a development folder used in place, Check for Updates,
Reload), the **Extensions** tool window, EN/PL strings. Settings: a new
`[extensions]` section (`registry`, `trusted_keys`, `allow_unsigned`,
`auto_update`, `update_interval_hours`, `memory_limit_mb`,
`call_time_limit_ms`, `settings.<id>` read by the `setting` host
function). The settings no longer reset an unknown theme name (it may
belong to an extension); an unknown theme still falls back to Ferro Dark
when applied.

**Definition of Done — milestone M4 "Beta":**

| Criterion | How it is checked | Result |
|---|---|---|
| Three sample extensions: a language, a theme, a tool | `extensions/samples/`: **lang-vue** (Vue single-file components on the HTML grammar with TypeScript/JavaScript/CSS injected by `lang`, structure, 4 snippets, a Vite run template, the Vue language server), **dusk-theme** (Ferro Dusk), **toolbox** (component: 8 text actions — sort lines, case changes, Base64, insert date — and a Project Statistics panel reading the project). `ferro_extensions/tests/manager.rs` installs each and checks what it contributes (TypeScript highlighted inside `<script lang="ts">`, the toolbox's actions and panel against a real folder); `ferro_workspace/src/tests_extensions.rs` runs a toolbox action on an editor's selection and opens its panel in the window | ✔ |
| At least five built-in Language Packs migrated to the extension format | Lua, Ruby, Bash, SQL and YAML moved from `languages/` to `extensions/builtin/lang-*/` (manifest + queries unchanged), embedded by `ferro_extensions/build.rs` and added through the manager; detection and query compilation tested in `manager.rs`, `ferro_languages` tests load the same folders | ✔ 5 |

Tests: `ferro_extensions` — 4 unit tests (permission intersection,
program and host matching, project paths), 8 runtime tests against the
`probe` test component (`tests/fixtures/probe`: every export and host
function; laziness, state, the sandbox without ambient access, approved
permissions limited to the project, a panic, an endless loop, a memory
hog, disabling after repeated faults and reset), 7 manager tests
(built-in packs, samples and template valid, approval of a language
server, themes, the toolbox, the registry in a temporary Git repository
with signatures, tampering, an untrusted key, an unsigned package, a
silent update and one waiting for new permissions, deterministic packages
and safe unpacking); the toolbox's own unit test; `ferro_settings`,
`ferro_languages` updated; in `ferro_workspace`, 5 window tests in
`tests_extensions.rs` (built-in packs, a toolbox action on the editor's
selection and in the Command Palette, the Extensions tool window, Vue
snippets in completion and run templates, the Settings page). All of
`ferro_workspace` (214 tests), `ferro_extensions`, `ferro_languages`,
`ferro_lsp`, `ferro_dap`, `ferro_tasks`, `ferro_settings`, `ferro_index`,
`ferro_keymap`, `ferro_i18n` and `ferro_ui` pass on Windows 11 here;
clippy with `-D warnings` is clean.

The components are built by the tests themselves (`cargo build --target
wasm32-wasip2`, into `target/extensions`); without the target the tests
that need a component are skipped unless `FERRO_EXT_REQUIRE` is set. The
target is now in `rust-toolchain.toml`, and a new CI job `extensions`
runs with `FERRO_EXT_REQUIRE`.

### Deviations from the plan

- **No WebAssembly grammars.** Packs in extensions use grammars linked
  into FerroIDE. tree-sitter's WASM grammars need a parser with a wasm
  store, and GPUI Kit's highlighter creates its own parsers; a new
  language whose grammar is not linked gets detection, comments,
  brackets, indentation and its language server, but no highlighting. The
  same wasmtime line was chosen so WASM grammars can be added later.
- **Approval is all or nothing per extension** (what it declares), not
  per permission; Revoke takes all back.
- **Built-in extensions are data only** and trusted; they can be disabled,
  not uninstalled.
- **Extension changes apply at once, but** language servers of a newly
  enabled language start only in projects opened afterwards (open
  projects keep the registry they started with), and a disabled
  extension's theme stays registered until restart (the current theme
  falls back to Ferro Dark if it disappears).
- **Downloads use the system `curl`** (`http-get`, `https` archives in
  the index) instead of an HTTP client crate; the registry itself is
  fetched with `git`.
- **No compiled-component cache**: a component is compiled on its first
  call in each run (≈0.1–0.5 s for the samples); wasmtime's deserialize
  is `unsafe`, which the workspace denies.
- **There is no public FerroIDE registry yet**: `[extensions] registry`
  is empty by default; any Git repository made with `ferro-ext publish`
  works.
- **Extension debug adapters** are used by run configurations that name
  them (`[debug] adapter = "<id>"`); `languages` in `[[debug_adapters]]`
  does not choose them automatically.
- **Panels** are one Extensions tool window with a button per panel, not
  a tool window per panel.

### Open items

- WebAssembly grammars (a wasm store for GPUI Kit's parsers).
- A public registry repository and FerroIDE's publisher key.
- Running the `extensions` CI job on GitHub (it has not run yet) and the
  Unix paths of `run-process` and `http-get`.
- Per-permission approval and a dialog at install time for packages from
  disk.


## Stage 12 — "Ultimate" class tools

Four new GUI-free crates and three new service contracts in
`ferro_services` (`DatabaseService`, `HttpService`, `DockerService`, with
empty `NoDatabases` / `NoHttpClient` / `NoDocker` implementations for the
mocks). `ferro_runtime` is the single background Tokio runtime of ADR-002,
created on first use; `ferro_tools_db`, `ferro_tools_http` and
`ferro_tools_docker` are the tools. In the window they live under
`ferro_workspace::tools`, are created with a project opened from disk
(`tools::install`), and do nothing before a view uses them.

| Plan item | Delivered |
|---|---|
| Database Tools: connections (PostgreSQL, MySQL/MariaDB, SQLite, MSSQL) | ✔ data sources in the project's `.ferroide/databases.toml` (committable, never a password; a password typed into a URL is stripped); passwords for the session or saved in `<data>/databases/credentials.toml`; Add / Edit Data Source dialog with Test Connection, SSL / encryption options, read-only sources (only queries run). PostgreSQL and MySQL/MariaDB through `sqlx` 0.9, SQL Server through `tiberius` 0.13 (SQL or Windows authentication), both on the Tokio runtime with rustls on ring; SQLite through `rusqlite` (see deviations). One connection per session, reconnected after a lost one |
| Schema explorer | ✔ the **Database** tool window: sources (with connection state) → schemas → tables / views → columns (type, NOT NULL, default, primary key), keys (primary, foreign with target), indexes; loaded level by level from each engine's catalog, cached until Refresh or DDL; a failed login offers the password dialog |
| SQL console with schema-based suggestions | ✔ a console tab per source (Execute: the selection or the statement at the caret; Execute Script; Cancel), its text kept in `<data>/consoles/<project>/<source>.sql`; scripts split per engine (quotes, comments, PostgreSQL dollar quoting, MySQL `#`, SQL Server `GO`); completion of tables after `FROM`/`JOIN`, columns of `alias.`, columns of the statement's tables in select lists and conditions, keywords and functions, names quoted when needed; an output log with rows, rows affected, timings and errors |
| Results in a DataTable with virtual scrolling | ✔ GPUI Kit's `DataTable`; result sets read page by page (`[database] page_size`, 500) from the cursor the session keeps open — PostgreSQL's simple protocol and MySQL's text protocol give each value as the server prints it; NULLs marked, numbers right-aligned; a tab per result set |
| Data editing | ✔ table data tabs (double-click a table or view; a `WHERE` filter); results of a single-table `SELECT` that include the whole primary key are editable too: edit cells (double-click), Set NULL, add and delete rows, Revert, **Submit** in one transaction, refused when a change would hit other than exactly one row |
| CSV / JSON export | ✔ Export runs the statement again in its own session and streams every row (not only the loaded page) to CSV (RFC 4180) or JSON (columns in order; numbers, booleans and JSON typed) |
| HTTP Client: `.http` / `.rest` files | ✔ JetBrains / VS Code REST Client syntax: `###` blocks and titles, `# @name`, query continuation lines, headers, bodies (inline, `< file`, `<@ file` with variables), `>> file` / `>>! file` output, `# @no-redirect`, `# @no-cookie-jar`, `# @timeout`; a built-in `lang-http` pack detects the files; ▶ at every request (one click sends), Run at Caret and Send HTTP Request send the request at the caret with the editor's unsaved text |
| Environment variables | ✔ `http-client.env.json` and `http-client.private.env.json` (with `$shared`) from the file's folder up to the project root; file variables (`@name = value`, nested); `{{$uuid}}`, `{{$timestamp}}`, `{{$isoTimestamp}}`, `{{$randomInt}}`, `{{$random.integer(a, b)}}`, `{{$processEnv NAME}}`; chained requests `{{login.response.body.$.token}}` (a JSONPath subset) and `.headers.X`; unknown names are reported. Select HTTP Environment, also from the editor toolbar and the responses tab |
| Request history | ✔ the last `[http_client] history_limit` (50) exchanges per project in `<data>/http-client/<project>/history.json` (bodies up to 256 KiB), listed in the **HTTP Responses** tab with Send Again and Clear |
| Highlighted responses | ✔ status, time, size, HTTP version; the body in a read-only editor highlighted by content type (JSON pretty-printed, XML, HTML, …); charsets decoded; binary bodies summarized; Headers and Request tabs. `reqwest` 0.13 (HTTP/2, gzip, deflate, cookies, system proxy) on the Tokio runtime |
| Docker / Services: containers, logs, images (`bollard`) | ✔ the Services tool window's **Docker** node connects (to `[docker] host`, `DOCKER_HOST` or the local socket / named pipe) when expanded: containers grouped by Compose project with state, image, status and ports; images with size; Start, Stop, Restart, Pause / Unpause, Remove; the selected container's log follows live (stdout / stderr) beside its `docker inspect`; the daemon's events refresh the tree |
| Markdown: live preview | ✔ Toggle Markdown Preview (VS Code / Zed Ctrl+K V; a button in the editor toolbar; `[markdown] open_preview` opens it with every Markdown file) beside the editor; follows typing after `[markdown] update_delay_ms`; GPUI Kit's Markdown renderer (tables, task lists, highlighted code blocks); links to project files open them (headings by slug), web links open the browser, images resolve relative to the file |
| Mermaid diagrams (P2) | ✘ not started: Mermaid blocks show as code |
| Remote development (P2, preparation): `ferro-server` over SSH | ✔ the architecture: [ADR-006](adr/ADR-006-remote-development.md) (the service traits as the protocol, OpenSSH transport, what stays local and what runs remotely, install, reconnection, security). Not implemented |

New actions (Tools menu, Command Palette; category **Tools**): Add Data
Source, Open SQL Console, Execute Statement (Ctrl+Enter in a console;
Emacs `C-c C-c`), Execute Script (Ctrl+Shift+Enter; Emacs `C-c C-b`),
Cancel Statement (JetBrains Ctrl+F2), Send HTTP Request (VS Code / Zed /
Sublime Ctrl+Alt+R, Emacs `C-c C-v`), Show HTTP Responses, Select HTTP
Environment, Toggle Markdown Preview; the console's keys use a new
`FerroSqlConsole > Input` context. Settings: `[database] page_size`,
`[http_client] timeout_secs / follow_redirects / history_limit`,
`[docker] host`, `[markdown] open_preview / update_delay_ms`. EN/PL
strings in `tools.ftl`. Restored layouts bring back consoles, table data
tabs, HTTP Responses and previews (without connecting until shown).

**Definition of Done:**

| Criterion | How it is checked | Result |
|---|---|---|
| Each tool loads lazily and does not increase startup time or memory until it is used | `tests_tools::tools_stay_idle_until_used`: a project with data sources and an `.http` file, tool windows toggled and frames drawn — Database Tools read no file and open no session, the HTTP Client builds no client (so no runtime) and reads no history, Docker is not connected; showing the Database tool window reads the sources but still connects nothing. Restored console / table / response tabs start work on their first frame. `ferroide <project> --exit-after-first-frame` now also prints `rss_mb` and `background_runtime` | ✔ The same `spike` build opening a plain project and one with two data sources and an `.http` file (median of 5 runs, Windows 11 here): first frame 286.2 vs 291.4 ms (within run-to-run noise), RSS 101.6 vs 100.9 MB, `background_runtime=false` in both, the SQLite file never opened. Weak-profile run pending |

Tests: `ferro_runtime` 3; `ferro_tools_db` 27 unit tests (lexer and
splitter per engine, read-only and DDL detection, single-table queries,
edit statements and quoting, completion, export, catalog parsing, the
sources file and credentials) and 9 integration tests in `tests/db.rs`
(paging through an open result, scripts stopped by errors, the explorer
with keys and indexes, completion from the schema, edits in one
transaction with rollback, export of every row, read-only sources,
Cancel interrupting a long statement, unreachable servers) — on SQLite
here, and on PostgreSQL, MySQL and SQL Server when `FERRO_DB_PG_URL`,
`FERRO_DB_MYSQL_URL` and `FERRO_DB_MSSQL` are set (the new CI job
`databases` starts the three servers). All 9 pass on PostgreSQL 16,
MySQL 8.4, MariaDB 11 and SQL Server 2022 (containers, 2026-12-01). That
run found and fixed: MySQL 8 logins without TLS need `sqlx`'s
`mysql-rsa` feature (`caching_sha2_password`); a SQL Server connection
string with `user=`/`password=` was overridden by Windows authentication
when the source's user field was empty; the explorer test used an inline
`REFERENCES`, which MySQL before 9.0 ignores. `ferro_tools_http` 7 unit tests
and 6 tests against an in-process HTTP server (environments, chained
requests, body files, redirects, charsets, binary output files, timeouts,
history); `ferro_tools_docker` 3 tests against a fake Docker Engine API
daemon (listing, actions, the event stream, multiplexed logs, errors);
in `ferro_workspace` the grid, preview, HTTP and dialog unit tests and 6
window tests in `tests_tools.rs` (lazy loading, a SQL console script with
edits submitted and exported on SQLite, table data with a filter and the
explorer, an `.http` request from its ▶ with an environment, the
Markdown preview following an edit, the Services tool window connecting
to Docker only when expanded).

### Deviations from the plan

- **SQLite through `rusqlite`, not `sqlx`**: `ferro_db` already links
  SQLite through `rusqlite`, and two `libsqlite3-sys` versions cannot be
  linked into one binary.
- **One open result set per session**: in a script, every result set but
  the last holds its first page only (marked "only the first page").
- **Edits write text literals** (every engine converts them to the
  column's type); binary columns show as hex and are not edited.
- **Passwords are saved in a file** in the data folder (readable only by
  the user on Unix), not in the OS keychain.
- **HTTP response handlers (`> {% … %}`) are skipped**: there is no
  JavaScript engine; chaining uses named responses instead. No GraphQL or
  WebSocket requests. The selected environment lasts for the session.
- **`.http` files are not highlighted**: there is no linked grammar; the
  `lang-http` pack gives detection and comments. The `ferro_languages`
  test now allows exactly this grammar-less built-in pack.
- **Docker**: local or `[docker] host` daemons; no TLS connections, no
  Compose up / down, no image pull or build.
- **The Markdown preview does not scroll with the editor.**

### Open items

- Running the `databases` CI job (it has not run yet). The integration
  tests pass locally on all engines; the manual UI pass (explorer, console,
  paging, cell edits, export, Cancel) on those servers is still to do.
- Mermaid diagrams (P2), the OS keychain for passwords, response handler
  scripts, scroll sync of the Markdown preview.
- `ferro-server` (ADR-006).

## Stage 13 — AI Assistant (optional)

A new GUI-free crate, `ferro_tools_ai`, and a new service contract in
`ferro_services` (`AiService`, with `NoAi` for the mocks and `ScriptedAi`
for tests and the storybook). In the window the assistant lives under
`ferro_workspace::tools::ai`. It is **off by default** (`[ai] enabled =
false`); the service is created with the project, like the Stage 12 tools,
and does nothing until it is turned on.

| Plan item | Delivered |
|---|---|
| Module disabled by default; configurable providers (cloud APIs or local models) | ✔ `[ai]` settings and Settings › **AI Assistant** (on/off, provider, model, inline model, server, API key variable, saved API key, inline completion and its delay, confirmation, excluded files, Test Connection). Providers: **Anthropic** (Messages API with streaming; default model `claude-opus-5-5`; effort per feature where the model takes it; server-side fallbacks for refusals on Anthropic's own server), **OpenAI-compatible** Chat Completions (OpenAI, LM Studio, vLLM, llama.cpp, OpenRouter, gateways; no key needed for a local server), **Ollama** (`/api/chat`). Rust has no official Anthropic SDK, so requests are plain HTTP with `reqwest` (rustls on ring) on `ferro_runtime`'s Tokio runtime. API keys come from an environment variable (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY` or `[ai] api_key_env`) or from `<data>/ai/credentials.toml` (user-only on Unix) — never `settings.toml`. Settings changes apply to open windows at once |
| Inline completion | ✔ ghost text through GPUI Kit's inline completion hook: after `[ai] inline_delay_ms` (400) of no typing the editor asks with up to 6000 characters before and 2000 after the caret; Tab accepts, typing on cancels the request (the connection is closed). Answers are cleaned (fences, echoes of the current line and of the code after the caret, at most 12 lines). An optional faster `[ai] inline_model` |
| Chat with project context | ✔ the **AI Assistant** tool window (right dock; VS Code Ctrl+Alt+I, Zed Ctrl+?): questions carry the project's name and top-level entries and, while ticked, the active editor's text (unsaved edits included, cut to `[ai] max_context_chars`); answers stream in as Markdown; earlier turns go with each question; Stop, New Chat; a refused or truncated answer says so |
| Explaining and transforming a selection | ✔ Explain Selection with AI (answered in the chat, with the selection's file and line); Transform Selection with AI… (a dialog: the instruction, the rewrite streaming in, Replace Selection as one undoable edit — refused if the text changed meanwhile) |
| Commit message suggestions | ✔ Generate Commit Message with AI (a ✨ button in the Commit tool window and an action): the checked files' diffs (up to 30 000 characters) and the last 10 commit subjects for style; the message streams into the field |
| Full control of data: preview of what is sent | ✔ before a chat, explain or commit message request a dialog shows the provider, model and server, what is attached (files, selection, diffs, with sizes) and on request the exact HTTP request (headers with the key as `***`, the JSON body); Send / Cancel / "Don't ask again" (`[ai] confirm_before_sending`). Transform shows its request in its own dialog. The **AI Request Log** lists every request of the session (inline completions included) with its outcome |
| Full control of data: excluded files and directories | ✔ `[ai] exclude` glob patterns (matched against the project-relative path and the file name; defaults cover `.env`, keys, certificates, `.ssh`, `secrets/`, `credentials*`) and the project's `.aiignore` (gitignore syntax, re-read when it changes). An excluded file is never attached, gets no inline completion, cannot be explained or transformed, is not named in the project overview, and its diff is only counted in a commit message request; the service also refuses any request whose context names an excluded file |

New actions (Tools menu, Command Palette): AI Assistant (tool window),
New AI Chat, Explain Selection with AI, Transform Selection with AI…,
Generate Commit Message with AI, AI Request Log. While the assistant is
off they say how to turn it on. Settings: `[ai] enabled / provider / model
/ inline_model / base_url / api_key_env / inline_completion /
inline_delay_ms / confirm_before_sending / exclude / max_context_chars /
timeout_secs`. EN/PL strings in `ai.ftl`.

**Definition of Done:**

| Criterion | How it is checked | Result |
|---|---|---|
| Zero impact on startup and memory when the module is disabled | `tests_ai::a_disabled_assistant_costs_nothing`: a project with files opened, tool windows toggled, frames drawn and text typed — no AI tool window is built and its status-bar toggle is hidden, the service reads nothing (not even the saved keys), builds no HTTP client (so no runtime) and logs no request; the editor's inline completion hook returns at once without a request; the AI actions only show a notification | ✔ in the window tests. Measured: the `spike` build opening a small project from disk with the assistant off (median of 5 warm runs, Windows 11 here, with four database containers running in WSL): first frame 320.6 ms, RSS 109.4 MB, `background_runtime=false`. Not yet compared with a build without the module under the same conditions (the Stage 12 figures, 286 ms / 101.6 MB, were taken on an idle machine and another project) |

Tests: `ferro_services` 3 (`NoAi`, `ScriptedAi`, collecting answers);
`ferro_tools_ai` 21 unit tests (options and keys, exclusions and
`.aiignore`, requests of each provider, streamed answers of each protocol
incl. thinking, refusals, errors, split UTF-8, prompts and answer
clean-up) and 4 tests against in-process servers (Anthropic, OpenAI-
compatible and Ollama streams; a 401 and an unreachable server; dropping
the answer closes the connection); `ferro_workspace` 7 window tests in
`tests_ai.rs` (the disabled assistant is inert; the chat attaches the
active file but never an excluded one and carries earlier turns; nothing
is sent before consent and "Don't ask again" turns it off; Explain and
Transform; inline completions, none for excluded files or when off; the
Commit tool window's message; Settings turn the assistant on and off for
an open window).

### Deviations from the plan

- **Inline completion uses the chat endpoint** with a cursor marker, not
  fill-in-the-middle APIs (which only some local models offer).
- **The chat's project context** is the project's top level and the active
  file; there is no retrieval over the whole project and no `@file`
  mentions yet. Conversations last for the session.
- **API keys are kept in a file** in the data folder, not in the OS
  keychain (as Database Tools passwords). Anthropic is reached with an API
  key only (no OAuth profiles).

### Open items

- Measuring startup and memory with the assistant off against a build without it, on an idle machine and on the weak profile.
- Trying each provider against its real service (only in-process servers
  were used here).

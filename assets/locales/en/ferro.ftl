## FerroIDE — English UI strings.
## Every message here must also exist in pl/ferro.ftl (checked by tests).

## Menus
menu-file = File
menu-edit = Edit
menu-view = View
menu-window = Window
menu-run = Run
menu-help = Help
menu-tool-windows = Tool Windows
menu-appearance = Appearance
menu-language = Language
menu-keymap = Keymap
menu-navigate = Navigate
menu-code = Code
menu-vcs = Git

## Action categories (Find Action)
category-file = File
category-view = View
category-navigate = Navigate
category-code = Code
category-vcs = Version Control
category-tool-windows = Tool Windows
category-editor = Editor
category-run = Run
category-appearance = Appearance
category-help = Help

## Actions
action-new-project = New Project…
action-open-project = Open…
action-get-from-vcs = Get from VCS…
action-add-folder-to-project = Add Folder to Project…
action-trust-project = Trust Project
action-close-project = Close Project
action-new-window = New Window
action-save = Save
action-save-all = Save All
action-reload-from-disk = Reload from Disk
action-open-settings = Settings…
action-quit = Exit
action-find-action = Find Action…
action-search-everywhere = Search Everywhere
action-hide-all-tool-windows = Hide All Tool Windows
action-maximize-tool-window = Maximize Tool Window
action-reset-layout = Restore Default Layout
action-toggle-compact-mode = Compact Mode
action-zoom-in-ui = Zoom In IDE
action-zoom-out-ui = Zoom Out IDE
action-reset-ui-zoom = Reset IDE Zoom
action-toggle-project = Project
action-toggle-commit = Commit
action-toggle-structure = Structure
action-toggle-run = Run
action-toggle-debug = Debug
action-toggle-problems = Problems
action-toggle-git = Git
action-toggle-terminal = Terminal
action-toggle-todo = TODO
action-toggle-notifications = Notifications
action-toggle-database = Database
action-toggle-build = Build
action-close-tab = Close Tab
action-close-other-tabs = Close Other Tabs
action-close-all-tabs = Close All Tabs
action-pin-tab = Pin / Unpin Tab
action-next-tab = Select Next Tab
action-previous-tab = Select Previous Tab
action-split-right = Split Right
action-split-down = Split Down
action-duplicate-line-down = Copy Line Down
action-duplicate-line-up = Copy Line Up
action-move-line-up = Move Line Up
action-move-line-down = Move Line Down
action-delete-line = Delete Line
action-toggle-line-comment = Toggle Line Comment
action-toggle-block-comment = Toggle Block Comment
action-select-next-occurrence = Add Selection to Next Occurrence
action-select-all-occurrences = Select All Occurrences
action-add-cursor-above = Add Cursor Above
action-add-cursor-below = Add Cursor Below
action-expand-selection = Expand Selection
action-shrink-selection = Shrink Selection
action-auto-indent-lines = Auto-Indent Lines
action-toggle-soft-wrap = Toggle Soft Wrap
action-toggle-whitespace = Toggle Whitespace
action-run = Run
action-debug = Debug
action-stop = Stop
action-theme-dark = Ferro Dark
action-theme-light = Ferro Light
action-theme-high-contrast = High Contrast
action-language-english = Language: English
action-language-polish = Language: Polish
action-keymap-jetbrains = Keymap: JetBrains (IntelliJ IDEA)
action-keymap-zed = Keymap: Zed
action-keymap-sublime = Keymap: Sublime Text
action-keymap-emacs = Keymap: Emacs
action-toggle-vim-mode = Toggle Vim Mode
action-new-file = New File…
action-open-settings-file = Open Settings File (settings.toml)
action-open-keymap-settings = Keyboard Shortcuts
action-toggle-left-dock = Toggle Left Dock
action-toggle-bottom-dock = Toggle Bottom Dock
action-toggle-right-dock = Toggle Right Dock
action-quick-open = Go to File…
action-command-palette = Show All Commands
action-go-to-symbol-in-file = Go to Symbol in File…
action-go-to-symbol-in-workspace = Go to Symbol in Workspace…
action-go-back = Back
action-go-forward = Forward
action-go-to-line = Go to Line…
action-find-in-files = Find in Files…
action-replace-in-files = Replace in Files…
action-undo-replace-in-files = Undo Replace in Files
action-recent-locations = Recent Locations…
action-toggle-bookmark = Toggle Bookmark
action-next-bookmark = Next Bookmark
action-previous-bookmark = Previous Bookmark
action-show-bookmarks = Bookmarks…
action-select-opened-file = Select Opened File
action-next-problem = Next Problem
action-previous-problem = Previous Problem
action-trigger-completion = Trigger Completion
action-quick-fix = Quick Fix…
action-quick-documentation = Quick Documentation
action-parameter-info = Parameter Info
action-rename-symbol = Rename Symbol…
action-toggle-breakpoint = Toggle Breakpoint
action-new-terminal = New Terminal
action-run-at-caret = Run Test or Main at Caret
action-debug-at-caret = Debug Test or Main at Caret
action-rerun-failed-tests = Rerun Failed Tests
action-toggle-services = Services
action-reopen-closed-tab = Reopen Closed Tab
action-edit-run-configurations = Edit Run Configurations…
action-resume = Resume Program
action-pause = Pause Program
action-step-over = Step Over
action-step-into = Step Into
action-step-out = Step Out
action-run-to-cursor = Run to Cursor
action-evaluate-expression = Evaluate Expression…
action-add-to-watches = Add to Watches
action-view-breakpoints = View Breakpoints…
action-edit-breakpoint = Edit Breakpoint…
action-toggle-breakpoint-enabled = Enable / Disable Breakpoint
action-mute-breakpoints = Mute Breakpoints
action-install-debugger = Install Debugger
action-show-diff = Show Diff
action-resolve-conflicts = Resolve Conflicts…
action-keymap-vscode = Keymap: VS Code
action-show-welcome = Welcome Screen
action-about = About FerroIDE

## Tool windows
tool-project = Project
tool-commit = Commit
tool-structure = Structure
tool-run = Run
tool-debug = Debug
tool-problems = Problems
tool-git = Git
tool-terminal = Terminal
tool-todo = TODO
tool-notifications = Notifications
tool-database = Database
tool-build = Build
tool-empty = Nothing to show yet
tree-loading = Loading…
tree-load-failed = Could not load
run-empty = Nothing has run yet. Press Run in the toolbar.
run-finished = Process finished with exit code { $code }
debug-empty = No active debug session
debug-session-failed = The debug session ended: { $message }
debug-install-started = Installing { $adapter }…
debug-install-done = { $adapter } is installed.
debug-install-failed = Could not install { $adapter }: { $error }
debug-install-unknown = No debugger is known for this file or run configuration.
database-empty = No data sources configured
commit-changes = Changes
commit-message = Commit message
commit-button = Commit

## Main toolbar
toolbar-project = Project
toolbar-branch = Git branch
toolbar-run-config = Run configuration
toolbar-settings = Settings
toolbar-main-menu = Main menu
dock-move-left = Dock Left
dock-move-bottom = Dock Bottom
dock-move-right = Dock Right
run-no-config = Add Configuration…
vcs-no-branch = No VCS
vcs-loading = Loading branches…
vcs-local-branches = Local
vcs-remote-branches = Remote

## Editor
editor-loading = Opening file…
editor-load-failed = The file could not be opened
tab-pinned-cannot-close = Pinned tabs are not closed. Unpin it first.

## Status bar
status-cursor = Caret position (line:column)
status-line-separator = Line separator
status-encoding = File encoding
status-indent = Indentation
status-indent-4 = 4 spaces
status-language = File language
status-memory = { $mb } MB
status-memory-tooltip = Memory used by FerroIDE (excluding language servers)
lsp-ready = OK
lsp-starting = starting
lsp-crashed = crashed
task-indexing = Indexing…

## Find Action
find-action-placeholder = Type an action name…

## Settings
settings-title = Settings
settings-theme = Theme
settings-language = Language
settings-keymap = Keymap
settings-ui-size = IDE font size
settings-layout = Layout
settings-stage-note = The full Settings window arrives in Stage 2.

## About
about-version = Version { $version }
about-stage = Stage 2 preview (M1 "UI Preview"): every main IDE view, running on mock services.
about-theme-switch = Last theme switch: { $took }

## Welcome screen
welcome-title = Welcome to FerroIDE
welcome-projects = Projects
welcome-recent = Recent projects
welcome-search = Search projects
welcome-no-projects = No recent projects
project-open-prompt = Open
project-add-folder-prompt = Add to Project
project-open-failed = Could not open { $path }: { $error }
project-untrusted = { $name } is open in safe mode: run configurations, tasks and language servers from this folder are disabled until you trust it.
project-trust = Trust Project
project-stay-safe = Stay in Safe Mode
project-untrusted-run = Trust the project before running its code (File ▸ Trust Project).
welcome-today = today
welcome-yesterday = yesterday
welcome-days-ago = { $days ->
    [one] { $days } day ago
   *[other] { $days } days ago
}

## Stage 2 shared
feature-coming-soon = This view is not available yet.
tool-services = Services
language-plain-text = Plain Text

action-go-to-definition = Go to Definition
action-go-to-declaration = Go to Declaration
action-go-to-type-definition = Go to Type Definition
action-go-to-implementation = Go to Implementation
action-find-usages = Find Usages
action-call-hierarchy = Call Hierarchy
action-type-hierarchy = Type Hierarchy
action-format-document = Format Document
action-organize-imports = Optimize Imports
action-install-language-server = Install Language Server
action-restart-language-servers = Restart Language Servers
action-toggle-power-save = Power Save Mode

## Stage 9: commit, branches and repository operations
action-commit = Commit…
action-push = Push…
action-update-project = Update Project…
action-fetch = Fetch
action-new-branch = New Branch…
action-show-branches = Branches…
action-rollback-changes = Rollback…
action-shelve-changes = Shelve Changes…
action-stash-changes = Stash Changes…
action-continue-operation = Continue Merge or Rebase
action-abort-operation = Abort Merge or Rebase
action-next-change = Next Change
action-previous-change = Previous Change
action-revert-hunk = Rollback Lines

//! Every action FerroIDE exposes, with the message id of its title.

/// Grouping shown in the Command Palette and the keymap settings, and used
/// to build menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionCategory {
    File,
    View,
    Navigate,
    Code,
    ToolWindows,
    Editor,
    Run,
    Vcs,
    Tools,
    Appearance,
    Help,
}

impl ActionCategory {
    pub const ALL: [ActionCategory; 11] = [
        ActionCategory::File,
        ActionCategory::View,
        ActionCategory::Navigate,
        ActionCategory::Code,
        ActionCategory::ToolWindows,
        ActionCategory::Editor,
        ActionCategory::Run,
        ActionCategory::Vcs,
        ActionCategory::Tools,
        ActionCategory::Appearance,
        ActionCategory::Help,
    ];

    /// Message id of the category's localized name.
    pub fn title_key(self) -> &'static str {
        match self {
            ActionCategory::File => "category-file",
            ActionCategory::View => "category-view",
            ActionCategory::Navigate => "category-navigate",
            ActionCategory::Code => "category-code",
            ActionCategory::ToolWindows => "category-tool-windows",
            ActionCategory::Editor => "category-editor",
            ActionCategory::Run => "category-run",
            ActionCategory::Vcs => "category-vcs",
            ActionCategory::Tools => "category-tools",
            ActionCategory::Appearance => "category-appearance",
            ActionCategory::Help => "category-help",
        }
    }
}

/// Static description of one action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionDescriptor {
    /// GPUI action name, `namespace::Name`.
    pub id: &'static str,
    /// Fluent message id of the action's title.
    pub title_key: &'static str,
    pub category: ActionCategory,
    /// Whether the Command Palette lists it. Internal actions stay hidden.
    pub searchable: bool,
}

const fn a(
    id: &'static str,
    title_key: &'static str,
    category: ActionCategory,
) -> ActionDescriptor {
    ActionDescriptor {
        id,
        title_key,
        category,
        searchable: true,
    }
}

/// Look an action up by id.
pub fn action(id: &str) -> Option<&'static ActionDescriptor> {
    ACTIONS.iter().find(|a| a.id == id)
}

use ActionCategory::*;

pub const ACTIONS: &[ActionDescriptor] = &[
    // File
    a("ferro::NewFile", "action-new-file", File),
    a("ferro::NewProject", "action-new-project", File),
    a("ferro::OpenProject", "action-open-project", File),
    a("ferro::GetFromVcs", "action-get-from-vcs", File),
    a(
        "ferro::AddFolderToProject",
        "action-add-folder-to-project",
        File,
    ),
    a("ferro::TrustProject", "action-trust-project", File),
    a("ferro::CloseProject", "action-close-project", File),
    a("ferro::NewWindow", "action-new-window", File),
    a("ferro::Save", "action-save", File),
    a("ferro::SaveAll", "action-save-all", File),
    a("ferro::ReloadFromDisk", "action-reload-from-disk", File),
    a("ferro::OpenSettings", "action-open-settings", File),
    a("ferro::OpenSettingsFile", "action-open-settings-file", File),
    a(
        "ferro::OpenKeymapSettings",
        "action-open-keymap-settings",
        File,
    ),
    a("ferro::ShowExtensions", "action-show-extensions", File),
    a(
        "ferro::InstallExtensionFromFile",
        "action-install-extension-from-file",
        File,
    ),
    a(
        "ferro::InstallExtensionFromFolder",
        "action-install-extension-from-folder",
        File,
    ),
    a(
        "ferro::CheckExtensionUpdates",
        "action-check-extension-updates",
        File,
    ),
    a("ferro::ReloadExtensions", "action-reload-extensions", File),
    a("ferro::Quit", "action-quit", File),
    // View
    a("ferro::FindAction", "action-find-action", View),
    a("ferro::SearchEverywhere", "action-search-everywhere", View),
    a(
        "ferro::HideAllToolWindows",
        "action-hide-all-tool-windows",
        View,
    ),
    a(
        "ferro::MaximizeToolWindow",
        "action-maximize-tool-window",
        View,
    ),
    a("ferro::ToggleLeftDock", "action-toggle-left-dock", View),
    a("ferro::ToggleBottomDock", "action-toggle-bottom-dock", View),
    a("ferro::ToggleRightDock", "action-toggle-right-dock", View),
    a("ferro::ResetLayout", "action-reset-layout", View),
    a(
        "ferro::ToggleCompactMode",
        "action-toggle-compact-mode",
        View,
    ),
    a("ferro::ZoomInUi", "action-zoom-in-ui", View),
    a("ferro::ZoomOutUi", "action-zoom-out-ui", View),
    a("ferro::ResetUiZoom", "action-reset-ui-zoom", View),
    // Navigate
    a("ferro::QuickOpen", "action-quick-open", Navigate),
    a("ferro::CommandPalette", "action-command-palette", Navigate),
    a(
        "ferro::GoToSymbolInFile",
        "action-go-to-symbol-in-file",
        Navigate,
    ),
    a(
        "ferro::GoToSymbolInWorkspace",
        "action-go-to-symbol-in-workspace",
        Navigate,
    ),
    a("ferro::GoToLine", "action-go-to-line", Navigate),
    a("ferro::GoBack", "action-go-back", Navigate),
    a("ferro::GoForward", "action-go-forward", Navigate),
    a("ferro::FindInFiles", "action-find-in-files", Navigate),
    a("ferro::ReplaceInFiles", "action-replace-in-files", Navigate),
    a(
        "ferro::UndoReplaceInFiles",
        "action-undo-replace-in-files",
        Navigate,
    ),
    a(
        "ferro::RecentLocations",
        "action-recent-locations",
        Navigate,
    ),
    a("ferro::ToggleBookmark", "action-toggle-bookmark", Navigate),
    a("ferro::NextBookmark", "action-next-bookmark", Navigate),
    a(
        "ferro::PreviousBookmark",
        "action-previous-bookmark",
        Navigate,
    ),
    a("ferro::ShowBookmarks", "action-show-bookmarks", Navigate),
    a(
        "ferro::SelectOpenedFile",
        "action-select-opened-file",
        Navigate,
    ),
    a("ferro::NextProblem", "action-next-problem", Navigate),
    a(
        "ferro::PreviousProblem",
        "action-previous-problem",
        Navigate,
    ),
    a("ferro::GoToDefinition", "action-go-to-definition", Navigate),
    a(
        "ferro::GoToDeclaration",
        "action-go-to-declaration",
        Navigate,
    ),
    a(
        "ferro::GoToTypeDefinition",
        "action-go-to-type-definition",
        Navigate,
    ),
    a(
        "ferro::GoToImplementation",
        "action-go-to-implementation",
        Navigate,
    ),
    a("ferro::FindUsages", "action-find-usages", Navigate),
    a("ferro::CallHierarchy", "action-call-hierarchy", Navigate),
    a("ferro::TypeHierarchy", "action-type-hierarchy", Navigate),
    // Code
    a(
        "ferro::TriggerCompletion",
        "action-trigger-completion",
        Code,
    ),
    a("ferro::QuickFix", "action-quick-fix", Code),
    a(
        "ferro::QuickDocumentation",
        "action-quick-documentation",
        Code,
    ),
    a("ferro::ParameterInfo", "action-parameter-info", Code),
    a("ferro::RenameSymbol", "action-rename-symbol", Code),
    a("ferro::FormatDocument", "action-format-document", Code),
    a("ferro::OrganizeImports", "action-organize-imports", Code),
    a(
        "ferro::InstallLanguageServer",
        "action-install-language-server",
        Code,
    ),
    a(
        "ferro::RestartLanguageServers",
        "action-restart-language-servers",
        Code,
    ),
    a("ferro::TogglePowerSave", "action-toggle-power-save", Code),
    a("ferro::ToggleBreakpoint", "action-toggle-breakpoint", Code),
    // Tool windows
    a("ferro::ToggleProject", "action-toggle-project", ToolWindows),
    a("ferro::ToggleCommit", "action-toggle-commit", ToolWindows),
    a(
        "ferro::ToggleStructure",
        "action-toggle-structure",
        ToolWindows,
    ),
    a("ferro::ToggleRun", "action-toggle-run", ToolWindows),
    a("ferro::ToggleDebug", "action-toggle-debug", ToolWindows),
    a(
        "ferro::ToggleProblems",
        "action-toggle-problems",
        ToolWindows,
    ),
    a("ferro::ToggleGit", "action-toggle-git", ToolWindows),
    a(
        "ferro::ToggleTerminal",
        "action-toggle-terminal",
        ToolWindows,
    ),
    a("ferro::NewTerminal", "action-new-terminal", ToolWindows),
    a("ferro::ToggleTodo", "action-toggle-todo", ToolWindows),
    a(
        "ferro::ToggleNotifications",
        "action-toggle-notifications",
        ToolWindows,
    ),
    a(
        "ferro::ToggleDatabase",
        "action-toggle-database",
        ToolWindows,
    ),
    a("ferro::ToggleBuild", "action-toggle-build", ToolWindows),
    a(
        "ferro::ToggleServices",
        "action-toggle-services",
        ToolWindows,
    ),
    a(
        "ferro::ToggleExtensions",
        "action-toggle-extensions",
        ToolWindows,
    ),
    a(
        "ferro::ToggleAiAssistant",
        "action-toggle-ai-assistant",
        ToolWindows,
    ),
    // Editor tabs and splits
    a("ferro::CloseTab", "action-close-tab", Editor),
    a("ferro::CloseOtherTabs", "action-close-other-tabs", Editor),
    a("ferro::CloseAllTabs", "action-close-all-tabs", Editor),
    a("ferro::ReopenClosedTab", "action-reopen-closed-tab", Editor),
    a("ferro::PinTab", "action-pin-tab", Editor),
    a("ferro::NextTab", "action-next-tab", Editor),
    a("ferro::PreviousTab", "action-previous-tab", Editor),
    a("ferro::SplitRight", "action-split-right", Editor),
    a("ferro::SplitDown", "action-split-down", Editor),
    // Text editing
    a(
        "ferro::DuplicateLineDown",
        "action-duplicate-line-down",
        Editor,
    ),
    a("ferro::DuplicateLineUp", "action-duplicate-line-up", Editor),
    a("ferro::MoveLineUp", "action-move-line-up", Editor),
    a("ferro::MoveLineDown", "action-move-line-down", Editor),
    a("ferro::DeleteLine", "action-delete-line", Editor),
    a(
        "ferro::ToggleLineComment",
        "action-toggle-line-comment",
        Editor,
    ),
    a(
        "ferro::ToggleBlockComment",
        "action-toggle-block-comment",
        Editor,
    ),
    a(
        "ferro::SelectNextOccurrence",
        "action-select-next-occurrence",
        Editor,
    ),
    a(
        "ferro::SelectAllOccurrences",
        "action-select-all-occurrences",
        Editor,
    ),
    a("ferro::AddCursorAbove", "action-add-cursor-above", Editor),
    a("ferro::AddCursorBelow", "action-add-cursor-below", Editor),
    a("ferro::ExpandSelection", "action-expand-selection", Editor),
    a("ferro::ShrinkSelection", "action-shrink-selection", Editor),
    a("ferro::AutoIndentLines", "action-auto-indent-lines", Editor),
    a("ferro::ToggleSoftWrap", "action-toggle-soft-wrap", Editor),
    a(
        "ferro::ToggleWhitespace",
        "action-toggle-whitespace",
        Editor,
    ),
    // Run
    a("ferro::Run", "action-run", Run),
    a("ferro::Debug", "action-debug", Run),
    a("ferro::Stop", "action-stop", Run),
    a("ferro::RunAtCaret", "action-run-at-caret", Run),
    a("ferro::DebugAtCaret", "action-debug-at-caret", Run),
    a("ferro::RerunFailedTests", "action-rerun-failed-tests", Run),
    a(
        "ferro::EditRunConfigurations",
        "action-edit-run-configurations",
        Run,
    ),
    // Stage 10: debugging.
    a("ferro::Resume", "action-resume", Run),
    a("ferro::Pause", "action-pause", Run),
    a("ferro::StepOver", "action-step-over", Run),
    a("ferro::StepInto", "action-step-into", Run),
    a("ferro::StepOut", "action-step-out", Run),
    a("ferro::RunToCursor", "action-run-to-cursor", Run),
    a(
        "ferro::EvaluateExpression",
        "action-evaluate-expression",
        Run,
    ),
    a("ferro::AddToWatches", "action-add-to-watches", Run),
    a("ferro::ViewBreakpoints", "action-view-breakpoints", Run),
    a("ferro::EditBreakpoint", "action-edit-breakpoint", Run),
    a(
        "ferro::ToggleBreakpointEnabled",
        "action-toggle-breakpoint-enabled",
        Run,
    ),
    a("ferro::MuteBreakpoints", "action-mute-breakpoints", Run),
    a("ferro::InstallDebugger", "action-install-debugger", Run),
    // Version control
    a("ferro::ShowDiff", "action-show-diff", Vcs),
    a("ferro::ResolveConflicts", "action-resolve-conflicts", Vcs),
    // Stage 9: commit, branches and repository operations.
    a("ferro::Commit", "action-commit", Vcs),
    a("ferro::Push", "action-push", Vcs),
    a("ferro::UpdateProject", "action-update-project", Vcs),
    a("ferro::Fetch", "action-fetch", Vcs),
    a("ferro::NewBranch", "action-new-branch", Vcs),
    a("ferro::ShowBranches", "action-show-branches", Vcs),
    a("ferro::RollbackChanges", "action-rollback-changes", Vcs),
    a("ferro::ShelveChanges", "action-shelve-changes", Vcs),
    a("ferro::StashChanges", "action-stash-changes", Vcs),
    a("ferro::ContinueOperation", "action-continue-operation", Vcs),
    a("ferro::AbortOperation", "action-abort-operation", Vcs),
    a("ferro::NextChange", "action-next-change", Vcs),
    a("ferro::PreviousChange", "action-previous-change", Vcs),
    a("ferro::RevertHunk", "action-revert-hunk", Vcs),
    // Stage 9: log, annotate, file history, stash & shelf, local history.
    a("ferro::ShowGitLog", "action-show-git-log", Vcs),
    a(
        "ferro::AnnotateWithGitBlame",
        "action-annotate-with-git-blame",
        Vcs,
    ),
    a(
        "ferro::ToggleInlineBlame",
        "action-toggle-inline-blame",
        Vcs,
    ),
    a("ferro::ShowFileHistory", "action-show-file-history", Vcs),
    a("ferro::ShowLocalHistory", "action-show-local-history", Vcs),
    a(
        "ferro::ShowStashesAndShelf",
        "action-show-stashes-and-shelf",
        Vcs,
    ),
    // Stage 12: "Ultimate" class tools.
    a("ferro::AddDataSource", "action-add-data-source", Tools),
    a("ferro::OpenSqlConsole", "action-open-sql-console", Tools),
    a("ferro::ExecuteStatement", "action-execute-statement", Tools),
    a("ferro::ExecuteScript", "action-execute-script", Tools),
    a("ferro::CancelStatement", "action-cancel-statement", Tools),
    a("ferro::SendHttpRequest", "action-send-http-request", Tools),
    a(
        "ferro::ShowHttpResponses",
        "action-show-http-responses",
        Tools,
    ),
    a(
        "ferro::SelectHttpEnvironment",
        "action-select-http-environment",
        Tools,
    ),
    a(
        "ferro::ToggleMarkdownPreview",
        "action-toggle-markdown-preview",
        Tools,
    ),
    // Stage 13: the AI Assistant.
    a("ferro::AiNewChat", "action-ai-new-chat", Tools),
    a(
        "ferro::AiExplainSelection",
        "action-ai-explain-selection",
        Tools,
    ),
    a(
        "ferro::AiTransformSelection",
        "action-ai-transform-selection",
        Tools,
    ),
    a(
        "ferro::AiGenerateCommitMessage",
        "action-ai-generate-commit-message",
        Tools,
    ),
    a(
        "ferro::AiShowRequestLog",
        "action-ai-show-request-log",
        Tools,
    ),
    // Appearance
    a("ferro::ThemeFerroDark", "action-theme-dark", Appearance),
    a("ferro::ThemeFerroLight", "action-theme-light", Appearance),
    a(
        "ferro::ThemeHighContrast",
        "action-theme-high-contrast",
        Appearance,
    ),
    a(
        "ferro::LanguageEnglish",
        "action-language-english",
        Appearance,
    ),
    a(
        "ferro::LanguagePolish",
        "action-language-polish",
        Appearance,
    ),
    a("ferro::KeymapVsCode", "action-keymap-vscode", Appearance),
    a(
        "ferro::KeymapJetBrains",
        "action-keymap-jetbrains",
        Appearance,
    ),
    a("ferro::KeymapZed", "action-keymap-zed", Appearance),
    a("ferro::KeymapSublime", "action-keymap-sublime", Appearance),
    a("ferro::KeymapEmacs", "action-keymap-emacs", Appearance),
    a("ferro::ToggleVimMode", "action-toggle-vim-mode", Appearance),
    // Help
    a("ferro::ShowWelcome", "action-show-welcome", Help),
    a("ferro::About", "action-about", Help),
];

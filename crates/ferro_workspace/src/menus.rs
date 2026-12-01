//! The application menu, built from the action catalog.
//!
//! On macOS it becomes the native global menu bar; on Windows and Linux the
//! same menus open from the hamburger button in the title bar (as in Zed). Labels are localized, so the menus
//! are rebuilt whenever the language or keymap changes.

use ferro_ui::tr;
use gpui_kit::{App, Menu, MenuItem, base::GlobalState};

use crate::{actions, app_state::AppState};

fn item(id: &str, cx: &App) -> Option<MenuItem> {
    let descriptor = ferro_keymap::ACTIONS.iter().find(|a| a.id == id)?;
    let action = actions::build(id, cx)?;
    Some(MenuItem::Action {
        name: tr(descriptor.title_key),
        action,
        os_action: None,
        checked: false,
        disabled: false,
    })
}

fn checked(id: &str, is_checked: bool, cx: &App) -> Option<MenuItem> {
    item(id, cx).map(|item| match item {
        MenuItem::Action {
            name,
            action,
            os_action,
            disabled,
            ..
        } => MenuItem::Action {
            name,
            action,
            os_action,
            checked: is_checked,
            disabled,
        },
        other => other,
    })
}

fn menu(name_key: &str, items: Vec<Option<MenuItem>>) -> Menu {
    Menu::new(tr(name_key)).items(items.into_iter().flatten())
}

fn sep() -> Option<MenuItem> {
    Some(MenuItem::separator())
}

/// Build the menus for the current language and settings.
pub fn build(cx: &App) -> Vec<Menu> {
    let settings = AppState::settings(cx);
    let theme = settings.appearance.theme.as_str();
    let locale = settings.locale;
    let keymap = settings.keymap;
    use ferro_settings::themes;

    let appearance = menu(
        "menu-appearance",
        vec![
            checked("ferro::ThemeFerroDark", theme == themes::FERRO_DARK, cx),
            checked("ferro::ThemeFerroLight", theme == themes::FERRO_LIGHT, cx),
            checked(
                "ferro::ThemeHighContrast",
                theme == themes::HIGH_CONTRAST,
                cx,
            ),
            sep(),
            checked("ferro::ToggleCompactMode", settings.appearance.compact, cx),
            item("ferro::ZoomInUi", cx),
            item("ferro::ZoomOutUi", cx),
            item("ferro::ResetUiZoom", cx),
        ],
    );
    let language = menu(
        "menu-language",
        vec![
            checked(
                "ferro::LanguageEnglish",
                locale == ferro_i18n::Locale::En,
                cx,
            ),
            checked(
                "ferro::LanguagePolish",
                locale == ferro_i18n::Locale::Pl,
                cx,
            ),
        ],
    );
    let keymaps = menu(
        "menu-keymap",
        ferro_keymap::KeymapPreset::ALL
            .iter()
            .map(|preset| checked(preset.action_id(), keymap.base == *preset, cx))
            .chain([
                sep(),
                checked("ferro::ToggleVimMode", keymap.vim_mode, cx),
                item("ferro::OpenKeymapSettings", cx),
            ])
            .collect(),
    );
    let tool_windows = menu(
        "menu-tool-windows",
        crate::tool_window::ToolWindowKind::ALL
            .iter()
            .map(|kind| item(kind.action_id(), cx))
            .collect(),
    );

    vec![
        menu(
            "menu-file",
            vec![
                item("ferro::NewFile", cx),
                item("ferro::NewProject", cx),
                item("ferro::OpenProject", cx),
                item("ferro::GetFromVcs", cx),
                item("ferro::AddFolderToProject", cx),
                sep(),
                item("ferro::NewWindow", cx),
                item("ferro::CloseProject", cx),
                sep(),
                item("ferro::Save", cx),
                item("ferro::SaveAll", cx),
                item("ferro::ReloadFromDisk", cx),
                // Stage 9: File ▸ Local History.
                Some(MenuItem::submenu(menu(
                    "menu-local-history",
                    vec![item("ferro::ShowLocalHistory", cx)],
                ))),
                sep(),
                item("ferro::OpenSettings", cx),
                item("ferro::OpenKeymapSettings", cx),
                item("ferro::OpenSettingsFile", cx),
                // Stage 11: File ▸ Extensions.
                Some(MenuItem::submenu(menu(
                    "menu-extensions",
                    vec![
                        item("ferro::ShowExtensions", cx),
                        item("ferro::InstallExtensionFromFile", cx),
                        item("ferro::InstallExtensionFromFolder", cx),
                        item("ferro::CheckExtensionUpdates", cx),
                        item("ferro::ReloadExtensions", cx),
                    ],
                ))),
                sep(),
                item("ferro::Quit", cx),
            ],
        ),
        menu(
            "menu-edit",
            vec![
                item("ferro::DuplicateLineDown", cx),
                item("ferro::DuplicateLineUp", cx),
                item("ferro::MoveLineUp", cx),
                item("ferro::MoveLineDown", cx),
                item("ferro::DeleteLine", cx),
                sep(),
                item("ferro::ToggleLineComment", cx),
                item("ferro::ToggleBlockComment", cx),
                sep(),
                item("ferro::SelectNextOccurrence", cx),
                item("ferro::SelectAllOccurrences", cx),
                item("ferro::AddCursorAbove", cx),
                item("ferro::AddCursorBelow", cx),
                sep(),
                item("ferro::ExpandSelection", cx),
                item("ferro::ShrinkSelection", cx),
                item("ferro::AutoIndentLines", cx),
                sep(),
                checked("ferro::ToggleSoftWrap", settings.editor.soft_wrap, cx),
                checked(
                    "ferro::ToggleWhitespace",
                    settings.editor.show_whitespace,
                    cx,
                ),
            ],
        ),
        menu(
            "menu-navigate",
            vec![
                item("ferro::QuickOpen", cx),
                item("ferro::CommandPalette", cx),
                item("ferro::GoToSymbolInFile", cx),
                item("ferro::GoToSymbolInWorkspace", cx),
                item("ferro::GoToLine", cx),
                sep(),
                item("ferro::GoBack", cx),
                item("ferro::GoForward", cx),
                item("ferro::RecentLocations", cx),
                sep(),
                item("ferro::FindInFiles", cx),
                item("ferro::ReplaceInFiles", cx),
                item("ferro::UndoReplaceInFiles", cx),
                sep(),
                item("ferro::ToggleBookmark", cx),
                item("ferro::NextBookmark", cx),
                item("ferro::PreviousBookmark", cx),
                item("ferro::ShowBookmarks", cx),
                sep(),
                item("ferro::GoToDefinition", cx),
                item("ferro::GoToDeclaration", cx),
                item("ferro::GoToTypeDefinition", cx),
                item("ferro::GoToImplementation", cx),
                item("ferro::FindUsages", cx),
                item("ferro::CallHierarchy", cx),
                item("ferro::TypeHierarchy", cx),
                sep(),
                item("ferro::SelectOpenedFile", cx),
                item("ferro::NextProblem", cx),
                item("ferro::PreviousProblem", cx),
            ],
        ),
        menu(
            "menu-code",
            vec![
                item("ferro::TriggerCompletion", cx),
                item("ferro::QuickFix", cx),
                item("ferro::QuickDocumentation", cx),
                item("ferro::ParameterInfo", cx),
                sep(),
                item("ferro::RenameSymbol", cx),
                item("ferro::FormatDocument", cx),
                item("ferro::OrganizeImports", cx),
                sep(),
                item("ferro::InstallLanguageServer", cx),
                item("ferro::RestartLanguageServers", cx),
                checked("ferro::TogglePowerSave", settings.lsp.power_save, cx),
                sep(),
                item("ferro::ToggleBreakpoint", cx),
            ],
        ),
        Menu::new(tr("menu-view")).items(
            [
                Some(MenuItem::submenu(tool_windows)),
                item("ferro::ToggleLeftDock", cx),
                item("ferro::ToggleBottomDock", cx),
                item("ferro::ToggleRightDock", cx),
                item("ferro::HideAllToolWindows", cx),
                item("ferro::MaximizeToolWindow", cx),
                item("ferro::ResetLayout", cx),
                sep(),
                Some(MenuItem::submenu(appearance)),
                Some(MenuItem::submenu(language)),
                Some(MenuItem::submenu(keymaps)),
                sep(),
                item("ferro::CommandPalette", cx),
            ]
            .into_iter()
            .flatten(),
        ),
        menu(
            "menu-window",
            vec![
                item("ferro::SplitRight", cx),
                item("ferro::SplitDown", cx),
                sep(),
                item("ferro::PinTab", cx),
                item("ferro::NextTab", cx),
                item("ferro::PreviousTab", cx),
                sep(),
                item("ferro::CloseTab", cx),
                item("ferro::CloseOtherTabs", cx),
                item("ferro::CloseAllTabs", cx),
                item("ferro::ReopenClosedTab", cx),
            ],
        ),
        menu(
            "menu-run",
            vec![
                item("ferro::Run", cx),
                item("ferro::Debug", cx),
                item("ferro::Stop", cx),
                sep(),
                item("ferro::RunAtCaret", cx),
                item("ferro::DebugAtCaret", cx),
                item("ferro::RerunFailedTests", cx),
                sep(),
                // Stage 10: debugging.
                item("ferro::Resume", cx),
                item("ferro::Pause", cx),
                item("ferro::StepOver", cx),
                item("ferro::StepInto", cx),
                item("ferro::StepOut", cx),
                item("ferro::RunToCursor", cx),
                item("ferro::EvaluateExpression", cx),
                item("ferro::AddToWatches", cx),
                sep(),
                item("ferro::ToggleBreakpoint", cx),
                item("ferro::ToggleBreakpointEnabled", cx),
                item("ferro::EditBreakpoint", cx),
                item("ferro::ViewBreakpoints", cx),
                item("ferro::MuteBreakpoints", cx),
                sep(),
                item("ferro::InstallDebugger", cx),
                item("ferro::EditRunConfigurations", cx),
            ],
        ),
        menu(
            "menu-vcs",
            vec![
                item("ferro::ToggleCommit", cx),
                item("ferro::ToggleGit", cx),
                sep(),
                item("ferro::ShowDiff", cx),
                item("ferro::ResolveConflicts", cx),
                // Stage 9: commit, branches and repository operations.
                item("ferro::ContinueOperation", cx),
                item("ferro::AbortOperation", cx),
                sep(),
                item("ferro::Commit", cx),
                item("ferro::Push", cx),
                item("ferro::UpdateProject", cx),
                item("ferro::Fetch", cx),
                sep(),
                item("ferro::ShowBranches", cx),
                item("ferro::NewBranch", cx),
                sep(),
                item("ferro::RollbackChanges", cx),
                item("ferro::ShelveChanges", cx),
                item("ferro::StashChanges", cx),
                sep(),
                item("ferro::NextChange", cx),
                item("ferro::PreviousChange", cx),
                item("ferro::RevertHunk", cx),
                // Stage 9: log, annotate, history, stash & shelf.
                sep(),
                item("ferro::ShowGitLog", cx),
                item("ferro::AnnotateWithGitBlame", cx),
                item("ferro::ToggleInlineBlame", cx),
                item("ferro::ShowFileHistory", cx),
                item("ferro::ShowStashesAndShelf", cx),
                item("ferro::ShowLocalHistory", cx),
            ],
        ),
        // Stage 12: Database Tools, the HTTP Client, Markdown.
        menu(
            "menu-tools",
            vec![
                item("ferro::ToggleDatabase", cx),
                item("ferro::AddDataSource", cx),
                item("ferro::OpenSqlConsole", cx),
                item("ferro::ExecuteStatement", cx),
                item("ferro::ExecuteScript", cx),
                item("ferro::CancelStatement", cx),
                sep(),
                item("ferro::SendHttpRequest", cx),
                item("ferro::SelectHttpEnvironment", cx),
                item("ferro::ShowHttpResponses", cx),
                sep(),
                item("ferro::ToggleServices", cx),
                item("ferro::ToggleMarkdownPreview", cx),
                // Stage 13: the AI Assistant (each tells how to turn it
                // on while it is off).
                sep(),
                item("ferro::ToggleAiAssistant", cx),
                item("ferro::AiNewChat", cx),
                item("ferro::AiExplainSelection", cx),
                item("ferro::AiTransformSelection", cx),
                item("ferro::AiGenerateCommitMessage", cx),
                item("ferro::AiShowRequestLog", cx),
            ],
        ),
        menu(
            "menu-help",
            vec![
                item("ferro::CommandPalette", cx),
                item("ferro::ShowWelcome", cx),
                sep(),
                item("ferro::About", cx),
            ],
        ),
    ]
}

/// Install the menus: the native menu bar on macOS, and the copy GPUI Kit's
/// menu components read everywhere.
pub fn install(cx: &mut App) {
    let menus = build(cx);
    let owned = build(cx).into_iter().map(Menu::owned).collect();
    GlobalState::global_mut(cx).set_app_menus(owned);
    cx.set_menus(menus);
    cx.refresh_windows();
}

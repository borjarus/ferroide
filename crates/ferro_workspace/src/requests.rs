//! Requests views send to their workspace, as GPUI actions with data.
//!
//! A tool window, popup or dialog does not hold a handle to the workspace
//! (tool windows are also created when a saved layout is restored). It
//! dispatches one of these actions from its element instead; the action
//! bubbles up to the workspace root, which handles it. In tests, call the
//! matching `Workspace` method directly.

use std::path::PathBuf;

use ferro_services::{TextEdit, TextPos};

use crate::locations::LocationItem;
use gpui_kit::Action;

/// Open a file in the editor, optionally at a position.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct OpenLocation {
    pub path: PathBuf,
    /// 0-based line and column to put the caret at.
    pub position: Option<TextPos>,
    /// Open as a preview tab (italic title, replaced by the next preview).
    pub preview: bool,
    /// Move focus to the editor. False keeps focus where it is, e.g. while
    /// browsing results with the arrow keys.
    pub focus: bool,
}

impl OpenLocation {
    /// Open `path`, focused, as a regular tab.
    pub fn file(path: PathBuf) -> Self {
        Self {
            path,
            position: None,
            preview: false,
            focus: true,
        }
    }

    /// Open `path` at `position`, focused, as a regular tab.
    pub fn at(path: PathBuf, position: TextPos) -> Self {
        Self {
            path,
            position: Some(position),
            preview: false,
            focus: true,
        }
    }

    pub fn preview(mut self, preview: bool) -> Self {
        self.preview = preview;
        self
    }

    pub fn focus(mut self, focus: bool) -> Self {
        self.focus = focus;
        self
    }
}

/// Show the working-copy diff of a file in the editor area.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct OpenDiff {
    pub path: PathBuf,
}

/// Open the 3-way merge view for a conflicted file.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct OpenMerge {
    pub path: PathBuf,
}

/// Select a file in the Project tool window, expanding its parents.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct RevealInProject {
    pub path: PathBuf,
}

/// Show a list of code locations (Find Usages, implementations, call and
/// type hierarchies); a single location opens directly.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct ShowLocations {
    pub title: String,
    pub items: Vec<LocationItem>,
}

/// Apply edits to files: open ones in their editors (undoable), the others
/// on disk (quick fixes and refactorings that touch other files).
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct ApplyWorkspaceEdit {
    pub files: Vec<(PathBuf, Vec<TextEdit>)>,
}

/// Run (or debug) the ▶ runnable of an editor line as a temporary run
/// configuration.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct RunRunnable {
    pub path: PathBuf,
    pub runnable: ferro_services::Runnable,
    pub debug: bool,
}

/// Run a build tool task (the Build tool window).
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct RunBuildTask {
    pub task: ferro_services::BuildTask,
    /// In a new terminal session instead of the Run tool window.
    pub in_terminal: bool,
}

/// Send the request of a `.http` file at a line (its ▶ icon; Stage 12).
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct SendHttpRequestAt {
    pub path: PathBuf,
    /// 0-based line of (or inside) the request.
    pub line: u32,
}

/// Open the data of a table or view in a data editor tab (Stage 12).
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct OpenTableData {
    pub source: String,
    pub table: ferro_services::TableRef,
}

/// Open the SQL console of a data source (Stage 12).
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct OpenConsoleFor {
    pub source: String,
}

/// Open Settings on the AI Assistant page (Stage 13).
#[derive(Debug, Clone, PartialEq, Default, Action)]
#[action(namespace = ferro, no_json)]
pub struct OpenAiSettings;

//! SDK for FerroIDE extensions (plan §8, Stage 11; ADR-005).
//!
//! An extension is a folder with an `extension.toml` manifest. Data — Language
//! Packs, themes, snippets, run templates — needs no code. Actions,
//! data-driven panels and computed language-server or debug-adapter commands
//! are code: a Rust crate built with this SDK into a WebAssembly component
//! (`cargo build --release --target wasm32-wasip2`).
//!
//! ```ignore
//! use ferro_extension_api::{self as ferro, Context, Extension, Outcome};
//!
//! #[derive(Default)]
//! struct Hello;
//!
//! impl Extension for Hello {
//!     fn run_action(&mut self, id: &str, cx: Context) -> ferro::Result<Outcome> {
//!         match id {
//!             "hello" => Ok(Outcome::info(format!("Hello from {:?}", cx.file))),
//!             _ => Err(format!("unknown action {id}")),
//!         }
//!     }
//! }
//!
//! ferro::register_extension!(Hello);
//! ```
//!
//! The extension runs sandboxed: no files, processes or network unless the
//! manifest asks for the permission and the user approves it, a memory
//! limit, and a time limit on every call. The host functions are in
//! [`host`].
//!
//! See `docs/extensions.md` in the FerroIDE repository for the manifest and
//! the project template in `extensions/template/`.

#![allow(unsafe_code)]

#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub mod bindings {
    wit_bindgen::generate!({
        world: "extension",
        path: "wit",
        pub_export_macro: true,
        export_macro_name: "export_extension_world",
        default_bindings_module: "ferro_extension_api::bindings",
        generate_all,
    });
}

pub use bindings::ferro::extension::types::{
    Command, Context, Level, Location, Outcome, PanelContent, PanelItem, ProcessOutput,
};

/// The version of the WIT world this SDK implements; `extension.toml`'s
/// `api` must match its major and minor part.
pub const API_VERSION: &str = "0.1.0";

/// Results of extension calls: the error text is shown to the user.
pub type Result<T, E = String> = std::result::Result<T, E>;

/// Host functions. Those reaching outside the sandbox need a permission.
pub mod host {
    use super::bindings::ferro::extension::host as raw;
    pub use super::{Command, Level, ProcessOutput};

    /// Write to FerroIDE's log and the extension's log.
    pub fn log(level: Level, message: &str) {
        raw::log(level, message)
    }

    /// Read a UTF-8 file of the project (`filesystem` permission).
    pub fn read_file(path: &str) -> super::Result<String> {
        raw::read_file(path)
    }

    /// The entries of a project folder; folders end with `/`
    /// (`filesystem` permission).
    pub fn list_dir(path: &str) -> super::Result<Vec<String>> {
        raw::list_dir(path)
    }

    /// Write a UTF-8 file of the project (`filesystem = "write"`).
    pub fn write_file(path: &str, contents: &str) -> super::Result<()> {
        raw::write_file(path, contents)
    }

    /// Run a program to completion (`process` permission for it).
    pub fn run_process(command: &Command, cwd: Option<&str>) -> super::Result<ProcessOutput> {
        raw::run_process(command, cwd)
    }

    /// Download a URL (`network` permission for its host).
    pub fn http_get(url: &str) -> super::Result<Vec<u8>> {
        raw::http_get(url)
    }

    /// A value of `[extensions.settings.<id>]` in the user's settings, as
    /// JSON text (`"text"`, `42`, `true`).
    pub fn setting(key: &str) -> Option<String> {
        raw::setting(key)
    }
}

/// What an extension implements. Every method has a default that reports
/// the call as unsupported, so an extension implements only what its
/// manifest declares.
pub trait Extension: 'static {
    /// Called once when the extension is loaded.
    fn activate(&mut self) -> Result<()> {
        Ok(())
    }

    /// Run an action declared under `[[actions]]`.
    fn run_action(&mut self, id: &str, cx: Context) -> Result<Outcome> {
        let _ = cx;
        Err(format!("action {id} is not implemented"))
    }

    /// The rows of a panel declared under `[[panels]]`.
    fn panel_content(&mut self, panel: &str, cx: Context) -> Result<PanelContent> {
        let _ = cx;
        Err(format!("panel {panel} is not implemented"))
    }

    /// A row without a location was activated.
    fn panel_activate(&mut self, panel: &str, item: &str, cx: Context) -> Result<Outcome> {
        let _ = (panel, item, cx);
        Ok(Outcome::default())
    }

    /// The command of a language server declared with
    /// `from-extension = true`.
    fn language_server_command(&mut self, server: &str, root: &str) -> Result<Command> {
        let _ = root;
        Err(format!("language server {server} is not implemented"))
    }

    /// The command of a debug adapter declared with `from-extension = true`.
    fn debug_adapter_command(&mut self, adapter: &str, root: &str) -> Result<Command> {
        let _ = root;
        Err(format!("debug adapter {adapter} is not implemented"))
    }
}

// `Outcome` is generated by wit-bindgen, so it cannot derive `Default`.
#[allow(clippy::derivable_impls)]
impl Default for Outcome {
    fn default() -> Self {
        Self {
            message: None,
            replace_selection: None,
            open: None,
            refresh_panels: false,
        }
    }
}

impl Outcome {
    /// A notification.
    pub fn message(level: Level, text: impl Into<String>) -> Self {
        Self {
            message: Some((level, text.into())),
            ..Self::default()
        }
    }

    pub fn info(text: impl Into<String>) -> Self {
        Self::message(Level::Info, text)
    }

    /// Replace the selection (or insert at the caret) in the active editor.
    pub fn replace_selection(text: impl Into<String>) -> Self {
        Self {
            replace_selection: Some(text.into()),
            ..Self::default()
        }
    }

    /// Open a file at a 0-based line.
    pub fn open(path: impl Into<String>, line: u32) -> Self {
        Self {
            open: Some(Location {
                path: path.into(),
                line,
                column: 0,
            }),
            ..Self::default()
        }
    }

    /// Also refresh the extension's panels.
    pub fn and_refresh(mut self) -> Self {
        self.refresh_panels = true;
        self
    }
}

impl PanelItem {
    /// A top-level row.
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            parent: None,
            label: label.into(),
            detail: None,
            icon: None,
            location: None,
            expanded: false,
        }
    }

    pub fn parent(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Activating the row opens `path` at the 0-based `line`.
    pub fn location(mut self, path: impl Into<String>, line: u32) -> Self {
        self.location = Some(Location {
            path: path.into(),
            line,
            column: 0,
        });
        self
    }

    pub fn expanded(mut self) -> Self {
        self.expanded = true;
        self
    }
}

impl Command {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I: IntoIterator<Item = S>, S: Into<String>>(mut self, args: I) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

#[doc(hidden)]
pub mod __private {
    use std::cell::RefCell;

    use super::Extension;

    thread_local! {
        static INSTANCE: RefCell<Option<Box<dyn Extension>>> = const { RefCell::new(None) };
    }

    /// Run `f` on the extension, creating it with `new` on first use.
    pub fn with<R>(new: fn() -> Box<dyn Extension>, f: impl FnOnce(&mut dyn Extension) -> R) -> R {
        INSTANCE.with(|cell| {
            let mut slot = cell.borrow_mut();
            let extension = slot.get_or_insert_with(new);
            f(extension.as_mut())
        })
    }
}

/// Export an [`Extension`] type (which must implement `Default`) as the
/// component's implementation of the FerroIDE world.
#[macro_export]
macro_rules! register_extension {
    ($extension:ty) => {
        struct __FerroExtensionComponent;

        fn __ferro_extension_new() -> ::std::boxed::Box<dyn $crate::Extension> {
            ::std::boxed::Box::new(<$extension as ::std::default::Default>::default())
        }

        impl $crate::bindings::Guest for __FerroExtensionComponent {
            fn activate() -> ::std::result::Result<(), ::std::string::String> {
                $crate::__private::with(__ferro_extension_new, |e| e.activate())
            }

            fn run_action(
                id: ::std::string::String,
                cx: $crate::Context,
            ) -> ::std::result::Result<$crate::Outcome, ::std::string::String> {
                $crate::__private::with(__ferro_extension_new, |e| e.run_action(&id, cx))
            }

            fn panel_content(
                panel: ::std::string::String,
                cx: $crate::Context,
            ) -> ::std::result::Result<$crate::PanelContent, ::std::string::String> {
                $crate::__private::with(__ferro_extension_new, |e| e.panel_content(&panel, cx))
            }

            fn panel_activate(
                panel: ::std::string::String,
                item: ::std::string::String,
                cx: $crate::Context,
            ) -> ::std::result::Result<$crate::Outcome, ::std::string::String> {
                $crate::__private::with(__ferro_extension_new, |e| {
                    e.panel_activate(&panel, &item, cx)
                })
            }

            fn language_server_command(
                server: ::std::string::String,
                root: ::std::string::String,
            ) -> ::std::result::Result<$crate::Command, ::std::string::String> {
                $crate::__private::with(__ferro_extension_new, |e| {
                    e.language_server_command(&server, &root)
                })
            }

            fn debug_adapter_command(
                adapter: ::std::string::String,
                root: ::std::string::String,
            ) -> ::std::result::Result<$crate::Command, ::std::string::String> {
                $crate::__private::with(__ferro_extension_new, |e| {
                    e.debug_adapter_command(&adapter, &root)
                })
            }
        }

        $crate::bindings::export_extension_world!(
            __FerroExtensionComponent with_types_in $crate::bindings
        );
    };
}

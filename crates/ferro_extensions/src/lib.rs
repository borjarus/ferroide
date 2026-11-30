//! FerroIDE extensions (plan §8, Stage 11; ADR-005).
//!
//! An extension is a folder with an `extension.toml` ([`manifest`]):
//! Language Packs, themes, snippets, run templates, language servers and
//! debug adapters are data; actions, data-driven panels and computed
//! server or adapter commands are code in a WebAssembly component built
//! with the SDK (`ferro_extension_api`, WIT world in its `wit/` folder).
//!
//! - [`runtime`]: the component host on wasmtime — sandbox, memory and
//!   time limits, crash isolation, lazy loading.
//! - [`host`]: the host functions, gated by [`permissions`].
//! - [`manager`]: built-in, installed and development extensions, enabled
//!   state, approvals and contributions.
//! - [`package`] and [`registry`]: signed `.ferroext` packages and the
//!   Git-based registry with background updates.

pub mod host;
pub mod manager;
pub mod manifest;
pub mod package;
pub mod permissions;
pub mod registry;
pub mod runtime;

pub use manager::{Extension, ExtensionManager, HostConfig, Origin, Update};
pub use manifest::{API_VERSION, ExtensionManifest};
pub use permissions::{FileAccess, Permission, Permissions};
pub use runtime::{CallError, Limits};

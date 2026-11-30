//! `ferro_dap`: debugging (plan §8, Stage 10).
//!
//! [`DapDebugService`] is the project's
//! [`DebugService`](ferro_services::DebugService), a client of the Debug
//! Adapter Protocol:
//!
//! - [`transport`]: DAP messages over stdio or a socket, requests with
//!   timeouts, events and reverse requests;
//! - [`protocol`]: the response and event bodies FerroIDE reads;
//! - [`adapters`]: CodeLLDB, lldb-dap, GDB, debugpy, js-debug, Delve and
//!   netcoredbg — finding, starting and installing them;
//! - [`launch`]: from a run configuration to `launch` / `attach`
//!   arguments (and a Cargo or .NET build that finds the program);
//! - [`launcher`]: adapter processes, their stderr and process trees;
//! - [`store`]: breakpoints and watches kept between sessions.
//!
//! GUI-free and tested headless against an in-process fake adapter
//! ([`testing`], feature `test-support`) and, when installed, debugpy.

pub mod adapters;
pub mod launch;
pub mod launcher;
pub mod pipe;
pub mod protocol;
mod service;
pub mod store;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod transport;

pub use service::{AdapterProvider, DapDebugService, DapOptions, strip_ansi};

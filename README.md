# FerroIDE

One universal IDE for every popular language — IntelliJ IDEA's ergonomics
with Zed's speed — written entirely in Rust with a GPU-rendered interface,
for Linux, Windows and macOS, including weaker computers.

> **Status: Stage 13 of 14.** FerroIDE opens folders from disk with its
> own editor core, Language Packs and language servers, a persistent
> project index, terminals, run configurations and test runners, Git, a
> debugger on the Debug Adapter Protocol (debugpy, CodeLLDB, lldb-dap,
> GDB, Delve, js-debug, netcoredbg), sandboxed WebAssembly extensions
> with a signed, Git-based registry ([docs/extensions.md](docs/extensions.md)),
> and "Ultimate" class tools that load only when used: Database Tools
> (PostgreSQL, MySQL/MariaDB, SQLite, SQL Server), an HTTP Client for
> `.http` files, Docker in the Services tool window and a live Markdown
> preview, plus an optional AI Assistant (off by default; Anthropic, any
> OpenAI-compatible server or a local Ollama) — see the
> [plan](docs/FerroIDE_plan.md) and [status](docs/STATUS.md).

## Try it

```sh
cargo run                     # welcome screen
cargo run -- path/to/project  # open a folder (several folders: several roots)
cargo run -- --demo           # open the demo project directly
cargo run -- --demo --lang pl # in Polish
cargo run -p ferro_storybook  # component gallery, incl. slow/failing mocks
```

On Linux, install GPUI's system libraries first: `./script/linux-deps.sh`.

Useful shortcuts (IntelliJ keymap, Windows/Linux): **Ctrl+Shift+A** Find
Action · **Alt+1** Project · **Alt+0** Commit · **Alt+F12** Terminal ·
**Ctrl+Shift+F12** hide all tool windows · **Alt+←/→** switch tabs ·
**Ctrl+F4** close tab · **Shift+F10** Run · **Ctrl+=/−** zoom the UI.

## Repository layout

```text
crates/
  ferro/            the `ferroide` binary
  ferro_workspace/  window, dock, tool windows, editor tabs, toolbar, status bar
  ferro_ui/         themes, icons, shared components
  ferro_services/   service traits + mock implementations
  ferro_project/    real project files: listing, .gitignore, watcher, file
                    operations, file index and search (no GUI)
  ferro_db/         workspace state in SQLite (no GUI)
  ferro_text/       editor core: rope, undo, anchors, selections, edits,
                    search, display map, encodings, atomic saving (no GUI)
  ferro_keymap/     action catalog and keymaps (no GUI)
  ferro_settings/   settings and persisted UI state (no GUI)
  ferro_i18n/       Fluent localization (no GUI)
  ferro_extensions/ extension host (wasmtime), permissions, packages,
                    registry; `ferro-ext` CLI (no GUI)
  ferro_extension_api/ SDK for extensions (WIT world, Rust bindings)
  ferro_tools_db/   Database Tools: connections, schema, SQL sessions,
                    data editing, export (no GUI)
  ferro_tools_http/ HTTP Client: .http files, environments, history (no GUI)
  ferro_tools_docker/ Docker containers, images and logs (no GUI)
  ferro_tools_ai/   AI Assistant: providers, prompts, exclusions (no GUI)
  ferro_runtime/    the one background Tokio runtime, started on first use
  ferro_storybook/  component gallery
  ferro_perf/       performance spikes and generators
assets/             themes and translations
extensions/         built-in extensions, samples, template
languages/          built-in Language Packs
docs/               plan, ADRs, spike reports
xtask/              `cargo xtask ci`, `cargo xtask spike`
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Architecture decisions are recorded in
[docs/adr](docs/adr/).

## License

Dual-licensed under [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at
your option.

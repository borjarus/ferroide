# Writing FerroIDE extensions

An extension is a folder with an `extension.toml`. Everything that can be
data is data: Language Packs, themes, snippets, run templates, language
servers and debug adapters. Code — actions, data-driven panels, server or
adapter commands computed at run time — is a WebAssembly component built
with the SDK crate [`ferro_extension_api`](../crates/ferro_extension_api).

Extensions run sandboxed (ADR-005): no files, processes or network unless
the manifest asks for the permission and the user approves it, a memory
limit and a time limit on every call. A crash, an endless loop or running
out of memory ends that call — never the IDE.

Samples: [`extensions/samples/`](../extensions/samples) — a language
(`lang-vue`), a theme (`dusk-theme`) and a tool with code (`toolbox`). The
built-in Language Packs in [`extensions/builtin/`](../extensions/builtin)
use the same format. A template to copy: [`extensions/template/`](../extensions/template).

## The manifest

```toml
id = "toolbox"                   # lower-case letters, digits, dashes
name = "Toolbox"
version = "1.0.0"                # semantic version
api = "0.1"                      # the API it was built against
description = "One sentence."
authors = ["You"]
license = "MIT"
categories = ["tool"]            # language, theme, tool, snippets
wasm = "extension.wasm"          # only with code
languages = ["languages/vue"]    # folders with a language.toml (languages/README.md)
themes = ["themes/dusk.json"]    # GPUI Kit theme files (like assets/themes/ferro.json)

[permissions]
filesystem = "read"              # none (default), read, write — the project's files
process = ["cargo"]              # programs it may start; "*" for any
network = ["api.github.com"]     # hosts it may download from; "*.example.org", "*"

[[snippets]]
language = "vue"                 # or "*" for every language
path = "snippets/vue.toml"       # [[snippet]] prefix / body (LSP snippet syntax) / description

[[run_templates]]
name = "Vite: dev server"
command = "npm run dev"
markers = ["vite.config.ts"]     # offered when one of these is in the project root

[[actions]]
id = "sort-lines"                # Command Palette, menus by id: ext:<extension>/<action>
title = "Sort Lines"
titles = { pl = "Sortuj wiersze" }
keys = "ctrl-alt-shift-o"        # skipped if a built-in action uses the keys

[[panels]]
id = "stats"                     # shown in the Extensions tool window
title = "Project Statistics"
icon = "chart"                   # file folder info warning error ok run search code chart

[[language_servers]]
id = "vue-language-server"
languages = ["vue"]
command = "vue-language-server"  # or from_extension = true: the component computes it
args = ["--stdio"]

[[debug_adapters]]
id = "my-dap"                    # run configurations select it: [debug] adapter = "my-dap"
command = "my-dap"               # or from_extension = true
```

Language servers and debug adapters an extension contributes start
programs, so they need the `process` permission for those programs. A
language server in an extension's Language Pack (`[[language_servers]]` in
its `language.toml`) is treated the same way.

## Code: the API

The WIT world is in
[`crates/ferro_extension_api/wit/extension.wit`](../crates/ferro_extension_api/wit/extension.wit).
In Rust:

```rust
use ferro_extension_api::{self as ferro, Context, Extension, Outcome};

#[derive(Default)]
struct Hello;

impl Extension for Hello {
    fn run_action(&mut self, id: &str, cx: Context) -> ferro::Result<Outcome> {
        match id {
            "shout" => Ok(Outcome::replace_selection(
                cx.selection.unwrap_or_default().to_uppercase(),
            )),
            other => Err(format!("unknown action {other}")),
        }
    }
}

ferro::register_extension!(Hello);
```

| Export | Called when |
|---|---|
| `activate` | the component is loaded (on its first call, never at startup) |
| `run-action(id, context)` | an action runs; the context has the project root, the active file, its language, the selection and the caret line |
| `panel-content(panel, context)` | a panel is shown or refreshed: rows with ids, parents (a tree), labels, details, icons and locations |
| `panel-activate(panel, item, context)` | a row without a location is activated |
| `language-server-command(server, root)` | a server declared with `from_extension = true` starts |
| `debug-adapter-command(adapter, root)` | an adapter declared with `from_extension = true` starts |

An `Outcome` can show a notification, replace the selection (or insert at
the caret), open a file at a line, and refresh the extension's panels.

Host functions (`ferro_extension_api::host`): `log`, `read_file`,
`list_dir`, `write_file` (project files, relative to the root; never
outside it), `run_process` (a program by name from `PATH`, at most 30 s),
`http_get` (through the system `curl`, at most 30 s and 16 MiB; redirects
only with `network = ["*"]`), `setting` (values from
`[extensions.settings.<id>]` in `settings.toml`, as JSON text). WASI is
available without files, environment variables or sockets.

Limits (`[extensions]` in `settings.toml`): `memory_limit_mb` (64) and
`call_time_limit_ms` (5000) per call. After three failures in five
minutes an extension is stopped until **Enable Again** in Settings →
Extensions.

## Building, trying, publishing

```sh
rustup target add wasm32-wasip2
cargo run -p ferro_extensions --bin ferro-ext -- build extensions/template   # → extension.wasm
cargo run -p ferro_extensions --bin ferro-ext -- check extensions/template
```

In FerroIDE: **File ▸ Extensions ▸ Install Extension from Folder…** uses
the folder in place (after a rebuild, **Reload Extensions**);
**…from File…** installs a `.ferroext` package. Either way the extension
asks for its permissions in **Settings → Extensions** before using them.

A package is a gzipped tar of the folder (`target/`, hidden files and
`Cargo.lock` left out), identified by its SHA-256 and signed with Ed25519:

```sh
ferro-ext keygen                                   # secret + public key
ferro-ext publish <folder> --registry <registry clone> --key <key id> --secret-file <file>
```

`publish` builds, packs, signs, copies the package to
`<registry>/packages/` and adds the entry to `<registry>/index.toml`;
commit and push (or open a pull request to) the registry repository.

## The registry

A registry is a Git repository with an `index.toml` (format in
[`crates/ferro_extensions/src/registry.rs`](../crates/ferro_extensions/src/registry.rs))
and usually the packages. Users point FerroIDE at it and trust its
publishers' keys:

```toml
[extensions]
registry = "https://github.com/example/ferroide-extensions"   # or a local folder
trusted_keys = { example = "<base64 public key>" }
auto_update = true            # background updates
update_interval_hours = 24
allow_unsigned = false
```

FerroIDE keeps a shallow clone under `<data>/extensions/registry/`.
Installing from the Registry tab checks the SHA-256 and the signature,
that the package holds the announced id and version, and approves the
permissions the row lists. Background updates (a minute after start, then
every `update_interval_hours`) install new versions that ask for no new
permissions; the others wait for the user.

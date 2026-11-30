# Extension template

A starting point for a FerroIDE extension with code. Data-only extensions
(themes, Language Packs, snippets) need just `extension.toml` — delete
`Cargo.toml`, `src/` and the `wasm` line.

1. Copy this folder and change `name` in `Cargo.toml` and `id` in
   `extension.toml`.
2. `rustup target add wasm32-wasip2`
3. `cargo run -p ferro_extensions --bin ferro-ext -- build <folder>` builds
   the component into `<folder>/extension.wasm`.
4. In FerroIDE: Extensions → **Install from Folder…** loads it in place;
   after a rebuild, **Reload** picks up the new component.
5. To publish: `ferro-ext publish <folder> --registry <clone of the
   registry> --key <key id> --secret-file <file>`, then open a pull request
   to the registry repository.

The manifest, the API and the permissions are described in
`docs/extensions.md`.

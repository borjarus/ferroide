//! `ferro-ext`: build, package, sign and publish FerroIDE extensions.
//!
//! ```text
//! ferro-ext build <folder>                     build the component (wasm32-wasip2) into <folder>/<wasm>
//! ferro-ext pack <folder> [-o <dir>]           write <id>-<version>.ferroext, print its SHA-256
//! ferro-ext keygen                             print a new publisher key pair
//! ferro-ext publish <folder> --registry <dir> --key <id> --secret-file <file>
//!                                              build, pack, sign, copy into <dir>/packages/ and
//!                                              add the entry to <dir>/index.toml
//! ferro-ext check <folder>                     validate extension.toml and the files it names
//! ```

use std::{
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use anyhow::{Context as _, Result, bail};
use ferro_extensions::{
    manifest::ExtensionManifest,
    package::{self, PACKAGE_EXTENSION},
    registry::{Index, IndexEntry},
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn folder(args: &[String]) -> Result<PathBuf> {
    args.get(1)
        .filter(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .context("missing <folder>")
}

fn run(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("build") => {
            build(&folder(args)?)?;
        }
        Some("check") => {
            let dir = folder(args)?;
            let manifest = check(&dir)?;
            println!("{} {}: ok", manifest.id, manifest.version);
        }
        Some("pack") => {
            let dir = folder(args)?;
            let out = option(args, "-o")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            let (path, sha) = pack(&dir, &out)?;
            println!("{}\nsha256 {sha}", path.display());
        }
        Some("keygen") => {
            let (secret, public) = package::generate_key();
            println!("secret {secret}\npublic {public}");
            eprintln!(
                "Keep the secret key private; publish the public key for the registry's users."
            );
        }
        Some("publish") => {
            let dir = folder(args)?;
            let registry =
                PathBuf::from(option(args, "--registry").context("missing --registry <dir>")?);
            let key = option(args, "--key").context("missing --key <id>")?;
            let secret_file =
                option(args, "--secret-file").context("missing --secret-file <file>")?;
            let secret =
                std::fs::read_to_string(&secret_file).with_context(|| secret_file.clone())?;
            let entry = publish(&dir, &registry, &key, secret.trim())?;
            println!(
                "published {} {} to {} (commit and push the registry to release it)",
                entry.id,
                entry.version,
                registry.display()
            );
        }
        _ => {
            eprintln!(
                "usage: ferro-ext build|check|pack|keygen|publish …\n\
                 see the comment at the top of crates/ferro_extensions/src/bin/ferro-ext.rs"
            );
            bail!("unknown command");
        }
    }
    Ok(())
}

/// Validate the manifest and that the files it names exist.
fn check(dir: &Path) -> Result<ExtensionManifest> {
    let manifest = package::read_manifest(dir)?;
    for path in manifest
        .languages
        .iter()
        .map(|l| format!("{l}/language.toml"))
        .chain(manifest.themes.iter().cloned())
        .chain(manifest.snippets.iter().map(|s| s.path.clone()))
    {
        if !dir.join(&path).is_file() {
            bail!("{}: {path} is missing", manifest.id);
        }
    }
    Ok(manifest)
}

/// Build the component (when the extension has one) and copy it to the
/// path `wasm` names.
fn build(dir: &Path) -> Result<ExtensionManifest> {
    let manifest = check(dir)?;
    let Some(wasm) = &manifest.wasm else {
        println!("{}: no component to build (data only)", manifest.id);
        return Ok(manifest);
    };
    let cargo_toml = dir.join("Cargo.toml");
    let text =
        std::fs::read_to_string(&cargo_toml).with_context(|| cargo_toml.display().to_string())?;
    let crate_name = text
        .lines()
        .find_map(|l| {
            let l = l.trim();
            l.strip_prefix("name")?
                .trim_start()
                .strip_prefix('=')
                .map(|v| v.trim().trim_matches('"').to_string())
        })
        .context("no package name in Cargo.toml")?;
    // Absolute, because the child cargo runs in `dir` and would resolve a
    // relative target dir against it (building into `dir/dir/target`).
    let target_dir = std::path::absolute(
        std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.join("target")),
    )
    .context("target dir")?;
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "--release", "--target", "wasm32-wasip2"])
        .env("CARGO_TARGET_DIR", &target_dir)
        .env_remove("RUSTFLAGS")
        .current_dir(dir)
        .status()
        .context("cargo")?;
    if !status.success() {
        bail!("cargo build failed (is the target installed? rustup target add wasm32-wasip2)");
    }
    let built = target_dir
        .join("wasm32-wasip2")
        .join("release")
        .join(format!("{}.wasm", crate_name.replace('-', "_")));
    std::fs::copy(&built, dir.join(wasm)).with_context(|| built.display().to_string())?;
    println!("{} → {}", built.display(), dir.join(wasm).display());
    Ok(manifest)
}

fn pack(dir: &Path, out: &Path) -> Result<(PathBuf, String)> {
    check(dir)?;
    let (manifest, bytes) = package::pack(dir)?;
    std::fs::create_dir_all(out)?;
    let path = out.join(format!(
        "{}-{}.{PACKAGE_EXTENSION}",
        manifest.id, manifest.version
    ));
    std::fs::write(&path, &bytes)?;
    Ok((path, package::sha256_hex(&bytes)))
}

fn publish(dir: &Path, registry: &Path, key: &str, secret: &str) -> Result<IndexEntry> {
    let manifest = build(dir)?;
    let (path, sha256) = pack(dir, &registry.join("packages"))?;
    let bytes = std::fs::read(&path)?;
    let signature = package::sign(&bytes, secret)?;
    let index_path = registry.join("index.toml");
    let mut index = if index_path.is_file() {
        Index::parse(&std::fs::read_to_string(&index_path)?)?
    } else {
        Index {
            version: 1,
            extension: Vec::new(),
        }
    };
    let entry = IndexEntry {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        api: manifest.api.clone(),
        description: manifest.description.clone(),
        authors: manifest.authors.clone(),
        categories: manifest.categories.clone(),
        repository: manifest.repository.clone(),
        archive: format!(
            "packages/{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
        sha256,
        signature: Some(signature),
        key: Some(key.to_string()),
        permissions: manifest.permissions.clone(),
    };
    index.upsert(entry.clone());
    std::fs::write(&index_path, index.to_toml()?)?;
    Ok(entry)
}

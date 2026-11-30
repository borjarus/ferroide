//! Building the test extensions to WebAssembly components.

#![allow(dead_code)]

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

/// The repository root.
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Build an extension crate for `wasm32-wasip2` and return its component.
/// `None` (the test is skipped) when that fails — usually the target is not
/// installed — unless `FERRO_EXT_REQUIRE` is set.
pub fn build_component(crate_dir: &Path, name: &str) -> Option<PathBuf> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = LOCK
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let target_dir = repo().join("target").join("extensions");
    let output = Command::new(env!("CARGO"))
        .args(["build", "--release", "--target", "wasm32-wasip2", "--quiet"])
        .env("CARGO_TARGET_DIR", &target_dir)
        .env_remove("RUSTFLAGS")
        .current_dir(crate_dir)
        .output()
        .expect("cargo");
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if std::env::var_os("FERRO_EXT_REQUIRE").is_some() {
            panic!("building {name} failed:\n{stderr}");
        }
        eprintln!(
            "skipped: cannot build {name} for wasm32-wasip2 (rustup target add wasm32-wasip2)\n{stderr}"
        );
        return None;
    }
    let wasm = target_dir
        .join("wasm32-wasip2")
        .join("release")
        .join(format!("{}.wasm", name.replace('-', "_")));
    assert!(wasm.is_file(), "{} missing", wasm.display());
    Some(wasm)
}

/// The probe test extension.
pub fn probe() -> Option<PathBuf> {
    static PROBE: OnceLock<Option<PathBuf>> = OnceLock::new();
    PROBE
        .get_or_init(|| {
            build_component(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/probe"),
                "probe",
            )
        })
        .clone()
}

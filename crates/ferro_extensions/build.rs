//! Embeds the built-in extensions (`extensions/builtin/` in the repository),
//! every file of each, so the binary needs no data files.

use std::{
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let builtin = manifest_dir.join("../../extensions/builtin");
    println!("cargo:rerun-if-changed={}", builtin.display());

    let mut dirs: Vec<PathBuf> = fs::read_dir(&builtin)
        .expect("extensions/builtin folder")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("extension.toml").is_file())
        .collect();
    dirs.sort();

    let mut out = String::from(
        "/// `(folder name, [(path inside the extension, contents)])` of every built-in extension.\n",
    );
    out.push_str("/// One embedded file: (path inside the extension, contents).\n");
    out.push_str("pub type File = (&'static str, &'static [u8]);\n");
    out.push_str("pub static EXTENSIONS: &[(&str, &[File])] = &[\n");
    for dir in dirs {
        println!("cargo:rerun-if-changed={}", dir.display());
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let mut list = Vec::new();
        files(&dir, &mut list);
        writeln!(out, "    ({name:?}, &[").unwrap();
        for file in list {
            println!("cargo:rerun-if-changed={}", file.display());
            let rel = file
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            writeln!(
                out,
                "        ({rel:?}, include_bytes!({:?})),",
                file.display().to_string()
            )
            .unwrap();
        }
        out.push_str("    ]),\n");
    }
    out.push_str("];\n");
    let dest = PathBuf::from(env::var("OUT_DIR").unwrap()).join("builtin_extensions.rs");
    fs::write(dest, out).unwrap();
}

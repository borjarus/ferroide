//! Built-in and sample extensions, installing, approvals, the registry and
//! updates.

mod common;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use ferro_extensions::{
    ExtensionManager, HostConfig, Origin,
    manifest::ExtensionManifest,
    package::{self, TrustedKeys, VerifyError},
    registry::{Index, IndexEntry},
    runtime::{CallError, Context},
};
use ferro_languages::LanguageRegistry;
use ferro_syntax::QueryKind;

fn samples() -> PathBuf {
    common::repo().join("extensions").join("samples")
}

fn manager(dir: &Path) -> ExtensionManager {
    ExtensionManager::new(Some(dir.join("extensions")), HostConfig::default())
}

fn registry_of(manager: &ExtensionManager) -> LanguageRegistry {
    let mut registry = LanguageRegistry::builtin();
    let problems = manager.extend_registry(&mut registry);
    assert!(problems.is_empty(), "{problems:?}");
    registry
}

#[test]
fn builtin_extensions_carry_five_language_packs() {
    let manager = ExtensionManager::builtin_only();
    let languages: Vec<String> = manager
        .extensions()
        .iter()
        .filter(|e| {
            e.origin == Origin::Builtin && e.manifest.categories.iter().any(|c| c == "language")
        })
        .map(|e| e.id().to_string())
        .collect();
    assert!(languages.len() >= 5, "{languages:?}");
    let registry = registry_of(&manager);
    for (file, id) in [
        ("init.lua", "lua"),
        ("Gemfile", "ruby"),
        ("deploy.sh", "bash"),
        ("schema.sql", "sql"),
        ("ci.yml", "yaml"),
    ] {
        let pack = registry
            .detect_path(Path::new(file))
            .unwrap_or_else(|| panic!("{file} not detected"));
        assert_eq!(pack.id(), id);
        let syntax = pack.syntax().unwrap_or_else(|e| panic!("{id}: {e}"));
        assert!(syntax.has_query(QueryKind::Highlights), "{id}");
    }
    // Without the extensions those languages are unknown.
    assert!(
        LanguageRegistry::builtin()
            .detect_path(Path::new("init.lua"))
            .is_none()
    );
    // A disabled extension contributes nothing.
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    manager.set_enabled("lang-lua", false);
    let mut registry = LanguageRegistry::builtin();
    manager.extend_registry(&mut registry);
    assert!(registry.detect_path(Path::new("init.lua")).is_none());
    assert!(
        !manager_in(dir.path()).is_enabled("lang-lua"),
        "state is kept"
    );
}

fn manager_in(dir: &Path) -> ExtensionManager {
    manager(dir)
}

#[test]
fn samples_and_template_are_valid() {
    let mut dirs: Vec<PathBuf> = fs::read_dir(samples())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    dirs.push(common::repo().join("extensions").join("template"));
    let mut categories = Vec::new();
    for dir in dirs {
        let manifest =
            package::read_manifest(&dir).unwrap_or_else(|e| panic!("{}: {e:#}", dir.display()));
        for folder in &manifest.languages {
            assert!(dir.join(folder).join("language.toml").is_file(), "{folder}");
        }
        for path in manifest
            .themes
            .iter()
            .chain(manifest.snippets.iter().map(|s| &s.path))
        {
            assert!(dir.join(path).is_file(), "{path}");
        }
        categories.extend(manifest.categories.clone());
    }
    for needed in ["language", "theme", "tool"] {
        assert!(categories.iter().any(|c| c == needed), "a {needed} sample");
    }
}

#[test]
fn installing_a_language_extension_needs_approval_for_its_server() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(dir.path());
    let (_, bytes) = package::pack(&samples().join("lang-vue")).unwrap();
    let ext = manager.install_package(&bytes, false).unwrap();
    assert_eq!(ext.origin, Origin::Installed);
    assert!(manager.needs_approval(&ext));

    let mut registry = LanguageRegistry::builtin();
    let problems = manager.extend_registry(&mut registry);
    assert!(
        problems.iter().any(|p| p.contains("vue-language-server")),
        "{problems:?}"
    );
    let vue = registry.detect_path(Path::new("App.vue")).unwrap();
    assert!(
        vue.manifest().language_servers.is_empty(),
        "not approved yet"
    );

    manager.approve("lang-vue");
    assert!(!manager.needs_approval(&manager.get("lang-vue").unwrap()));
    let registry = registry_of(&manager);
    let vue = registry.detect_path(Path::new("App.vue")).unwrap();
    assert_eq!(vue.manifest().language_servers[0].id, "vue-language-server");

    // Highlighting with TypeScript injected into <script lang="ts">.
    let syntax = vue.syntax().unwrap();
    let text =
        "<script setup lang=\"ts\">\nconst n: number = 1\n</script>\n<template><div/></template>\n";
    let registry = std::sync::Arc::new(registry);
    let tree = ferro_syntax::SyntaxTree::parse_with(
        syntax,
        &ferro_text::Rope::from_str(text),
        registry.resolver(),
    )
    .unwrap();
    let at = text.find("const").unwrap();
    let names: Vec<String> = tree
        .highlights(0..text.len())
        .into_iter()
        .filter(|s| s.range.start <= at && at < s.range.end)
        .map(|s| s.name)
        .collect();
    assert!(names.iter().any(|n| n.starts_with("keyword")), "{names:?}");

    assert_eq!(manager.snippets("vue").len(), 4);
    assert!(manager.snippets("rust").is_empty());
    let project = dir.path().join("web");
    fs::create_dir_all(&project).unwrap();
    assert!(
        manager
            .run_templates(&project)
            .iter()
            .all(|(e, _)| e != "lang-vue")
    );
    fs::write(project.join("vite.config.ts"), "").unwrap();
    assert!(
        manager
            .run_templates(&project)
            .iter()
            .any(|(e, t)| e == "lang-vue" && t.command == "npm run dev")
    );

    // Survives a restart; uninstalling removes it.
    let again = ExtensionManager::new(Some(dir.path().join("extensions")), HostConfig::default());
    assert!(!again.needs_approval(&again.get("lang-vue").unwrap()));
    again.uninstall("lang-vue").unwrap();
    assert!(again.get("lang-vue").is_none());
    assert!(
        again.uninstall("lang-lua").is_err(),
        "built-in ones are only disabled"
    );
}

#[test]
fn themes_come_from_enabled_extensions() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager(dir.path());
    manager
        .install_dev(&samples().join("dusk-theme"), false)
        .unwrap();
    let themes = manager.themes();
    assert_eq!(themes.len(), 1);
    let json: serde_json::Value = serde_json::from_str(&themes[0].1).unwrap();
    assert_eq!(json["themes"][0]["name"], "Ferro Dusk");
    assert!(
        !manager.needs_approval(&manager.get("dusk-theme").unwrap()),
        "no permissions"
    );
    manager.set_enabled("dusk-theme", false);
    assert!(manager.themes().is_empty());
}

#[test]
fn the_toolbox_runs_actions_and_fills_its_panel() {
    let Some(wasm) = common::build_component(&samples().join("toolbox"), "toolbox") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    // A copy of the sample with its component, as `ferro-ext build` leaves it.
    let ext_dir = dir.path().join("toolbox");
    fs::create_dir_all(&ext_dir).unwrap();
    fs::copy(
        samples().join("toolbox/extension.toml"),
        ext_dir.join("extension.toml"),
    )
    .unwrap();
    fs::copy(&wasm, ext_dir.join("extension.wasm")).unwrap();

    let project = dir.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/main.rs"), "fn main() {\n}\n").unwrap();
    fs::write(project.join("src/lib.rs"), "a\nb\nc\n").unwrap();
    fs::write(project.join("README.md"), "# x\n").unwrap();
    let cx = |selection: &str| Context {
        project_root: Some(project.to_string_lossy().into_owned()),
        file: None,
        language: None,
        selection: Some(selection.into()),
        line: None,
    };

    let manager = manager(dir.path());
    manager.install_dev(&ext_dir, false).unwrap();
    assert_eq!(
        manager
            .actions()
            .iter()
            .filter(|(e, _)| e.id() == "toolbox")
            .count(),
        8
    );
    let sorted = manager
        .run_action("toolbox", "sort-lines", cx("b\na\n"))
        .unwrap();
    assert_eq!(sorted.replace_selection.as_deref(), Some("a\nb\n"));
    let camel = manager
        .run_action("toolbox", "camel-case", cx("hello_big world"))
        .unwrap();
    assert_eq!(camel.replace_selection.as_deref(), Some("helloBigWorld"));
    assert!(matches!(
        manager.run_action("toolbox", "sort-lines", cx("")),
        Err(CallError::Failed(_))
    ));

    // The panel reads files: denied until approved.
    match manager.panel_content("toolbox", "stats", cx("")) {
        Err(CallError::Failed(m)) => assert!(m.contains("permission denied"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(
        manager
            .logs("toolbox")
            .iter()
            .any(|l| l.contains("permission denied"))
    );
    manager.approve("toolbox");
    let content = manager.panel_content("toolbox", "stats", cx("")).unwrap();
    assert_eq!(content.items[0].label, "3 files, 6 lines");
    let rs = content.items.iter().find(|i| i.id == "type:rs").unwrap();
    assert_eq!(rs.detail.as_deref(), Some("2 files · 5 lines"));
    let main = content
        .items
        .iter()
        .find(|i| i.parent.as_deref() == Some("type:rs") && i.label.ends_with("lib.rs"))
        .unwrap();
    assert_eq!(main.location.as_ref().unwrap().path, "src/lib.rs");
}

// ----- registry ----------------------------------------------------------------

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

/// A data-only extension of `version`, asking for `process`.
fn write_extension(dir: &Path, version: &str, process: &[&str]) -> ExtensionManifest {
    fs::create_dir_all(dir.join("snippets")).unwrap();
    let process: Vec<String> = process.iter().map(|p| format!("{p:?}")).collect();
    fs::write(
        dir.join("extension.toml"),
        format!(
            "id = \"snips\"\nname = \"Snips\"\nversion = \"{version}\"\ncategories = [\"snippets\"]\n\
             [permissions]\nprocess = [{}]\n[[snippets]]\nlanguage = \"*\"\npath = \"snippets/all.toml\"\n",
            process.join(", ")
        ),
    )
    .unwrap();
    fs::write(
        dir.join("snippets/all.toml"),
        format!("[[snippet]]\nprefix = \"v\"\nbody = \"{version}\"\n"),
    )
    .unwrap();
    package::read_manifest(dir).unwrap()
}

/// Publish into a registry repository and commit.
fn publish(repo: &Path, ext: &Path, secret: &str) -> IndexEntry {
    let (manifest, bytes) = package::pack(ext).unwrap();
    let rel = format!("packages/{}-{}.ferroext", manifest.id, manifest.version);
    fs::create_dir_all(repo.join("packages")).unwrap();
    fs::write(repo.join(&rel), &bytes).unwrap();
    let entry = IndexEntry {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        api: manifest.api.clone(),
        description: String::new(),
        authors: Vec::new(),
        categories: manifest.categories.clone(),
        repository: None,
        archive: rel,
        sha256: package::sha256_hex(&bytes),
        signature: Some(package::sign(&bytes, secret).unwrap()),
        key: Some("test-key".into()),
        permissions: manifest.permissions.clone(),
    };
    let path = repo.join("index.toml");
    let mut index = fs::read_to_string(&path)
        .map(|t| Index::parse(&t).unwrap())
        .unwrap_or_default();
    index.version = 1;
    index.upsert(entry.clone());
    fs::write(&path, index.to_toml().unwrap()).unwrap();
    git(repo, &["add", "-A"]);
    git(
        repo,
        &[
            "commit",
            "-q",
            "-m",
            &format!("{} {}", entry.id, entry.version),
        ],
    );
    entry
}

#[test]
fn registry_install_verifies_signatures_and_updates_in_the_background() {
    if which::which("git").is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("registry");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let (secret, public) = package::generate_key();
    let ext = dir.path().join("snips");
    write_extension(&ext, "1.0.0", &["git"]);
    let first = publish(&repo, &ext, &secret);

    let manager = manager(dir.path());
    let registry = manager.registry(&repo.to_string_lossy()).unwrap();
    registry.sync().unwrap();
    let index = registry.index().unwrap();
    assert_eq!(index.latest().len(), 1);
    let keys = TrustedKeys([("test-key".to_string(), public.clone())].into());

    // Unknown key, tampering and unsigned packages are refused.
    let untrusted = TrustedKeys::default();
    let err = manager
        .install_from_registry(&registry, &first, &untrusted, false, true)
        .unwrap_err();
    assert!(format!("{err:#}").contains("not trusted"), "{err:#}");
    let bytes = registry.fetch(&first).unwrap();
    let mut tampered = bytes.clone();
    *tampered.last_mut().unwrap() ^= 1;
    assert!(matches!(
        keys.verify(
            &tampered,
            &first.sha256,
            first.signature.as_deref(),
            first.key.as_deref(),
            false
        ),
        Err(VerifyError::Digest { .. })
    ));
    let (other_secret, _) = package::generate_key();
    let forged = package::sign(&bytes, &other_secret).unwrap();
    assert_eq!(
        keys.verify(
            &bytes,
            &first.sha256,
            Some(&forged),
            Some("test-key"),
            false
        ),
        Err(VerifyError::BadSignature)
    );
    assert_eq!(
        keys.verify(&bytes, &first.sha256, None, None, false),
        Err(VerifyError::Unsigned)
    );

    let installed = manager
        .install_from_registry(&registry, &first, &keys, false, true)
        .unwrap();
    assert_eq!(installed.manifest.version, "1.0.0");
    assert!(manager.updates(&index).is_empty());

    // 1.1.0 asks for nothing new: installed by the background update.
    write_extension(&ext, "1.1.0", &["git"]);
    publish(&repo, &ext, &secret);
    registry.sync().unwrap();
    let index = registry.index().unwrap();
    let updates = manager.updates(&index);
    assert_eq!(updates.len(), 1);
    assert!(!updates[0].needs_approval);
    let (done, skipped) = manager.apply_updates(&registry, &index, &keys, false);
    assert_eq!((done.len(), skipped.len()), (1, 0));
    assert_eq!(manager.get("snips").unwrap().manifest.version, "1.1.0");
    assert_eq!(manager.snippets("any")[0].body, "1.1.0");

    // 2.0.0 asks for more: it waits for the user.
    write_extension(&ext, "2.0.0", &["git", "cargo"]);
    publish(&repo, &ext, &secret);
    registry.sync().unwrap();
    let index = registry.index().unwrap();
    let (done, skipped) = manager.apply_updates(&registry, &index, &keys, false);
    assert!(done.is_empty());
    assert!(skipped[0].0.needs_approval);
    assert_eq!(manager.get("snips").unwrap().manifest.version, "1.1.0");
    // Installing it by hand with approval.
    manager
        .install_from_registry(&registry, &skipped[0].0.entry, &keys, false, true)
        .unwrap();
    let snips = manager.get("snips").unwrap();
    assert_eq!(snips.manifest.version, "2.0.0");
    assert!(manager.granted(&snips).may_run("cargo"));
}

#[test]
fn packages_are_deterministic_and_unpack_safely() {
    let dusk = samples().join("dusk-theme");
    let (_, a) = package::pack(&dusk).unwrap();
    let (_, b) = package::pack(&dusk).unwrap();
    assert_eq!(a, b);
    let dir = tempfile::tempdir().unwrap();
    let manifest = package::unpack(&a, &dir.path().join("out")).unwrap();
    assert_eq!(manifest.id, "dusk-theme");
    assert!(dir.path().join("out/themes/dusk.json").is_file());
    assert!(
        package::unpack(&a, &dir.path().join("out")).is_err(),
        "never over an existing folder"
    );
    assert!(package::unpack(b"not a package", &dir.path().join("bad")).is_err());
    assert!(
        !dir.path().join("bad").exists(),
        "a failed unpack leaves nothing"
    );
}

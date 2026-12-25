//! Fitness functions for the workspace's architectural boundaries.
//!
//! These tests read the crate manifests, so adding a forbidden dependency fails
//! CI even when the code that uses it would still compile. They complement the
//! compiler: Rust enforces what a crate *can* name, not what it *should* own.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const CPUI_CRATES: &[&str] = &["cpui", "cpui-desktop", "cpui-test"];
const FORBIDDEN_UI_FRAMEWORKS: &[&str] = &["gpui", "gpui-kit", "ksni"];

fn is_cpui_crate(name: &str) -> bool {
    name == "cpui" || name.starts_with("cpui-")
}

fn is_forbidden_ui_framework(name: &str) -> bool {
    let base = name.split(':').next().unwrap_or(name);
    base == "gpui"
        || base.starts_with("gpui-")
        || base.starts_with("gpui_")
        || base == "gpui-kit"
        || base == "ksni"
        || base.starts_with("ksni-")
        || base.starts_with("ksni_")
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/app lives two levels below the workspace root")
        .to_path_buf()
}

fn read_toml(path: &Path) -> toml::Value {
    let raw = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()));
    toml::from_str(&raw).unwrap_or_else(|error| panic!("invalid {}: {error}", path.display()))
}

fn manifest(crate_dir: &str) -> toml::Value {
    read_toml(
        &workspace_root()
            .join("crates")
            .join(crate_dir)
            .join("Cargo.toml"),
    )
}

/// Adds each declared dependency key and, when a dependency is renamed with
/// `package = "..."`, the real package name as well.
fn add_dependency_names(table: Option<&toml::Value>, names: &mut BTreeSet<String>) {
    let Some(table) = table.and_then(toml::Value::as_table) else {
        return;
    };
    for (declared, spec) in table {
        names.insert(declared.clone());
        if let Some(package) = spec
            .as_table()
            .and_then(|spec| spec.get("package"))
            .and_then(toml::Value::as_str)
        {
            names.insert(package.to_string());
        }
    }
}

/// Shipped dependencies: `[dependencies]` plus `[target.*.dependencies]`.
fn dependency_names(manifest: &toml::Value) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    add_dependency_names(manifest.get("dependencies"), &mut names);
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            add_dependency_names(target.get("dependencies"), &mut names);
        }
    }
    names
}

fn target_dependency_names(manifest: &toml::Value, kind: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            add_dependency_names(target.get(kind), &mut names);
        }
    }
    names
}

/// Dev/build dependencies, including target-scoped dev/build tables.
fn dev_build_dependency_names(manifest: &toml::Value) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    add_dependency_names(manifest.get("dev-dependencies"), &mut names);
    add_dependency_names(manifest.get("build-dependencies"), &mut names);
    names.extend(target_dependency_names(manifest, "dev-dependencies"));
    names.extend(target_dependency_names(manifest, "build-dependencies"));
    names
}

/// Every dependency table, including dev, build, and target-scoped tables.
fn all_dependency_names(manifest: &toml::Value) -> BTreeSet<String> {
    let mut names = dependency_names(manifest);
    names.extend(dev_build_dependency_names(manifest));
    names
}

/// Checks shipped and dev/build dependency tables against separate allowlists,
/// so a test-only crate cannot be mistaken for a shipped dependency and no
/// target-specific or build-script dependency slips past the guard.
fn assert_only(crate_dir: &str, shipped_allowed: &[&str], dev_build_allowed: &[&str]) {
    let manifest = manifest(crate_dir);
    let unexpected_shipped: Vec<String> = dependency_names(&manifest)
        .into_iter()
        .filter(|dependency| !shipped_allowed.contains(&dependency.as_str()))
        .collect();
    assert!(
        unexpected_shipped.is_empty(),
        "{crate_dir} gained dependencies outside its architectural boundary: {unexpected_shipped:?}"
    );
    let unexpected_dev_build: Vec<String> = dev_build_dependency_names(&manifest)
        .into_iter()
        .filter(|dependency| !dev_build_allowed.contains(&dependency.as_str()))
        .collect();
    assert!(
        unexpected_dev_build.is_empty(),
        "{crate_dir} gained dev/build dependencies outside its architectural boundary: {unexpected_dev_build:?}"
    );
}

fn assert_absent(crate_dir: &str, forbidden: &[&str]) {
    let dependencies = all_dependency_names(&manifest(crate_dir));
    let found: Vec<&str> = forbidden
        .iter()
        .copied()
        .filter(|name| dependencies.contains(*name))
        .collect();
    assert!(
        found.is_empty(),
        "{crate_dir} must not depend on {found:?}, even in dev/build/target tables"
    );
}

/// Collects forbidden package names from every dependency table, workspace
/// dependencies, `[patch.*]`, and `[replace]`, including renamed aliases and
/// versioned keys such as `"gpui-kit:0.3.0"`.
fn forbidden_references(manifest: &toml::Value, forbidden: &[&str]) -> BTreeSet<String> {
    let mut names = all_dependency_names(manifest);
    if let Some(workspace_dependencies) = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
    {
        add_dependency_names(Some(workspace_dependencies), &mut names);
    }
    if let Some(patches) = manifest.get("patch").and_then(toml::Value::as_table) {
        for registry in patches.values() {
            add_dependency_names(Some(registry), &mut names);
        }
    }
    if let Some(replace) = manifest.get("replace") {
        add_dependency_names(Some(replace), &mut names);
    }
    let mut found = BTreeSet::new();
    for name in names {
        for forbidden_name in forbidden {
            let family_match = if *forbidden_name == "gpui" {
                is_forbidden_ui_framework(&name)
            } else {
                name == *forbidden_name || name.split(':').next() == Some(*forbidden_name)
            };
            if family_match {
                found.insert((*forbidden_name).to_string());
            }
        }
    }
    found
}

#[test]
fn domain_stays_pure() {
    // No serde, HTTP, runtime, UI, or database crates may enter the domain.
    assert_only("domain", &["chrono", "thiserror"], &[]);
    assert_absent(
        "domain",
        &[
            "serde",
            "serde_json",
            "reqwest",
            "tokio",
            "cpui",
            "cpui-desktop",
            "cpui-test",
            "gpui",
            "gpui-kit",
            "ksni",
            "rusqlite",
        ],
    );
}

#[test]
fn application_depends_on_ports_not_implementations() {
    assert_only(
        "application",
        &[
            "rundrive-domain",
            "async-trait",
            "bytes",
            "chrono",
            "tracing",
        ],
        &["tokio", "tempfile", "blake3"],
    );
    assert_absent(
        "application",
        &[
            "rundrive-infrastructure",
            "rundrive-ui",
            "cpui",
            "cpui-desktop",
            "cpui-test",
            "gpui",
            "gpui-kit",
            "ksni",
            "rusqlite",
        ],
    );
}

#[test]
fn infrastructure_never_depends_on_the_ui() {
    assert_only(
        "infrastructure",
        &[
            "rundrive-domain",
            "rundrive-application",
            "async-trait",
            "bytes",
            "chrono",
            "serde",
            "serde_json",
            "tokio",
            "reqwest",
            "oauth2",
            "oo7",
            "directories",
            "toml",
            "toml_edit",
            "tracing",
            "tracing-subscriber",
            "tracing-appender",
            "tiny_http",
            "open",
            "url",
            "httpdate",
            "futures-util",
            "thiserror",
            "self_update",
            "rusqlite",
            "blake3",
            "cap-std",
            "cap-fs-ext",
        ],
        &["tempfile", "wiremock", "flate2", "sha2", "tar"],
    );
    assert_absent(
        "infrastructure",
        &[
            "rundrive-ui",
            "cpui",
            "cpui-desktop",
            "cpui-test",
            "gpui",
            "gpui-kit",
            "ksni",
        ],
    );
}

#[test]
fn ui_never_reaches_past_the_application_facade() {
    assert_only(
        "ui",
        &[
            "rundrive-application",
            "rundrive-domain",
            "chrono",
            "tracing",
            "tokio",
            "cpui",
            "cpui-desktop",
            "open",
        ],
        &["cpui-test"],
    );
    assert_absent(
        "ui",
        &[
            "rundrive-infrastructure",
            "reqwest",
            "oauth2",
            "oo7",
            "gpui",
            "gpui-kit",
            "ksni",
            "self_update",
            "rusqlite",
        ],
    );
}

#[test]
fn only_the_composition_root_wires_every_layer() {
    assert_only(
        "app",
        &[
            "rundrive-application",
            "rundrive-domain",
            "rundrive-infrastructure",
            "rundrive-ui",
            "directories",
            "tokio",
            "tracing",
        ],
        &["tempfile", "toml"],
    );
    assert_absent(
        "app",
        &[
            "gpui",
            "gpui-kit",
            "ksni",
            "cpui",
            "cpui-desktop",
            "cpui-test",
        ],
    );
}

/// Every declaration of a CPUI crate outside the workspace table must inherit
/// it with `{ workspace = true }`. CPUI supports both Wayland and X11, so no
/// x11/wayland feature restriction is enforced (Wayland-only is retired).
fn assert_cpui_workspace_override(crate_dir: &str) {
    let manifest = manifest(crate_dir);
    let mut tables = vec![
        manifest.get("dependencies"),
        manifest.get("dev-dependencies"),
        manifest.get("build-dependencies"),
    ];
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            tables.push(target.get("dependencies"));
            tables.push(target.get("dev-dependencies"));
            tables.push(target.get("build-dependencies"));
        }
    }
    for table in tables.into_iter().flatten() {
        for name in ["cpui", "cpui-desktop", "cpui-test"] {
            let Some(cpui) = table.get(name) else {
                continue;
            };
            let cpui = cpui.as_table().unwrap_or_else(|| {
                panic!("{crate_dir} must declare {name} as {{ workspace = true }}, not a version")
            });
            assert_eq!(
                cpui.get("workspace").and_then(toml::Value::as_bool),
                Some(true),
                "{crate_dir} must inherit {name} from the workspace"
            );
        }
    }
}

fn all_manifests() -> Vec<PathBuf> {
    fn collect(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = entry.file_name();
            if name == "target" || name == ".git" {
                continue;
            }
            if path.is_dir() {
                collect(&path, found);
            } else if name == "Cargo.toml" {
                found.push(path);
            }
        }
    }

    let mut found = Vec::new();
    collect(&workspace_root(), &mut found);
    found.sort();
    found
}

fn mentions_direct_filesystem_io(source: &str) -> bool {
    source.lines().any(|line| {
        let code = line.split("//").next().unwrap_or("").trim();
        if code.contains("std::fs") || code.contains("tokio::fs") {
            return true;
        }
        let is_import = code.starts_with("use std::") || code.starts_with("use tokio::");
        is_import
            && code
                .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
                .any(|token| token == "fs")
    })
}

/// Filesystem access belongs to infrastructure adapters; domain and
/// application sync code must use the ports instead of `std::fs`/`tokio::fs`.
#[test]
fn application_and_domain_do_not_touch_the_filesystem_directly() {
    fn rust_files(dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                files.extend(rust_files(&path));
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                files.push(path);
            }
        }
        files
    }

    for crate_dir in ["domain", "application"] {
        let src = workspace_root().join("crates").join(crate_dir).join("src");
        for file in rust_files(&src) {
            let source = std::fs::read_to_string(&file).unwrap();
            assert!(
                !mentions_direct_filesystem_io(&source),
                "{} must use a port instead of direct filesystem access",
                file.display()
            );
        }
    }
}

#[test]
fn filesystem_scan_ignores_comments_and_catches_grouped_imports() {
    assert!(!mentions_direct_filesystem_io(
        "/// never use std::fs here\nfn ok() {}"
    ));
    assert!(mentions_direct_filesystem_io("use std::{fs, path::Path};"));
    assert!(mentions_direct_filesystem_io(
        "use tokio::{fs::File, sync::Mutex};"
    ));
    assert!(mentions_direct_filesystem_io(
        "let _ = std::fs::read(path);"
    ));
}

#[test]
fn cpui_is_pinned_in_the_workspace_and_only_ui_declares_cpui_crates() {
    let root_path = workspace_root().join("Cargo.toml");
    let root = read_toml(&root_path);
    let dependencies = root
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(toml::Value::as_table)
        .expect("workspace dependencies are declared");
    for forbidden in FORBIDDEN_UI_FRAMEWORKS {
        assert!(
            !dependencies.contains_key(*forbidden),
            "workspace must not declare {forbidden}"
        );
    }
    for name in CPUI_CRATES {
        let value = dependencies
            .get(*name)
            .unwrap_or_else(|| panic!("{name} is declared in the workspace manifest"));
        let version = value
            .as_str()
            .or_else(|| value.get("version").and_then(toml::Value::as_str))
            .unwrap_or_else(|| panic!("{name} must declare an explicit workspace version"));
        assert_eq!(version, "0.4.3", "{name} must be pinned to CPUI 0.4.3");
    }

    let ui_path = workspace_root().join("crates/ui/Cargo.toml");
    let ui = manifest("ui");
    for (table_name, name) in [
        ("dependencies", "cpui"),
        ("dependencies", "cpui-desktop"),
        ("dev-dependencies", "cpui-test"),
    ] {
        assert!(
            ui.get(table_name)
                .and_then(|table| table.get(name))
                .is_some(),
            "crates/ui must declare {name} in [{table_name}]"
        );
    }
    assert_cpui_workspace_override("ui");

    // Only crates/ui may declare CPUI crates (the workspace root may only list
    // them in [workspace.dependencies], checked above).
    for path in all_manifests() {
        if path == root_path || path == ui_path {
            continue;
        }
        let parsed = read_toml(&path);
        let names = all_dependency_names(&parsed);
        let found: Vec<String> = names
            .into_iter()
            .filter(|name| is_cpui_crate(name))
            .collect();
        assert!(
            found.is_empty(),
            "{} must not declare CPUI crates outside crates/ui: {found:?}",
            path.display()
        );
    }

    let lock = read_toml(&workspace_root().join("Cargo.lock"));
    let locked: BTreeMap<String, String> = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .expect("Cargo.lock contains [[package]] entries")
        .iter()
        .filter_map(|package| {
            let name = package.get("name")?.as_str()?;
            let version = package.get("version")?.as_str()?;
            Some((name.to_string(), version.to_string()))
        })
        .collect();
    for name in [
        "cpui",
        "cpui-desktop",
        "cpui-test",
        "cpui-icons",
        "cpui-render",
    ] {
        assert_eq!(
            locked.get(name).map(String::as_str),
            Some("0.4.3"),
            "{name} must be locked to CPUI 0.4.3"
        );
    }
    for (name, version) in &locked {
        if is_cpui_crate(name) {
            assert_eq!(
                version, "0.4.3",
                "all CPUI crates in Cargo.lock must stay on 0.4.3 ({name})"
            );
        }
    }
    for forbidden in FORBIDDEN_UI_FRAMEWORKS {
        assert!(
            !locked.contains_key(*forbidden),
            "Cargo.lock must not contain {forbidden}"
        );
    }
}

#[test]
fn no_gpui_gpui_kit_or_ksni_remains_in_any_manifest() {
    let manifests = all_manifests();
    assert!(!manifests.is_empty());
    for path in manifests {
        let parsed = read_toml(&path);
        let found = forbidden_references(&parsed, FORBIDDEN_UI_FRAMEWORKS);
        assert!(
            found.is_empty(),
            "{} must not reference {found:?} in dependencies, workspace dependencies, patches, or replace",
            path.display()
        );
    }
}

fn rust_sources_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            files.extend(rust_sources_under(&path));
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            files.push(path);
        }
    }
    files
}

fn code_mentions(source: &str, needles: &[&str]) -> bool {
    source.lines().any(|line| {
        let code = line.split("//").next().unwrap_or("").to_ascii_lowercase();
        needles.iter().any(|needle| code.contains(needle))
    })
}

#[test]
fn ui_state_and_pure_format_helpers_stay_cpui_free() {
    let root = workspace_root().join("crates/ui/src");
    let mut files = rust_sources_under(&root.join("state"));
    files.push(root.join("components/format.rs"));
    assert!(!files.is_empty());
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        assert!(
            !code_mentions(&source, &["cpui"]),
            "{} must stay a pure view model without CPUI imports",
            file.display()
        );
    }
}

#[test]
fn no_gpui_or_ksni_remains_in_crate_sources() {
    let crates_dir = workspace_root().join("crates");
    for entry in std::fs::read_dir(&crates_dir).unwrap() {
        let entry = entry.unwrap();
        let src = entry.path().join("src");
        if !src.is_dir() {
            continue;
        }
        for file in rust_sources_under(&src) {
            let source = std::fs::read_to_string(&file).unwrap();
            assert!(
                !code_mentions(&source, &["gpui", "ksni"]),
                "{} still references a retired GPUI/ksni UI framework",
                file.display()
            );
        }
    }
}

#[test]
fn ui_framework_family_matcher_covers_platform_crates() {
    for name in [
        "gpui",
        "gpui-kit",
        "gpui-kit:0.3.0",
        "gpui_platform_linux",
        "gpui-render",
        "ksni",
        "ksni-0.2",
    ] {
        assert!(is_forbidden_ui_framework(name), "{name} must be forbidden");
    }
    for name in ["cpui", "cpui-desktop", "tokio"] {
        assert!(!is_forbidden_ui_framework(name), "{name} must be allowed");
    }
    // The retired framework families are matched by prefix as well as exact name.
    assert!(is_forbidden_ui_framework("ksni_like_ok"));
    assert!(is_forbidden_ui_framework("gpui-like"));
}

#[test]
fn dependency_scan_reads_table_and_target_forms() {
    let manifest: toml::Value = toml::from_str(
        r#"
        [dependencies]
        alpha = "1"

        [dependencies.beta]
        path = "../beta"

        [dev-dependencies]
        gamma = "1"

        [target.'cfg(unix)'.dependencies]
        delta = "1"

        [target.'cfg(unix)'.dev-dependencies]
        epsilon = "1"
        "#,
    )
    .unwrap();

    let shipped = dependency_names(&manifest);
    assert_eq!(
        shipped.into_iter().collect::<Vec<_>>(),
        vec!["alpha", "beta", "delta"]
    );
    let all = all_dependency_names(&manifest);
    assert_eq!(
        all.into_iter().collect::<Vec<_>>(),
        vec!["alpha", "beta", "delta", "epsilon", "gamma"]
    );
}

#[test]
fn dependency_scan_catches_renamed_aliases_and_patch_or_replace_entries() {
    let manifest: toml::Value = toml::from_str(
        r#"
        [dependencies]
        ui = { package = "gpui", version = "0.3" }

        [dev-dependencies.tray]
        package = "ksni"
        version = "0.2"

        [patch.crates-io]
        kit = { package = "gpui-kit", path = "../gpui-kit" }

        [replace]
        "gpui-kit:0.3.0" = { path = "../gpui-kit-old" }
        "#,
    )
    .unwrap();

    let all = all_dependency_names(&manifest);
    assert!(all.contains("ui"));
    assert!(all.contains("gpui"));
    assert!(all.contains("tray"));
    assert!(all.contains("ksni"));

    let found = forbidden_references(&manifest, FORBIDDEN_UI_FRAMEWORKS);
    assert_eq!(
        found.into_iter().collect::<Vec<_>>(),
        vec!["gpui", "gpui-kit", "ksni"]
    );
}

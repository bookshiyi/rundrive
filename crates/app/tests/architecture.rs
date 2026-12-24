//! Fitness functions for the workspace's architectural boundaries.
//!
//! These tests read the crate manifests, so adding a forbidden dependency fails
//! CI even when the code that uses it would still compile. They complement the
//! compiler: Rust enforces what a crate *can* name, not what it *should* own.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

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

fn table_names(table: Option<&toml::Value>) -> BTreeSet<String> {
    table
        .and_then(toml::Value::as_table)
        .map(|table| table.keys().cloned().collect())
        .unwrap_or_default()
}

fn target_tables(manifest: &toml::Value, kind: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            names.extend(table_names(target.get(kind)));
        }
    }
    names
}

/// Shipped dependencies: `[dependencies]` plus `[target.*.dependencies]`.
fn dependency_names(manifest: &toml::Value) -> BTreeSet<String> {
    let mut names = table_names(manifest.get("dependencies"));
    names.extend(target_tables(manifest, "dependencies"));
    names
}

/// Every dependency table, including dev and build dependencies.
fn all_dependency_names(manifest: &toml::Value) -> BTreeSet<String> {
    let mut names = dependency_names(manifest);
    names.extend(table_names(manifest.get("dev-dependencies")));
    names.extend(table_names(manifest.get("build-dependencies")));
    names.extend(target_tables(manifest, "dev-dependencies"));
    names.extend(target_tables(manifest, "build-dependencies"));
    names
}

fn assert_only(crate_dir: &str, allowed: &[&str]) {
    let unexpected: Vec<String> = dependency_names(&manifest(crate_dir))
        .into_iter()
        .filter(|dependency| !allowed.contains(&dependency.as_str()))
        .collect();
    assert!(
        unexpected.is_empty(),
        "{crate_dir} gained dependencies outside its architectural boundary: {unexpected:?}"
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
        "{crate_dir} must not depend on {found:?}, even in tests"
    );
}

#[test]
fn domain_stays_pure() {
    // No serde, HTTP, runtime, UI, or database crates may enter the domain.
    assert_only("domain", &["chrono", "thiserror"]);
    assert_absent(
        "domain",
        &[
            "serde",
            "serde_json",
            "reqwest",
            "tokio",
            "cpui",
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
    );
    assert_absent(
        "application",
        &["rundrive-infrastructure", "rundrive-ui", "cpui", "rusqlite"],
    );
}

#[test]
fn infrastructure_never_depends_on_the_ui() {
    let dependencies = dependency_names(&manifest("infrastructure"));
    assert!(dependencies.contains("rundrive-application"));
    assert_absent("infrastructure", &["rundrive-ui", "cpui", "gpui"]);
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
    );
    assert_absent("app", &["gpui", "gpui-kit", "ksni", "cpui"]);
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
fn cpui_is_pinned_in_the_workspace_and_only_ui_depends_on_it() {
    let root = read_toml(&workspace_root().join("Cargo.toml"));
    let dependencies = root
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(toml::Value::as_table)
        .expect("workspace dependencies are declared");
    for forbidden in ["gpui", "gpui-kit", "ksni"] {
        assert!(
            !dependencies.contains_key(forbidden),
            "workspace must not declare {forbidden}"
        );
    }
    for name in ["cpui", "cpui-desktop", "cpui-test"] {
        let value = dependencies
            .get(name)
            .unwrap_or_else(|| panic!("{name} is declared in the workspace manifest"));
        let version = value
            .as_str()
            .or_else(|| value.get("version").and_then(toml::Value::as_str))
            .unwrap_or_else(|| panic!("{name} must declare an explicit workspace version"));
        assert_eq!(version, "0.4.3", "{name} must be pinned to CPUI 0.4.3");
    }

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
}

#[test]
fn no_gpui_or_gpui_kit_remains_in_any_manifest() {
    let manifests = all_manifests();
    assert!(!manifests.is_empty());
    for path in manifests {
        let parsed = read_toml(&path);
        let dependencies = all_dependency_names(&parsed);
        for forbidden in ["gpui", "gpui-kit", "ksni"] {
            assert!(
                !dependencies.contains(forbidden),
                "{} must not depend on {forbidden}, even in tests or target tables",
                path.display()
            );
        }
        if let Some(workspace_dependencies) = parsed
            .get("workspace")
            .and_then(|workspace| workspace.get("dependencies"))
        {
            let names = table_names(Some(workspace_dependencies));
            for forbidden in ["gpui", "gpui-kit", "ksni"] {
                assert!(
                    !names.contains(forbidden),
                    "{} workspace dependencies must not declare {forbidden}",
                    path.display()
                );
            }
        }
    }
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

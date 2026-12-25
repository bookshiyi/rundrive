use rundrive_infrastructure::config::AppPaths;

#[test]
fn paths_resolve_rundrive_directories() {
    let paths = AppPaths::discover().unwrap();
    assert!(paths.config_dir().ends_with("rundrive"));
    assert!(paths.data_dir().ends_with("rundrive"));
    assert!(paths.logs_dir().ends_with("logs"));
}

#[cfg(unix)]
#[test]
fn ensure_directories_creates_private_directories() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_roots(dir.path().join("config"), dir.path().join("data"));
    paths.ensure_directories().unwrap();
    for path in [paths.config_dir(), paths.data_dir(), paths.logs_dir()] {
        let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{} must be private", path.display());
    }
}

#[test]
fn test_roots_keep_logs_under_the_data_directory() {
    let paths = AppPaths::with_roots("/tmp/config".into(), "/tmp/data".into());
    assert_eq!(
        paths.config_file(),
        std::path::Path::new("/tmp/config/config.toml")
    );
    assert_eq!(
        paths.account_file(),
        std::path::Path::new("/tmp/data/account.json")
    );
    assert_eq!(paths.logs_dir(), std::path::Path::new("/tmp/data/logs"));
}

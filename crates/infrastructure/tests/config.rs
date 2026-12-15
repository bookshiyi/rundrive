use rundrive_infrastructure::config::AppPaths;

#[test]
fn paths_resolve_rundrive_directories() {
    let paths = AppPaths::discover().unwrap();
    assert!(paths.config_dir().ends_with("rundrive"));
    assert!(paths.data_dir().ends_with("rundrive"));
    assert!(paths.logs_dir().ends_with("logs"));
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

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rundrive_application::AppResult;
use rundrive_domain::AppError;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Writes `contents` to a unique sibling temp file, fsyncs it, and renames it
/// over `path`. Concurrent calls for the same path cannot share a temp file.
pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            AppError::Io(format!("could not create {}: {error}", parent.display()))
        })?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| AppError::Configuration("the target file has no name".to_string()))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_file_name(format!(
        ".{file_name}.{}.{sequence}.tmp",
        std::process::id()
    ));

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp)
        .map_err(|error| AppError::Io(format!("could not create {}: {error}", temp.display())))?;

    let result = (|| -> std::io::Result<()> {
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();

    if let Err(error) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(AppError::Io(format!(
            "could not replace {}: {error}",
            path.display()
        )));
    }
    if let Some(parent) = parent
        && let Err(error) = std::fs::File::open(parent).and_then(|dir| dir.sync_all())
    {
        tracing::warn!(
            parent = %parent.display(),
            error = %error,
            "could not fsync the directory after replacing a file"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_atomic_writes_leave_one_complete_file_and_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("settings.toml");
        let mut handles = Vec::new();
        for index in 0..8u8 {
            let target = target.clone();
            handles.push(std::thread::spawn(move || {
                write_atomic(&target, &[index; 32])
            }));
        }
        for handle in handles {
            handle.join().unwrap().unwrap();
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let bytes = std::fs::read(&target).unwrap();
        assert_eq!(bytes.len(), 32);
        assert!(bytes.iter().all(|byte| *byte == bytes[0]));
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }
}

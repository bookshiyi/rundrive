pub mod atomic;
pub mod contained;
pub mod partial;
mod staged;

use std::path::Path;

use rundrive_application::AppResult;
use rundrive_domain::AppError;

/// Resolves `path` beneath `root`, returning `.` for the root itself.
pub(crate) fn relative_path<'a>(root: &Path, path: &'a Path) -> AppResult<&'a Path> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| AppError::Protocol("a sync path escaped the local root".to_string()))?;
    Ok(if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    })
}

/// Creates `path` (and missing parents) with private `0700` permissions on Unix.
///
/// `DirBuilderExt::mode` avoids a permission window for newly created
/// directories; the explicit chmod also hardens a pre-existing directory.
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

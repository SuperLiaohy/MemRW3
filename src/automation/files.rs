//! File arguments are absolute paths on the host running MemRW3.
//! No working directory, project selection or implicit output directories.
use super::Result;
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read},
    path::{Component, Path},
};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Firmware,
    Csv,
}

impl Kind {
    pub(super) fn validate(self, value: &str) -> Result<&Path> {
        let path = Path::new(value);
        if !path.is_absolute()
            || value.chars().any(char::is_control)
            || value.ends_with(std::path::is_separator)
            || value.ends_with('.')
            || path.components().any(|c| c == Component::ParentDir)
        {
            return Err("invalid_absolute_path");
        }
        #[cfg(windows)]
        validate_windows_path(path)?;
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        let valid = match self {
            Self::Firmware => ext.eq_ignore_ascii_case("elf") || ext.eq_ignore_ascii_case("axf"),
            Self::Csv => ext.eq_ignore_ascii_case("csv"),
        };
        if !valid {
            return Err("invalid_file_type");
        }
        Ok(path)
    }

    pub(super) fn read(self, value: &str) -> Result<Vec<u8>> {
        let path = self.validate(value)?;
        let (limit, unavailable, oversized) = match self {
            Self::Firmware => (
                64 * 1024 * 1024,
                "artifact_unavailable",
                "artifact_too_large",
            ),
            Self::Csv => (32 * 1024 * 1024, "csv_unavailable", "csv_too_large"),
        };
        // Avoid opening a named pipe or device. Recheck the opened handle too.
        if !fs::symlink_metadata(path)
            .map_err(|_| unavailable)?
            .is_file()
        {
            return Err("not_regular_file");
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(path).map_err(|_| unavailable)?;
        let meta = file.metadata().map_err(|_| unavailable)?;
        if !meta.is_file() {
            return Err("not_regular_file");
        }
        if meta.len() > limit {
            return Err(oversized);
        }
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unavailable)?;
        if bytes.len() as u64 > limit {
            return Err(oversized);
        }
        Ok(bytes)
    }
}

pub(super) fn create_csv(value: &str) -> Result<File> {
    let path = Kind::Csv.validate(value)?;
    // One exclusive open, including when another caller races us or the name is a link.
    File::create_new(path).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => "file_exists",
        ErrorKind::NotFound => "output_directory_not_found",
        ErrorKind::PermissionDenied => "output_permission_denied",
        _ => "csv_unavailable",
    })
}

#[cfg(windows)]
fn validate_windows_path(path: &Path) -> Result<()> {
    use std::path::Prefix;
    let mut components = path.components();
    // Plain drive paths only. Exclude UNC, device namespaces and NTFS streams.
    if !matches!(components.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return Err("invalid_absolute_path");
    }
    for component in components {
        let Component::Normal(part) = component else {
            continue;
        };
        let name = part.to_str().ok_or("invalid_absolute_path")?;
        let stem = name
            .split('.')
            .next()
            .unwrap()
            .trim_end()
            .to_ascii_uppercase();
        if name.ends_with(['.', ' '])
            || name.contains([':', '*', '?', '"', '<', '>', '|'])
            || matches!(
                stem.as_str(),
                "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
            )
            || ["COM", "LPT"].iter().any(|p| {
                stem.strip_prefix(p).is_some_and(|n| {
                    matches!(n, "¹" | "²" | "³")
                        || (n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
                })
            })
        {
            return Err("invalid_absolute_path");
        }
    }
    Ok(())
}

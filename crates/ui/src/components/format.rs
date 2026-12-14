//! Pure presentation helpers: human-readable sizes, dates, and file-kind
//! mapping. Keeping these free of GPUI makes them unit-testable.

use chrono::{DateTime, Local, Utc};
use rundrive_domain::DriveItem;

/// Human-readable byte count, e.g. `900 B`, `1.5 KiB`, `10.5 GiB`.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit - 1])
}

/// Local-time timestamp for the "Modified" column.
pub fn format_modified(mtime: DateTime<Utc>) -> String {
    let local: DateTime<Local> = mtime.into();
    local.format("%Y-%m-%d %H:%M").to_string()
}

/// Local-time timestamp used for rate-limit messages.
pub fn format_local_time(time: DateTime<Utc>) -> String {
    let local: DateTime<Local> = time.into();
    local.format("%H:%M:%S").to_string()
}

/// The kind of row the table draws; maps to an icon in the view layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Folder,
    File,
}

pub fn file_kind(item: &DriveItem) -> FileKind {
    if item.is_folder() {
        FileKind::Folder
    } else {
        FileKind::File
    }
}

/// Size column text: folders have no meaningful byte size.
pub fn size_label(item: &DriveItem) -> String {
    if item.is_folder() {
        "—".to_string()
    } else {
        format_bytes(item.size())
    }
}

/// Direction glyph for a transfer row.
pub fn direction_label(upload: bool) -> &'static str {
    if upload { "↑ Upload" } else { "↓ Download" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use rundrive_domain::{DriveItem, ItemId, ItemName};

    fn time() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap()
    }

    #[test]
    fn bytes_below_one_kib_are_shown_verbatim() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(900), "900 B");
        assert_eq!(format_bytes(1023), "1023 B");
    }

    #[test]
    fn larger_sizes_use_binary_units() {
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GiB");
        assert_eq!(
            format_bytes(1024 * 1024 * 1024 * 1024 * 2),
            "2.0 TiB",
            "very large quotas must not overflow into nonsense"
        );
    }

    #[test]
    fn folders_have_no_size_and_files_do() {
        let folder = DriveItem::folder(
            ItemId::new("f1").unwrap(),
            None,
            ItemName::new("Documents").unwrap(),
            time(),
        );
        let file = DriveItem::file(
            ItemId::new("i1").unwrap(),
            None,
            ItemName::new("a.txt").unwrap(),
            2048,
            time(),
        );
        assert_eq!(size_label(&folder), "—");
        assert_eq!(size_label(&file), "2.0 KiB");
        assert_eq!(file_kind(&folder), FileKind::Folder);
        assert_eq!(file_kind(&file), FileKind::File);
    }

    #[test]
    fn modified_dates_are_human_readable() {
        let text = format_modified(time());
        assert_eq!(text.len(), "2026-01-02 03:04".len());
        assert_eq!(text, format_modified(time()));
    }

    #[test]
    fn direction_labels_are_readable() {
        assert_eq!(direction_label(true), "↑ Upload");
        assert_eq!(direction_label(false), "↓ Download");
    }
}

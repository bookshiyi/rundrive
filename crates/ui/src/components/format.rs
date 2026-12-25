//! Pure presentation helpers: human-readable sizes, dates, and file-kind
//! mapping. Keeping these free of CPUI types makes them unit-testable.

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

/// Size column text: folders have no meaningful byte size.
pub fn size_label(item: &DriveItem) -> String {
    if item.is_folder() {
        "—".to_string()
    } else {
        format_bytes(item.size())
    }
}

/// Direction glyph for a transfer row.
pub fn direction_label(direction: rundrive_domain::TransferDirection) -> &'static str {
    match direction {
        rundrive_domain::TransferDirection::Upload => "↑ Upload",
        rundrive_domain::TransferDirection::Download => "↓ Download",
    }
}

/// Human-readable transfer speed, e.g. `0 B/s`, `1.5 MiB/s`.
pub fn format_speed(bytes_per_sec: u64) -> String {
    if bytes_per_sec == 0 {
        "0 B/s".to_string()
    } else {
        format!("{}/s", format_bytes(bytes_per_sec))
    }
}

/// Progress percentage with one decimal below 10% so slow starts are visible
/// instead of showing `0%` until the first whole percent completes. Incomplete
/// progress never rounds up to `100%`.
pub fn format_progress_percent(fraction: f64) -> String {
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction >= 1.0 {
        return "100%".to_string();
    }
    if fraction <= 0.0 {
        return "0%".to_string();
    }
    let percent = fraction * 100.0;
    if percent < 10.0 {
        let tenths = (percent * 10.0).floor() / 10.0;
        if tenths == 0.0 {
            "<0.1%".to_string()
        } else {
            format!("{tenths:.1}%")
        }
    } else if percent >= 99.0 {
        let tenths = (percent * 10.0).floor() / 10.0;
        format!("{tenths:.1}%")
    } else {
        format!("{:.0}%", percent.floor())
    }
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
            ItemName::new("Documents").unwrap(),
            time(),
        );
        let file = DriveItem::file(
            ItemId::new("i1").unwrap(),
            ItemName::new("a.txt").unwrap(),
            2048,
            time(),
        );
        assert_eq!(size_label(&folder), "—");
        assert_eq!(size_label(&file), "2.0 KiB");
    }

    #[test]
    fn modified_dates_are_human_readable() {
        let text = format_modified(time());
        assert_eq!(text.len(), "2026-01-02 03:04".len());
        assert_eq!(text, format_modified(time()));
    }

    #[test]
    fn direction_labels_are_readable() {
        use rundrive_domain::TransferDirection;
        assert_eq!(direction_label(TransferDirection::Upload), "↑ Upload");
        assert_eq!(direction_label(TransferDirection::Download), "↓ Download");
    }

    #[test]
    fn speeds_are_human_readable() {
        assert_eq!(format_speed(0), "0 B/s");
        assert_eq!(format_speed(1024), "1.0 KiB/s");
        assert_eq!(format_speed(3 * 1024 * 1024), "3.0 MiB/s");
    }

    #[test]
    fn small_progress_percentages_keep_one_decimal() {
        assert_eq!(format_progress_percent(0.0), "0%");
        assert_eq!(format_progress_percent(0.0004), "<0.1%");
        assert_eq!(format_progress_percent(0.001), "0.1%");
        assert_eq!(format_progress_percent(0.25), "25%");
        assert_eq!(format_progress_percent(0.995), "99.5%");
        assert_eq!(format_progress_percent(0.999), "99.9%");
        assert_eq!(format_progress_percent(1.0), "100%");
    }
}

//! CPUI table for the current folder listing.
//!
//! The table owns no rows of its own: [`crate::state::BrowserState`] holds the
//! items, selection, and pagination, and the view derives visible rows and
//! selection each frame.

use cpui::{Align, IconName, TableColumn, TableResponse, Ui};
use rundrive_domain::{DriveItem, ItemId};

use crate::components::format::{format_modified, size_label};

pub const COLUMN_NAME: usize = 0;
pub const COLUMN_SIZE: usize = 1;
pub const COLUMN_MODIFIED: usize = 2;
pub const COLUMN_COUNT: usize = 3;

/// Maps the selected item id to its row in the visible (filtered) list.
pub fn selected_row_index(visible: &[DriveItem], selected_id: Option<&ItemId>) -> Option<usize> {
    let selected = selected_id?;
    visible.iter().position(|item| item.id() == selected)
}

/// Maps a visible row index back to its item id.
pub fn row_item_id(visible: &[DriveItem], row: usize) -> Option<&ItemId> {
    visible.get(row).map(|item| item.id())
}

/// Draws the file table for `items` and binds a single selection.
///
/// The caller maps a changed selection or an activation back to the visible
/// item id; the table itself is pure presentation.
pub fn files_table(
    ui: &mut Ui<'_>,
    items: &[DriveItem],
    selected_row: &mut Option<usize>,
) -> TableResponse {
    let columns = [
        TableColumn::new("Name").w_fill(),
        TableColumn::new("Size").w(110.0).align(Align::End),
        TableColumn::new("Modified").w(170.0),
    ];
    ui.table(&columns, items.len())
        .selected(selected_row)
        .h_fill()
        .show(|row, row_ix| {
            let Some(item) = items.get(row_ix) else {
                row.text("");
                row.text("");
                row.text("");
                return;
            };
            row.cell(|ui| {
                ui.row().gap(8.0).items_center().w_fill().children(|ui| {
                    ui.icon(kind_icon(item.is_folder())).size(14.0);
                    ui.text(item.name().to_string()).truncate();
                });
            });
            row.text(size_label(item)).muted();
            row.text(format_modified(item.mtime())).muted();
        })
}

fn kind_icon(is_folder: bool) -> IconName {
    if is_folder {
        IconName::Folder
    } else {
        IconName::FileText
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn items() -> Vec<DriveItem> {
        vec![
            DriveItem::folder(
                ItemId::new("f1").unwrap(),
                rundrive_domain::ItemName::new("Documents").unwrap(),
                Utc::now(),
            ),
            DriveItem::file(
                ItemId::new("i1").unwrap(),
                rundrive_domain::ItemName::new("report.pdf").unwrap(),
                10,
                Utc::now(),
            ),
        ]
    }

    #[test]
    fn selection_maps_between_visible_rows_and_item_ids() {
        let items = items();
        assert_eq!(
            selected_row_index(&items, Some(&ItemId::new("i1").unwrap())),
            Some(1)
        );
        assert_eq!(
            selected_row_index(&items, Some(&ItemId::new("missing").unwrap())),
            None
        );
        assert_eq!(selected_row_index(&items, None), None);
        assert_eq!(row_item_id(&items, 0).map(|id| id.as_str()), Some("f1"));
        assert_eq!(row_item_id(&items, 2), None);
    }
}

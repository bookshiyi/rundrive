//! `DataTable` delegate for the current folder listing.
//!
//! The delegate owns only the rows it draws. Navigation, selection, and
//! pagination live in [`crate::state::BrowserState`]; the table reports row
//! events back to the view through `TableEvent`.

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle},
    h_flex,
    label::Label,
    table::{Column, TableDelegate, TableState},
};
use gpui_kit::{AnyElement, App, Context, IntoElement, ParentElement, Styled, Window, div, px};
use rundrive_domain::DriveItem;

use crate::components::format::{FileKind, file_kind, format_modified, size_label};

pub const COLUMN_NAME: usize = 0;
pub const COLUMN_SIZE: usize = 1;
pub const COLUMN_MODIFIED: usize = 2;
pub const COLUMN_COUNT: usize = 3;

#[derive(Default)]
pub struct FilesTableDelegate {
    items: Vec<DriveItem>,
    loading: bool,
    empty_hint: Option<String>,
}

impl FilesTableDelegate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the rows the table draws.
    pub fn set_items(&mut self, items: Vec<DriveItem>) {
        self.items = items;
    }

    pub fn set_loading(&mut self, loading: bool) {
        self.loading = loading;
    }

    pub fn set_empty_hint(&mut self, hint: Option<String>) {
        self.empty_hint = hint;
    }

    pub fn items(&self) -> &[DriveItem] {
        &self.items
    }

    pub fn item_at(&self, row: usize) -> Option<&DriveItem> {
        self.items.get(row)
    }
}

impl TableDelegate for FilesTableDelegate {
    fn columns_count(&self, _: &App) -> usize {
        COLUMN_COUNT
    }

    fn rows_count(&self, _: &App) -> usize {
        self.items.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        match col_ix {
            COLUMN_SIZE => Column::new("size", "Size").text_right().width(px(110.)),
            COLUMN_MODIFIED => Column::new("modified", "Modified").width(px(170.)),
            _ => Column::new("name", "Name").width(px(420.)),
        }
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(item) = self.items.get(row_ix) else {
            return div().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        match col_ix {
            COLUMN_SIZE => div()
                .w_full()
                .text_right()
                .text_color(muted)
                .child(size_label(item))
                .into_any_element(),
            COLUMN_MODIFIED => div()
                .w_full()
                .text_color(muted)
                .child(format_modified(item.mtime()))
                .into_any_element(),
            _ => h_flex()
                .gap_2()
                .items_center()
                .min_w_0()
                .child(kind_icon(file_kind(item)))
                .child(div().min_w_0().truncate().child(item.name().to_string()))
                .into_any_element(),
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<gpui_kit::SharedString> {
        let item = self.items.get(row_ix)?;
        let text = match col_ix {
            COLUMN_SIZE => size_label(item),
            COLUMN_MODIFIED => format_modified(item.mtime()),
            _ => item.name().to_string(),
        };
        Some(text.into())
    }

    fn loading(&self, _: &App) -> bool {
        self.loading
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let description = self
            .empty_hint
            .clone()
            .unwrap_or_else(|| "This folder is empty.".to_string());
        let muted = cx.theme().muted_foreground;
        Empty::new()
            .header(
                EmptyHeader::new()
                    .media(
                        EmptyMedia::new()
                            .with_variant(gpui_kit::component::empty::EmptyMediaVariant::Icon)
                            .child(Icon::new(IconName::FolderOpen).size_5()),
                    )
                    .title(EmptyTitle::new().child(Label::new("Nothing here yet")))
                    .description(EmptyDescription::new().child(Label::new(description))),
            )
            .text_color(muted)
            .into_any_element()
    }
}

fn kind_icon(kind: FileKind) -> AnyElement {
    match kind {
        FileKind::Folder => Icon::new(IconName::FolderClosed).small().into_any_element(),
        FileKind::File => Icon::new(IconName::FileText).small().into_any_element(),
    }
}

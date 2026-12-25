use super::*;
use cpui::FileDialogOutcome;

/// The result of the save-download file dialog once CPUI delivers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SaveDialogResult {
    Chosen(PathBuf),
    Cancelled,
    Unavailable,
}

impl SaveDialogResult {
    pub(crate) fn from_outcome(outcome: FileDialogOutcome<'_>) -> Self {
        match outcome {
            FileDialogOutcome::Chosen(paths) => match paths.first() {
                Some(path) => Self::Chosen(path.clone()),
                None => Self::Cancelled,
            },
            FileDialogOutcome::Cancelled => Self::Cancelled,
            FileDialogOutcome::Unavailable => Self::Unavailable,
            // A future non-exhaustive CPUI outcome is an unknown dialog failure,
            // not a user cancellation; report it instead of swallowing it.
            _ => Self::Unavailable,
        }
    }
}

/// The result of the upload file picker once CPUI delivers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UploadDialogResult {
    Chosen(Vec<PathBuf>),
    Cancelled,
    Unavailable,
}

impl UploadDialogResult {
    pub(crate) fn from_outcome(outcome: FileDialogOutcome<'_>) -> Self {
        match outcome {
            FileDialogOutcome::Chosen(paths) => Self::Chosen(paths.to_vec()),
            FileDialogOutcome::Cancelled => Self::Cancelled,
            FileDialogOutcome::Unavailable => Self::Unavailable,
            _ => Self::Unavailable,
        }
    }
}

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Download / upload / new folder
    // -----------------------------------------------------------------------

    fn file_dialog_busy(&self) -> bool {
        self.pending_download.is_some()
            || self.pending_upload_parent.is_some()
            || self.pending_file_request.is_some()
    }

    pub(crate) fn download_selected(&mut self) {
        let Some(item) = self.state.browser().selected_visible_item().cloned() else {
            return;
        };
        if item.is_folder() {
            return;
        }
        self.prompt_download(item);
    }

    pub(crate) fn prompt_download(&mut self, item: DriveItem) {
        // The save picker is UI-only; headless tests (and a window without a
        // backend) can request it, while queueing still requires a backend.
        if self.file_dialog_busy() {
            return;
        }
        let suggested = item.name().to_string();
        let dialog = FileDialog::save_file()
            .directory(self.environment.download_dir.clone())
            .file_name(suggested);
        self.pending_download = Some(item);
        self.pending_file_request = Some(FileDialogRequest {
            key: DOWNLOAD_DIALOG_KEY,
            dialog,
        });
    }

    pub(crate) fn finish_download_prompt(&mut self, item: DriveItem, result: SaveDialogResult) {
        if !self.state.is_signed_in() {
            return;
        }
        match result {
            SaveDialogResult::Chosen(path) => self.enqueue_download(item, path),
            SaveDialogResult::Cancelled => {}
            SaveDialogResult::Unavailable => self.report_failure(
                "The save dialog failed: the system file dialog is unavailable.".to_string(),
            ),
        }
    }

    pub(crate) fn enqueue_download(&mut self, item: DriveItem, path: PathBuf) {
        if !self.can_use_transfer_backend() {
            return;
        }
        if !self.state.browser().has_drive() {
            return;
        }
        let destination = match LocalPath::new(path) {
            Ok(path) => path,
            Err(error) => {
                self.report_failure(error.to_string());
                return;
            }
        };
        let name = match ItemName::new(item.name()) {
            Ok(name) => name,
            Err(error) => {
                self.report_failure(error.to_string());
                return;
            }
        };
        // Two transfers must not race the same final destination. The queue is
        // authoritative, so the check also covers transfers from a window that
        // was closed and reopened.
        if self.has_active_download_in_queue(&destination) {
            self.queue_toast(
                "Already downloading",
                "A download to this file is already queued or running. Wait for it to finish or choose another destination.",
                ToastTone::Warning,
            );
            return;
        }
        let Some(transfer_id) = self.next_transfer_id_for("download") else {
            return;
        };
        let request = DownloadRequest {
            item_id: item.id().clone(),
            name,
            size: item.size(),
            destination,
            transfer_id,
            cancel: CancelToken::new(),
        };
        self.enqueue_download_request(request);
        self.queue_toast(
            "Download queued",
            format!("Downloading {}.", item.name()),
            ToastTone::Success,
        );
    }

    pub(crate) fn prompt_upload(&mut self) {
        if self.file_dialog_busy() {
            return;
        }
        let Some(parent_id) = self.state.browser().upload_parent_id().cloned() else {
            return;
        };
        self.pending_upload_parent = Some(parent_id);
        self.pending_file_request = Some(FileDialogRequest {
            key: UPLOAD_DIALOG_KEY,
            dialog: FileDialog::open_files().title("Upload to OneDrive"),
        });
    }

    pub(crate) fn finish_upload_prompt(&mut self, parent_id: ItemId, result: UploadDialogResult) {
        if !self.state.is_signed_in() {
            return;
        }
        match result {
            UploadDialogResult::Chosen(paths) if !paths.is_empty() => {
                self.enqueue_uploads(paths, parent_id);
            }
            UploadDialogResult::Chosen(_) | UploadDialogResult::Cancelled => {}
            UploadDialogResult::Unavailable => self.report_failure(
                "The file picker failed: the system file dialog is unavailable.".to_string(),
            ),
        }
    }

    pub(crate) fn enqueue_uploads(&mut self, paths: Vec<PathBuf>, parent_id: ItemId) {
        if !self.can_use_transfer_backend() {
            return;
        }
        if !self.state.browser().has_drive() {
            return;
        }
        let plan = plan_uploads(paths);
        let queued = plan.uploads.len();
        for upload in plan.uploads {
            let Some(transfer_id) = self.next_transfer_id_for("upload") else {
                return;
            };
            let request = UploadRequest {
                parent_id: parent_id.clone(),
                name: upload.name,
                source: upload.source,
                transfer_id,
                cancel: CancelToken::new(),
            };
            self.enqueue_upload_request(request);
        }
        for name in &plan.invalid {
            tracing::warn!(name = %name, "skipped an upload with an invalid name");
        }
        match (queued, plan.invalid.len()) {
            (0, 0) => {}
            (0, count) => self.queue_toast(
                "Nothing uploaded",
                format!("{count} file(s) were skipped: the name is not valid in OneDrive."),
                ToastTone::Warning,
            ),
            (queued, 0) => self.queue_toast(
                "Upload",
                format!("{queued} upload(s) queued."),
                ToastTone::Success,
            ),
            (queued, count) => self.queue_toast(
                "Upload",
                format!("{queued} upload(s) queued, {count} skipped (invalid name)."),
                ToastTone::Warning,
            ),
        }
    }

    pub(crate) fn open_new_folder_dialog(&mut self, ui: &mut Ui<'_>) {
        if !self.state.is_signed_in() || self.state.browser().upload_parent_id().is_none() {
            return;
        }
        self.new_folder_name.clear();
        ui.open_dialog("new-folder");
    }

    pub(crate) fn create_folder(&mut self, raw_name: String) {
        let Some(parent_id) = self.state.browser().upload_parent_id().cloned() else {
            return;
        };
        let name = match upload_item_name(&raw_name) {
            Ok(name) => name,
            Err(error) => {
                self.report_failure(format!("Invalid folder name: {error}"));
                return;
            }
        };
        if !self.can_use_transfer_backend() {
            return;
        }
        self.search_text.clear();
        self.state
            .apply(UiAction::Browser(BrowserAction::SearchChanged(
                String::new(),
            )));
        let generation = self.state.browser().next_generation();
        self.state
            .apply(UiAction::Browser(BrowserAction::RefreshStarted {
                generation,
            }));
        self.wake();
        if let Some(services) = self.services() {
            self.spawn_actions(async move {
                if let Err(error) = services
                    .create_folder(parent_id.clone(), name.clone())
                    .await
                {
                    return vec![UiAction::Browser(BrowserAction::LoadFailed {
                        generation,
                        message: format!("Could not create {}: {error}", name.as_str()),
                    })];
                }
                match services.refresh_folder(Some(parent_id)).await {
                    Ok(page) => {
                        let next_page = page.next_page_token().cloned();
                        vec![UiAction::Browser(BrowserAction::LoadSucceeded {
                            generation,
                            items: page.into_items(),
                            next_page,
                        })]
                    }
                    Err(error) => vec![UiAction::Browser(BrowserAction::LoadFailed {
                        generation,
                        message: error.to_string(),
                    })],
                }
            });
        } else {
            #[cfg(test)]
            if let Some(seam) = &mut self.test_backend {
                seam.created_folders.push((parent_id, name));
            }
            #[cfg(not(test))]
            {
                let _ = (parent_id, name);
            }
        }
    }
}

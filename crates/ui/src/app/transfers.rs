use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Download / upload / new folder
    // -----------------------------------------------------------------------

    pub(crate) fn download_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.state.browser().selected_item().cloned() else {
            return;
        };
        if item.is_folder() {
            return;
        }
        self.prompt_download(item, window, cx);
    }

    pub(super) fn prompt_download(
        &mut self,
        item: DriveItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.services.is_none() {
            return;
        }
        let directory = self.environment.download_dir.clone();
        let suggested = item.name().to_string();
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(error) => {
                    tracing::warn!(%error, "save dialog channel closed");
                    return;
                }
            };
            let result = result.map_err(|error| error.to_string());
            this.update_in(cx, |this, window, cx| {
                this.finish_download_prompt(item, result, window, cx);
            })
            .unwrap_or_else(|_| tracing::debug!("window closed before the save dialog finished"));
        })
        .detach();
    }

    pub(super) fn finish_download_prompt(
        &mut self,
        item: DriveItem,
        result: Result<Option<PathBuf>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(Some(path)) => self.enqueue_download(item, path, window, cx),
            Ok(None) => {}
            Err(error) => {
                self.report_failure(format!("The save dialog failed: {error}"), window, cx)
            }
        }
    }

    pub(super) fn enqueue_download(
        &mut self,
        item: DriveItem,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(drive_id) = self.state.browser().drive_id().cloned() else {
            return;
        };
        let destination = match LocalPath::new(path) {
            Ok(path) => path,
            Err(error) => {
                self.report_failure(error.to_string(), window, cx);
                return;
            }
        };
        let name = match ItemName::new(item.name()) {
            Ok(name) => name,
            Err(error) => {
                self.report_failure(error.to_string(), window, cx);
                return;
            }
        };
        let transfer_id = services.next_transfer_id("download");
        // Two transfers would stream into the same `.partial` file. The backend
        // also makes that path unique per transfer id, but the UI still refuses
        // an identical destination while one is queued or running.
        if !self
            .pending_downloads
            .reserve(&destination, transfer_id.clone())
        {
            window.push_notification(
                Notification::warning(
                    "A download to this file is already queued or running. Wait for it to finish or choose another destination.",
                )
                .title("Already downloading"),
                cx,
            );
            return;
        }
        let request = DownloadRequest {
            drive_id,
            item_id: item.id().clone(),
            name,
            size: item.size(),
            destination,
            transfer_id,
            cancel: CancelToken::new(),
        };
        services.enqueue_download(request);
        window.push_notification(
            Notification::success(format!("Downloading {}.", item.name())).title("Download queued"),
            cx,
        );
    }

    pub(crate) fn prompt_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.services.is_none() {
            return;
        }
        let Some(parent_id) = self.state.browser().upload_parent_id().cloned() else {
            return;
        };
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Upload to OneDrive".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(error) => {
                    tracing::warn!(%error, "file picker channel closed");
                    return;
                }
            };
            this.update_in(cx, |this, window, cx| match result {
                Ok(Some(paths)) if !paths.is_empty() => {
                    this.enqueue_uploads(paths, parent_id, window, cx)
                }
                Ok(_) => {}
                Err(error) => {
                    this.report_failure(format!("The file picker failed: {error}"), window, cx)
                }
            })
            .unwrap_or_else(|_| tracing::debug!("window closed before the file picker finished"));
        })
        .detach();
    }

    pub(super) fn enqueue_uploads(
        &mut self,
        paths: Vec<PathBuf>,
        parent_id: ItemId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(drive_id) = self.state.browser().drive_id().cloned() else {
            return;
        };
        let plan = plan_uploads(paths);
        let queued = plan.uploads.len();
        for upload in plan.uploads {
            services.enqueue_upload(UploadRequest {
                drive_id: drive_id.clone(),
                parent_id: parent_id.clone(),
                name: upload.name,
                source: upload.source,
                transfer_id: services.next_transfer_id("upload"),
                cancel: CancelToken::new(),
            });
        }
        for name in &plan.invalid {
            tracing::warn!(name = %name, "skipped an upload with an invalid name");
        }
        match (queued, plan.invalid.len()) {
            (0, 0) => {}
            (0, count) => window.push_notification(
                Notification::warning(format!(
                    "{count} file(s) were skipped: the name is not valid in OneDrive."
                ))
                .title("Nothing uploaded"),
                cx,
            ),
            (queued, 0) => window.push_notification(
                Notification::success(format!("{queued} upload(s) queued.")).title("Upload"),
                cx,
            ),
            (queued, count) => window.push_notification(
                Notification::warning(format!(
                    "{queued} upload(s) queued, {count} skipped (invalid name)."
                ))
                .title("Upload"),
                cx,
            ),
        }
    }

    pub(crate) fn open_new_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() || self.state.browser().upload_parent_id().is_none() {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Folder name")
                .clean_on_escape()
                .submit_on_enter(true)
        });
        self.folder_input = Some(input.clone());
        let entity = cx.entity();
        let initial_focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            let app = entity.clone();
            let input = input.clone();
            let input_for_ok = input.clone();
            if initial_focus.replace(false) {
                let handle = input.read(cx).focus_handle(cx);
                handle.focus(window, cx);
            }
            dialog
                .title("New folder")
                .child(Label::new("Create a folder in the current folder."))
                .child(Input::new(&input))
                .footer(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("new-folder-cancel")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("new-folder-create")
                                .primary()
                                .label("Create")
                                .on_click(move |_, window, cx| {
                                    let value = input_for_ok.read(cx).value().to_string();
                                    window.close_dialog(cx);
                                    app.update(cx, |app, cx| {
                                        app.create_folder(value, window, cx);
                                    });
                                }),
                        ),
                )
        });
    }

    pub(super) fn create_folder(
        &mut self,
        raw_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(drive_id) = self.state.browser().drive_id().cloned() else {
            return;
        };
        let Some(parent_id) = self.state.browser().upload_parent_id().cloned() else {
            return;
        };
        let name = match upload_item_name(&raw_name) {
            Ok(name) => name,
            Err(error) => {
                self.report_failure(format!("Invalid folder name: {error}"), window, cx);
                return;
            }
        };
        self.folder_input = None;
        if let Some(search) = self.search_input.clone() {
            search.update(cx, |search, cx| search.set_value("", window, cx));
        }
        let generation = self.state.browser().next_generation();
        self.state
            .apply(UiAction::Browser(BrowserAction::RefreshStarted {
                generation,
            }));
        self.sync_table(cx);
        self.spawn_actions(cx, async move {
            if let Err(error) = services
                .create_folder(drive_id.clone(), parent_id.clone(), name.clone())
                .await
            {
                return vec![UiAction::Browser(BrowserAction::LoadFailed {
                    generation,
                    message: format!("Could not create {}: {error}", name.as_str()),
                })];
            }
            match services.refresh_folder(drive_id, Some(parent_id)).await {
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
    }
}

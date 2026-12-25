use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Browser
    // -----------------------------------------------------------------------

    pub(crate) fn toggle_sidebar(&mut self) {
        self.state.apply(UiAction::ToggleSidebar);
        self.wake();
    }

    pub(crate) fn dismiss_message(&mut self) {
        self.state.apply(UiAction::DismissMessage);
        self.wake();
    }

    pub(crate) fn show_screen(&mut self, screen: Screen) {
        self.state.apply(UiAction::ShowScreen(screen));
        if screen == Screen::Transfers {
            // Re-read the authoritative queue in case events were missed.
            self.refresh_queue();
        }
        self.wake();
    }

    pub(super) fn load_first_page(&mut self, refresh: bool) {
        if !self.state.browser().has_drive() {
            return;
        }
        let Some(services) = self.services() else {
            #[cfg(test)]
            if let Some(seam) = &mut self.test_backend {
                seam.folder_refreshes += 1;
            }
            return;
        };
        let folder_id = self.state.browser().current_folder_id().cloned();
        let generation = self.state.browser().next_generation();
        self.state.apply(UiAction::Browser(if refresh {
            BrowserAction::RefreshStarted { generation }
        } else {
            BrowserAction::LoadStarted { generation }
        }));
        self.wake();
        self.spawn_actions(async move {
            let result = if refresh {
                services.refresh_folder(folder_id).await
            } else {
                services
                    .list_folder(ListChildrenRequest {
                        folder_id,
                        page: None,
                    })
                    .await
            };
            match result {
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

    pub(crate) fn load_folder(&mut self) {
        self.load_first_page(false);
    }

    pub(crate) fn refresh(&mut self) {
        self.load_first_page(true);
    }

    pub(crate) fn retry_load(&mut self) {
        if !self.state.browser().has_drive() {
            self.reload_drive();
        } else if self.state.browser().items().is_empty() {
            self.load_first_page(false);
        } else {
            self.load_first_page(true);
        }
    }

    /// Retries only the failed next-page request, keeping the pages already
    /// appended to the current folder.
    pub(crate) fn retry_load_more(&mut self) {
        self.load_more();
    }

    pub(super) fn reload_drive(&mut self) {
        let Some(services) = self.services() else {
            return;
        };
        let Some(account_id) = self.state.account().map(|account| account.id().clone()) else {
            return;
        };
        let session_id = self.state.session_id();
        self.spawn_actions(async move {
            match services.load_drive().await {
                Ok(drive) => vec![UiAction::DriveLoaded {
                    session_id,
                    account_id,
                    drive,
                }],
                Err(error) => vec![UiAction::DriveLoadFailed {
                    session_id,
                    account_id,
                    message: error.to_string(),
                }],
            }
        });
    }

    pub(crate) fn load_more(&mut self) {
        let Some(services) = self.services() else {
            return;
        };
        if !self.state.browser().has_drive() {
            return;
        }
        let folder_id = self.state.browser().current_folder_id().cloned();
        let Some(page) = self.state.browser().next_page().cloned() else {
            return;
        };
        if self.state.browser().is_loading_more() {
            return;
        }
        let generation = self.state.browser().generation();
        self.state
            .apply(UiAction::Browser(BrowserAction::MoreStarted { generation }));
        self.wake();
        self.spawn_actions(async move {
            match services
                .list_folder(ListChildrenRequest {
                    folder_id,
                    page: Some(page),
                })
                .await
            {
                Ok(page) => {
                    let next_page = page.next_page_token().cloned();
                    vec![UiAction::Browser(BrowserAction::MoreSucceeded {
                        generation,
                        items: page.into_items(),
                        next_page,
                    })]
                }
                Err(error) => vec![UiAction::Browser(BrowserAction::MoreFailed {
                    generation,
                    message: error.to_string(),
                })],
            }
        });
    }

    pub(crate) fn navigate_root(&mut self) {
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateRoot));
        self.after_navigation();
    }

    pub(crate) fn navigate_up(&mut self) {
        if !self.state.browser().can_go_up() {
            return;
        }
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateUp));
        self.after_navigation();
    }

    pub(crate) fn navigate_into(&mut self, id: ItemId, name: String) {
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateInto { id, name }));
        self.after_navigation();
    }

    pub(crate) fn navigate_to(&mut self, index: usize) {
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateTo(index)));
        self.after_navigation();
    }

    pub(super) fn after_navigation(&mut self) {
        self.search_text.clear();
        self.state
            .apply(UiAction::Browser(BrowserAction::SearchChanged(
                String::new(),
            )));
        self.load_folder();
        self.wake();
    }

    pub(crate) fn search_changed(&mut self, value: String) {
        self.state
            .apply(UiAction::Browser(BrowserAction::SearchChanged(value)));
        self.wake();
    }

    pub(crate) fn select_visible_row(&mut self, id: Option<ItemId>) {
        self.state
            .apply(UiAction::Browser(BrowserAction::Select(id)));
        self.wake();
    }

    pub(crate) fn activate_item(&mut self, item: DriveItem) {
        if item.is_folder() {
            self.navigate_into(item.id().clone(), item.name().to_string());
        } else {
            self.prompt_download(item);
        }
    }
}

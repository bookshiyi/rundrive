use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Browser
    // -----------------------------------------------------------------------

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.state.apply(UiAction::ToggleSidebar);
        cx.notify();
    }

    pub(crate) fn dismiss_message(&mut self, cx: &mut Context<Self>) {
        self.state.apply(UiAction::DismissMessage);
        cx.notify();
    }

    pub(crate) fn show_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.state.apply(UiAction::ShowScreen(screen));
        if screen == Screen::Transfers {
            // Re-read the authoritative queue in case events were missed.
            self.refresh_queue(cx);
        }
        cx.notify();
    }

    pub(super) fn load_first_page(&mut self, cx: &mut Context<Self>, refresh: bool) {
        let Some(services) = self.services() else {
            return;
        };
        if !self.state.browser().has_drive() {
            return;
        }
        let folder_id = self.state.browser().current_folder_id().cloned();
        let generation = self.state.browser().next_generation();
        self.state.apply(UiAction::Browser(if refresh {
            BrowserAction::RefreshStarted { generation }
        } else {
            BrowserAction::LoadStarted { generation }
        }));
        self.sync_table(cx);
        cx.notify();
        self.spawn_actions(cx, async move {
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

    pub(crate) fn load_folder(&mut self, cx: &mut Context<Self>) {
        self.load_first_page(cx, false);
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load_first_page(cx, true);
    }

    pub(crate) fn retry_load(&mut self, cx: &mut Context<Self>) {
        if !self.state.browser().has_drive() {
            self.reload_drive(cx);
        } else if self.state.browser().items().is_empty() {
            self.load_first_page(cx, false);
        } else {
            self.load_first_page(cx, true);
        }
    }

    /// Retries only the failed next-page request, keeping the pages already
    /// appended to the current folder.
    pub(crate) fn retry_load_more(&mut self, cx: &mut Context<Self>) {
        self.load_more(cx);
    }

    pub(super) fn reload_drive(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        let Some(account_id) = self.state.account().map(|account| account.id().clone()) else {
            return;
        };
        let session_id = self.state.session_id();
        self.spawn_actions(cx, async move {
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

    pub(crate) fn load_more(&mut self, cx: &mut Context<Self>) {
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
        self.sync_table(cx);
        cx.notify();
        self.spawn_actions(cx, async move {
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

    pub(crate) fn navigate_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateRoot));
        self.after_navigation(window, cx);
    }

    pub(crate) fn navigate_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.browser().can_go_up() {
            return;
        }
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateUp));
        self.after_navigation(window, cx);
    }

    pub(crate) fn navigate_into(
        &mut self,
        id: ItemId,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateInto { id, name }));
        self.after_navigation(window, cx);
    }

    pub(crate) fn navigate_to(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateTo(index)));
        self.after_navigation(window, cx);
    }

    pub(super) fn after_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.table
            .clone()
            .update(cx, |table, cx| table.clear_selection(cx));
        if let Some(search) = self.search_input.clone() {
            search.update(cx, |search, cx| search.set_value("", window, cx));
        }
        self.sync_table(cx);
        self.load_folder(cx);
    }

    pub(super) fn search_changed(&mut self, value: String, cx: &mut Context<Self>) {
        self.state
            .apply(UiAction::Browser(BrowserAction::SearchChanged(value)));
        self.sync_table(cx);
        cx.notify();
    }

    pub(super) fn on_table_event(
        &mut self,
        event: &TableEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TableEvent::SelectRow(row) => {
                let id = self
                    .state
                    .browser()
                    .visible_items()
                    .get(*row)
                    .map(|item| item.id().clone());
                self.state
                    .apply(UiAction::Browser(BrowserAction::Select(id)));
                cx.notify();
            }
            TableEvent::DoubleClickedRow(row) => {
                let item = self
                    .state
                    .browser()
                    .visible_items()
                    .get(*row)
                    .map(|item| (*item).clone());
                if let Some(item) = item {
                    self.activate_item(item, window, cx);
                }
            }
            TableEvent::ClearSelection => {
                self.state
                    .apply(UiAction::Browser(BrowserAction::Select(None)));
                cx.notify();
            }
            _ => {}
        }
    }

    pub(super) fn activate_item(
        &mut self,
        item: DriveItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if item.is_folder() {
            self.navigate_into(item.id().clone(), item.name().to_string(), window, cx);
        } else {
            self.prompt_download(item, window, cx);
        }
    }
}

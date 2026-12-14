//! Red tests for the pure browser/queue/settings reducers.
//!
//! These exercise the view model without GPUI, a window, or a network. They are
//! written before the reducer exists so the failures are meaningful.

use chrono::{TimeZone, Utc};
use rundrive_application::{TransferQueueStatus, TransferSnapshot};
use rundrive_domain::{
    Account, AccountId, AccountType, Drive, DriveId, DriveItem, DriveQuota, ItemId, ItemName,
    PageToken, Transfer, TransferDirection, TransferId, TransferState,
};
use rundrive_ui::state::{
    BrowserAction, BrowserState, FolderStatus, QueueAction, QueueState, QueueStatus, Screen,
    SettingsAction, SettingsState, ThemeChoice, UiAction, UiState,
};

fn item_id(raw: &str) -> ItemId {
    ItemId::new(raw).unwrap()
}

fn account() -> Account {
    Account::new(
        AccountId::new("account-1").unwrap(),
        "Ada Lovelace".to_string(),
        AccountType::Personal,
        "consumers".to_string(),
    )
    .unwrap()
}

fn drive() -> Drive {
    Drive::new(
        DriveId::new("drive-1").unwrap(),
        "personal".to_string(),
        item_id("root-1"),
        Some(DriveQuota::new(100, 10, 90)),
    )
}

fn time() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 14, 10, 30, 0).unwrap()
}

fn folder(id: &str, name: &str) -> DriveItem {
    DriveItem::folder(item_id(id), None, ItemName::new(name).unwrap(), time())
}

fn file(id: &str, name: &str, size: u64) -> DriveItem {
    DriveItem::file(
        item_id(id),
        None,
        ItemName::new(name).unwrap(),
        size,
        time(),
    )
}

fn token(raw: &str) -> PageToken {
    PageToken::new(raw).unwrap()
}

fn loaded(items: Vec<DriveItem>) -> BrowserState {
    let mut browser = BrowserState::new();
    browser.set_drive(&drive());
    browser.apply(BrowserAction::LoadSucceeded {
        items,
        next_page: None,
    });
    browser
}

fn transfer(state: TransferState, done: u64) -> Transfer {
    let mut transfer = Transfer::new(
        TransferId::new("t1").unwrap(),
        TransferDirection::Download,
        Some(item_id("i1")),
        ItemName::new("report.pdf").unwrap(),
        100,
    );
    if state != TransferState::Queued {
        transfer.start().unwrap();
        if done > 0 {
            transfer.advance(done).unwrap();
        }
    }
    match state {
        TransferState::Done => transfer.complete().unwrap(),
        TransferState::Failed => transfer.fail("offline").unwrap(),
        TransferState::Cancelled => transfer.cancel().unwrap(),
        _ => {}
    }
    transfer
}

fn snapshot(transfer: &Transfer) -> TransferSnapshot {
    TransferSnapshot::from(transfer)
}

fn queue_status() -> QueueStatus {
    QueueStatus {
        paused: false,
        manually_paused: false,
        running: 0,
        max_concurrent: 3,
        rate_limited_until: None,
    }
}

// ---------------------------------------------------------------------------
// Browser: navigation stack, breadcrumb, pagination
// ---------------------------------------------------------------------------

#[test]
fn breadcrumbs_start_at_the_root() {
    let browser = loaded(vec![]);
    let crumbs = browser.breadcrumbs();
    assert_eq!(crumbs.len(), 1);
    assert_eq!(crumbs[0].name, "My files");
    assert!(crumbs[0].is_current);
    assert_eq!(browser.current_folder_id(), None);
    assert!(!browser.can_go_up());
}

#[test]
fn navigating_into_a_folder_pushes_a_breadcrumb() {
    let mut browser = loaded(vec![folder("f1", "Documents"), folder("f2", "Photos")]);
    browser.apply(BrowserAction::NavigateInto {
        id: item_id("f1"),
        name: "Documents".to_string(),
    });

    let crumbs = browser.breadcrumbs();
    assert_eq!(crumbs.len(), 2);
    assert_eq!(crumbs[0].name, "My files");
    assert!(!crumbs[0].is_current);
    assert_eq!(crumbs[1].name, "Documents");
    assert!(crumbs[1].is_current);
    assert_eq!(browser.current_folder_id(), Some(&item_id("f1")));
    assert!(browser.can_go_up());
}

#[test]
fn navigate_up_pops_one_level() {
    let mut browser = loaded(vec![]);
    browser.apply(BrowserAction::NavigateInto {
        id: item_id("f1"),
        name: "Documents".to_string(),
    });
    browser.apply(BrowserAction::NavigateInto {
        id: item_id("f2"),
        name: "Reports".to_string(),
    });
    assert_eq!(browser.breadcrumbs().len(), 3);

    browser.apply(BrowserAction::NavigateUp);
    assert_eq!(browser.breadcrumbs().len(), 2);
    assert_eq!(browser.current_folder_id(), Some(&item_id("f1")));

    browser.apply(BrowserAction::NavigateUp);
    assert_eq!(browser.current_folder_id(), None);
    assert_eq!(browser.breadcrumbs().len(), 1);

    // Already at the root: going up is a no-op.
    browser.apply(BrowserAction::NavigateUp);
    assert_eq!(browser.breadcrumbs().len(), 1);
}

#[test]
fn navigating_to_a_breadcrumb_truncates_the_stack() {
    let mut browser = loaded(vec![]);
    browser.apply(BrowserAction::NavigateInto {
        id: item_id("f1"),
        name: "Documents".to_string(),
    });
    browser.apply(BrowserAction::NavigateInto {
        id: item_id("f2"),
        name: "Reports".to_string(),
    });

    browser.apply(BrowserAction::NavigateTo(1));
    let crumbs = browser.breadcrumbs();
    assert_eq!(crumbs.len(), 2);
    assert_eq!(browser.current_folder_id(), Some(&item_id("f1")));

    browser.apply(BrowserAction::NavigateTo(0));
    assert_eq!(browser.breadcrumbs().len(), 1);
    assert_eq!(browser.current_folder_id(), None);

    // Out-of-range indices are ignored.
    browser.apply(BrowserAction::NavigateTo(9));
    assert_eq!(browser.breadcrumbs().len(), 1);
}

#[test]
fn navigation_clears_items_selection_and_pagination() {
    let mut browser = loaded(vec![file("i1", "a.txt", 1)]);
    browser.apply(BrowserAction::Select(Some(item_id("i1"))));
    browser.apply(BrowserAction::MoreSucceeded {
        items: vec![file("i2", "b.txt", 2)],
        next_page: Some(token("page-2")),
    });
    assert_eq!(browser.items().len(), 2);
    assert!(browser.has_more());

    browser.apply(BrowserAction::NavigateInto {
        id: item_id("f1"),
        name: "Documents".to_string(),
    });

    assert!(browser.items().is_empty());
    assert!(!browser.has_more());
    assert_eq!(browser.selected_id(), None);
    assert_eq!(browser.status(), &FolderStatus::Loading);
}

#[test]
fn load_success_replaces_items_and_records_the_next_page() {
    let mut browser = BrowserState::new();
    browser.set_drive(&drive());
    browser.apply(BrowserAction::LoadStarted);
    assert_eq!(browser.status(), &FolderStatus::Loading);

    browser.apply(BrowserAction::LoadSucceeded {
        items: vec![folder("f1", "Documents")],
        next_page: Some(token("next")),
    });

    assert_eq!(browser.status(), &FolderStatus::Loaded);
    assert_eq!(browser.items().len(), 1);
    assert_eq!(browser.next_page(), Some(&token("next")));
    assert!(browser.has_more());
    assert!(!browser.is_loading());
}

#[test]
fn an_empty_folder_reports_the_empty_state() {
    let browser = loaded(vec![]);
    assert_eq!(browser.status(), &FolderStatus::Empty);
    assert!(browser.items().is_empty());
}

#[test]
fn append_page_extends_items_and_updates_the_token() {
    let mut browser = loaded(vec![file("i1", "a.txt", 1)]);
    browser.apply(BrowserAction::MoreStarted);
    assert!(browser.is_loading_more());

    browser.apply(BrowserAction::MoreSucceeded {
        items: vec![file("i2", "b.txt", 2), file("i3", "c.txt", 3)],
        next_page: None,
    });

    assert!(!browser.is_loading_more());
    assert_eq!(browser.items().len(), 3);
    assert!(!browser.has_more());
    assert_eq!(browser.status(), &FolderStatus::Loaded);
}

#[test]
fn append_failure_keeps_the_existing_items() {
    let mut browser = loaded(vec![file("i1", "a.txt", 1)]);
    browser.apply(BrowserAction::MoreStarted);
    browser.apply(BrowserAction::MoreFailed("network down".to_string()));

    assert_eq!(browser.items().len(), 1);
    assert!(!browser.is_loading_more());
    assert_eq!(
        browser.append_error(),
        Some("network down"),
        "a failed page load must be visible without discarding rows"
    );
}

#[test]
fn refresh_keeps_rows_visible_and_clears_the_error_state() {
    let mut browser = loaded(vec![file("i1", "a.txt", 1)]);
    browser.apply(BrowserAction::LoadFailed("offline".to_string()));
    assert!(matches!(browser.status(), FolderStatus::Error(_)));

    browser.apply(BrowserAction::RefreshStarted);
    assert!(browser.is_loading());
    assert_eq!(
        browser.items().len(),
        1,
        "refresh must not blank the file list"
    );

    browser.apply(BrowserAction::LoadSucceeded {
        items: vec![file("i1", "a.txt", 1), file("i2", "b.txt", 2)],
        next_page: None,
    });
    assert_eq!(browser.status(), &FolderStatus::Loaded);
    assert_eq!(browser.items().len(), 2);
}

#[test]
fn load_failure_is_visible_and_retryable() {
    let mut browser = BrowserState::new();
    browser.set_drive(&drive());
    browser.apply(BrowserAction::LoadFailed("401".to_string()));

    assert_eq!(browser.status(), &FolderStatus::Error("401".to_string()));
    assert!(browser.is_retryable());
    assert!(browser.items().is_empty());
}

// ---------------------------------------------------------------------------
// Browser: selection and search
// ---------------------------------------------------------------------------

#[test]
fn selection_is_stored_and_resolved_to_an_item() {
    let mut browser = loaded(vec![file("i1", "a.txt", 1), folder("f1", "Documents")]);

    browser.apply(BrowserAction::Select(Some(item_id("f1"))));
    assert_eq!(browser.selected_id(), Some(&item_id("f1")));
    assert_eq!(browser.selected_item().map(|i| i.name()), Some("Documents"));

    browser.apply(BrowserAction::Select(None));
    assert_eq!(browser.selected_id(), None);
    assert!(browser.selected_item().is_none());
}

#[test]
fn a_reload_clears_a_selection_that_no_longer_exists() {
    let mut browser = loaded(vec![file("i1", "a.txt", 1), file("i2", "b.txt", 2)]);
    browser.apply(BrowserAction::Select(Some(item_id("i2"))));

    browser.apply(BrowserAction::LoadSucceeded {
        items: vec![file("i1", "a.txt", 1)],
        next_page: None,
    });
    assert_eq!(
        browser.selected_id(),
        None,
        "selection must not point at a row that disappeared"
    );
}

#[test]
fn search_filters_the_current_folder_case_insensitively() {
    let mut browser = loaded(vec![
        folder("f1", "Documents"),
        file("i1", "Report.PDF", 10),
        file("i2", "notes.txt", 20),
    ]);

    assert_eq!(browser.visible_items().len(), 3);
    browser.apply(BrowserAction::SearchChanged("rep".to_string()));
    let visible: Vec<_> = browser.visible_items().iter().map(|i| i.name()).collect();
    assert_eq!(visible, vec!["Report.PDF"]);

    browser.apply(BrowserAction::SearchChanged("  NOTES  ".to_string()));
    let visible: Vec<_> = browser.visible_items().iter().map(|i| i.name()).collect();
    assert_eq!(visible, vec!["notes.txt"]);

    browser.apply(BrowserAction::SearchChanged(String::new()));
    assert_eq!(browser.visible_items().len(), 3);
}

#[test]
fn search_without_matches_keeps_the_items_and_reports_no_matches() {
    let mut browser = loaded(vec![file("i1", "a.txt", 1)]);
    browser.apply(BrowserAction::SearchChanged("zzz".to_string()));
    assert_eq!(browser.items().len(), 1);
    assert!(browser.visible_items().is_empty());
    assert!(browser.is_searching());
    assert!(browser.has_no_matches());
}

// ---------------------------------------------------------------------------
// Shell: collapsible sidebar
// ---------------------------------------------------------------------------

#[test]
fn the_sidebar_starts_expanded() {
    let state = UiState::new();
    assert!(!state.sidebar_collapsed());
}

#[test]
fn toggling_the_sidebar_collapses_and_expands_it() {
    let mut state = UiState::new();
    state.apply(UiAction::ToggleSidebar);
    assert!(state.sidebar_collapsed());
    state.apply(UiAction::ToggleSidebar);
    assert!(!state.sidebar_collapsed());
}

#[test]
fn collapsing_the_sidebar_preserves_navigation_and_browser_state() {
    let mut state = UiState::new();
    state.apply(UiAction::RestoreFinished(Some(account())));
    state.apply(UiAction::DriveLoaded(drive()));
    state.apply(UiAction::Browser(BrowserAction::LoadSucceeded {
        items: vec![folder("f1", "Documents"), file("i1", "a.txt", 1)],
        next_page: None,
    }));
    state.apply(UiAction::Browser(BrowserAction::NavigateInto {
        id: item_id("f1"),
        name: "Documents".to_string(),
    }));
    state.apply(UiAction::ShowScreen(Screen::Settings));

    state.apply(UiAction::ToggleSidebar);

    assert!(state.sidebar_collapsed());
    assert_eq!(state.screen(), Screen::Settings);
    assert_eq!(state.browser().breadcrumbs().len(), 2);
    assert_eq!(state.browser().current_folder_id(), Some(&item_id("f1")));
}

#[test]
fn signing_out_keeps_the_sidebar_preference() {
    let mut state = UiState::new();
    state.apply(UiAction::ToggleSidebar);
    state.apply(UiAction::SignedOut);
    assert!(state.sidebar_collapsed());
}

// ---------------------------------------------------------------------------
// Queue reducer
// ---------------------------------------------------------------------------

#[test]
fn queue_progress_updates_replace_the_matching_transfer() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Refreshed {
        transfers: vec![snapshot(&transfer(TransferState::Running, 10))],
        status: queue_status(),
    });
    assert_eq!(queue.active_count(), 1);

    queue.apply(QueueAction::Updated(transfer(TransferState::Running, 40)));
    assert_eq!(queue.transfers().len(), 1);
    assert_eq!(queue.transfers()[0].bytes_done, 40);
    assert_eq!(queue.transfers()[0].progress_percent, 40);
}

#[test]
fn queue_updates_append_unknown_transfers() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Updated(transfer(TransferState::Running, 10)));
    assert_eq!(queue.transfers().len(), 1);
}

#[test]
fn duplicate_completion_events_are_idempotent() {
    let mut queue = QueueState::new();
    let done = transfer(TransferState::Done, 100);
    queue.apply(QueueAction::Updated(done.clone()));
    queue.apply(QueueAction::Updated(done.clone()));
    queue.apply(QueueAction::Updated(done));

    assert_eq!(queue.transfers().len(), 1);
    assert_eq!(queue.transfers()[0].state, TransferState::Done);
    assert_eq!(queue.active_count(), 0);
    assert!(queue.has_finished());
}

#[test]
fn cancel_and_retry_are_reflected_from_snapshots() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Updated(transfer(TransferState::Running, 10)));
    queue.apply(QueueAction::Updated(transfer(TransferState::Cancelled, 10)));
    assert_eq!(queue.transfers()[0].state, TransferState::Cancelled);

    queue.apply(QueueAction::Updated(transfer(TransferState::Queued, 10)));
    assert_eq!(queue.transfers()[0].state, TransferState::Queued);
    assert_eq!(queue.active_count(), 1);
}

#[test]
fn clear_finished_keeps_failed_and_active_transfers() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Refreshed {
        transfers: vec![
            snapshot(&transfer(TransferState::Done, 100)),
            snapshot(&transfer(TransferState::Cancelled, 10)),
            snapshot(&transfer(TransferState::Failed, 10)),
            snapshot(&transfer(TransferState::Running, 10)),
        ],
        status: queue_status(),
    });
    assert!(queue.has_finished());
    assert_eq!(queue.active_count(), 2);

    queue.apply(QueueAction::FinishedCleared);

    let remaining: Vec<_> = queue.transfers().iter().map(|t| t.state).collect();
    assert_eq!(
        remaining,
        vec![TransferState::Failed, TransferState::Running]
    );
    assert!(!queue.has_finished());
}

#[test]
fn pause_toggle_updates_the_queue_status_and_label() {
    let mut queue = QueueState::new();
    assert!(!queue.is_paused());
    assert_eq!(queue.status_text(), "Idle");

    queue.apply(QueueAction::PauseChanged(true));
    assert!(queue.is_paused());
    assert!(queue.status().manually_paused);
    assert_eq!(queue.status_text(), "Paused");

    queue.apply(QueueAction::PauseChanged(false));
    assert!(!queue.is_paused());
    assert_eq!(queue.status_text(), "Idle");
}

#[test]
fn a_rate_limited_queue_reports_the_reason() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Refreshed {
        transfers: vec![snapshot(&transfer(TransferState::Queued, 0))],
        status: QueueStatus {
            paused: true,
            manually_paused: false,
            running: 0,
            max_concurrent: 3,
            rate_limited_until: Some(Utc.with_ymd_and_hms(2026, 12, 14, 10, 31, 0).unwrap()),
        },
    });

    assert!(queue.is_paused());
    assert!(!queue.status().manually_paused);
    assert!(
        queue.status_text().starts_with("Rate limited"),
        "{}",
        queue.status_text()
    );
}

#[test]
fn queue_errors_are_surfaced() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Failed("retry failed".to_string()));
    assert_eq!(queue.last_error(), Some("retry failed"));
}

// ---------------------------------------------------------------------------
// UiState: screens, sign-out, events
// ---------------------------------------------------------------------------

#[test]
fn screens_switch_without_losing_browser_state() {
    let mut state = UiState::new();
    state.apply(UiAction::RestoreFinished(Some(account())));
    state.apply(UiAction::DriveLoaded(drive()));
    state.apply(UiAction::Browser(BrowserAction::LoadSucceeded {
        items: vec![folder("f1", "Documents")],
        next_page: None,
    }));

    state.apply(UiAction::ShowScreen(Screen::Transfers));
    assert_eq!(state.screen(), Screen::Transfers);
    state.apply(UiAction::ShowScreen(Screen::Settings));
    assert_eq!(state.screen(), Screen::Settings);
    state.apply(UiAction::ShowScreen(Screen::Files));
    assert_eq!(state.browser().items().len(), 1);
}

#[test]
fn signing_out_resets_the_browser_queue_and_screen() {
    let mut state = UiState::new();
    state.apply(UiAction::RestoreFinished(Some(account())));
    state.apply(UiAction::DriveLoaded(drive()));
    state.apply(UiAction::Browser(BrowserAction::LoadSucceeded {
        items: vec![file("i1", "a.txt", 1)],
        next_page: None,
    }));
    state.apply(UiAction::Queue(QueueAction::Updated(transfer(
        TransferState::Running,
        10,
    ))));
    state.apply(UiAction::ShowScreen(Screen::Transfers));

    state.apply(UiAction::SignedOut);

    assert!(!state.is_signed_in());
    assert_eq!(state.screen(), Screen::Files);
    assert!(state.browser().items().is_empty());
    assert!(state.browser().drive_id().is_none());
    assert!(state.queue().transfers().is_empty());
    assert!(state.drive().is_none());
}

#[test]
fn loading_the_drive_seeds_the_browser_root() {
    let mut state = UiState::new();
    state.apply(UiAction::RestoreFinished(Some(account())));
    state.apply(UiAction::DriveLoaded(drive()));

    assert_eq!(state.browser().drive_id(), Some(&drive().id().clone()));
    assert_eq!(state.browser().root_item_id(), Some(&item_id("root-1")));
    assert!(state.browser().items().is_empty());
}

#[test]
fn a_failed_browser_load_while_signed_in_stays_in_the_shell() {
    let mut state = UiState::new();
    state.apply(UiAction::RestoreFinished(Some(account())));
    state.apply(UiAction::DriveLoaded(drive()));
    state.apply(UiAction::Browser(BrowserAction::LoadFailed(
        "offline".to_string(),
    )));

    assert!(state.is_signed_in());
    assert_eq!(state.screen(), Screen::Files);
    assert!(matches!(state.browser().status(), FolderStatus::Error(_)));
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[test]
fn settings_load_adopts_the_persisted_theme() {
    let mut settings = SettingsState::new();
    assert!(!settings.is_loaded());

    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::Dark,
    });

    assert!(settings.is_loaded());
    assert_eq!(settings.theme(), ThemeChoice::Dark);
    assert!(!settings.is_dirty());
    assert!(!settings.can_save());
    assert!(settings.note().is_none());
}

#[test]
fn changing_the_theme_marks_settings_dirty_and_savable() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
    });
    assert!(!settings.can_save());

    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Light));
    assert_eq!(settings.theme(), ThemeChoice::Light);
    assert!(settings.is_dirty());
    assert!(settings.can_save());
    assert!(settings.note().is_none());

    settings.apply(SettingsAction::SaveRequested);
    assert!(settings.save_error().is_none());
    settings.apply(SettingsAction::SaveSucceeded);

    assert!(!settings.is_dirty());
    assert!(!settings.can_save());
    assert_eq!(settings.note(), Some("Settings saved."));
}

#[test]
fn reverting_a_theme_change_clears_the_dirty_flag() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::Dark,
    });

    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Light));
    assert!(settings.is_dirty());

    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));
    assert!(!settings.is_dirty());
    assert!(!settings.can_save());
}

#[test]
fn a_failed_save_keeps_the_pending_theme_and_reports_the_error() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
    });
    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));

    settings.apply(SettingsAction::SaveFailed("disk full".to_string()));

    assert!(settings.is_dirty());
    assert_eq!(settings.save_error(), Some("disk full"));
    assert!(settings.note().is_none());
}

#[test]
fn a_successful_save_clears_the_previous_error_and_note() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
    });
    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));
    settings.apply(SettingsAction::SaveFailed("disk full".to_string()));
    assert_eq!(settings.save_error(), Some("disk full"));

    settings.apply(SettingsAction::SaveSucceeded);

    assert_eq!(
        settings.save_error(),
        None,
        "a later success must not keep the stale error on screen"
    );
    assert_eq!(settings.note(), Some("Settings saved."));
}

#[test]
fn theme_choices_cycle_through_their_labels() {
    assert_eq!(ThemeChoice::System.label(), "System");
    assert_eq!(ThemeChoice::Light.label(), "Light");
    assert_eq!(ThemeChoice::Dark.label(), "Dark");

    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
    });
    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));
    assert_eq!(settings.theme(), ThemeChoice::Dark);
    settings.apply(SettingsAction::SaveSucceeded);
    assert!(!settings.is_dirty());
}

#[test]
fn application_events_reduce_into_the_queue_state() {
    let mut state = UiState::new();
    state.apply_event(&rundrive_application::AppEvent::TransferUpdated {
        transfer: transfer(TransferState::Running, 25),
    });

    assert_eq!(state.queue().transfers().len(), 1);
    assert_eq!(state.queue().transfers()[0].bytes_done, 25);
}

#[test]
fn queue_status_converts_from_the_application_read_model() {
    let application = TransferQueueStatus {
        paused: true,
        manually_paused: true,
        rate_limited_until: None,
        running: 1,
        max_concurrent: 3,
    };
    let status = QueueStatus::from(application);
    assert!(status.paused);
    assert!(status.manually_paused);
    assert_eq!(status.running, 1);
}

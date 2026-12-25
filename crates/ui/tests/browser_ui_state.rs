//! Red tests for the pure browser/queue/settings reducers.
//!
//! These exercise the view model without CPUI, a window, or a network. They are
//! written before the reducer exists so the failures are meaningful.

use chrono::{TimeZone, Utc};
use rundrive_application::{TransferQueueStatus, UpdateChannel};
use rundrive_domain::{
    Account, AccountId, Drive, DriveItem, DriveQuota, ItemId, ItemName, PageToken, Transfer,
    TransferDirection, TransferId, TransferState,
};
use rundrive_ui::state::{
    BrowserAction, BrowserState, FolderStatus, QueueAction, QueueState, Screen, SettingsAction,
    SettingsState, ThemeChoice, UiAction, UiState,
};

fn item_id(raw: &str) -> ItemId {
    ItemId::new(raw).unwrap()
}

fn account() -> Account {
    Account::new(
        AccountId::new("account-1").unwrap(),
        "Ada Lovelace".to_string(),
    )
    .unwrap()
}

fn drive() -> Drive {
    Drive::new(item_id("root-1"), Some(DriveQuota::new(100, 90)))
}

fn time() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 14, 10, 30, 0).unwrap()
}

fn folder(id: &str, name: &str) -> DriveItem {
    DriveItem::folder(item_id(id), ItemName::new(name).unwrap(), time())
}

fn file(id: &str, name: &str, size: u64) -> DriveItem {
    DriveItem::file(item_id(id), ItemName::new(name).unwrap(), size, time())
}

fn token(raw: &str) -> PageToken {
    PageToken::new(raw).unwrap()
}

fn loaded(items: Vec<DriveItem>) -> BrowserState {
    let mut browser = BrowserState::new();
    browser.set_drive(&drive());
    let generation = browser.generation();
    browser.apply(BrowserAction::LoadSucceeded {
        generation,
        items,
        next_page: None,
    });
    browser
}

/// Begins a first-page load and returns the generation the response must carry.
fn begin_load(browser: &mut BrowserState) -> u64 {
    let generation = browser.next_generation();
    browser.apply(BrowserAction::LoadStarted { generation });
    generation
}

/// Begins a next-page load and returns the generation the response must carry.
fn begin_more(browser: &mut BrowserState) -> u64 {
    let generation = browser.generation();
    browser.apply(BrowserAction::MoreStarted { generation });
    generation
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

fn queue_status() -> TransferQueueStatus {
    TransferQueueStatus {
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
    assert_eq!(crumbs[1].name, "Documents");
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
    let generation = begin_more(&mut browser);
    browser.apply(BrowserAction::MoreSucceeded {
        generation,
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
    let generation = begin_load(&mut browser);
    assert_eq!(browser.status(), &FolderStatus::Loading);

    browser.apply(BrowserAction::LoadSucceeded {
        generation,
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
fn an_empty_folder_is_loaded_with_no_items() {
    let browser = loaded(vec![]);
    assert_eq!(browser.status(), &FolderStatus::Loaded);
    assert!(browser.items().is_empty());
}

#[test]
fn append_page_extends_items_and_updates_the_token() {
    let mut browser = loaded(vec![file("i1", "a.txt", 1)]);
    let generation = begin_more(&mut browser);
    assert!(browser.is_loading_more());

    browser.apply(BrowserAction::MoreSucceeded {
        generation,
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
    let generation = begin_more(&mut browser);
    browser.apply(BrowserAction::MoreFailed {
        generation,
        message: "network down".to_string(),
    });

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
    let generation = browser.generation();
    browser.apply(BrowserAction::LoadFailed {
        generation,
        message: "offline".to_string(),
    });
    assert!(matches!(browser.status(), FolderStatus::Error(_)));

    let generation = browser.next_generation();
    browser.apply(BrowserAction::RefreshStarted { generation });
    assert!(browser.is_loading());
    assert_eq!(
        browser.items().len(),
        1,
        "refresh must not blank the file list"
    );

    browser.apply(BrowserAction::LoadSucceeded {
        generation,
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
    let generation = browser.generation();
    browser.apply(BrowserAction::LoadFailed {
        generation,
        message: "401".to_string(),
    });

    assert_eq!(browser.status(), &FolderStatus::Error("401".to_string()));
    assert!(browser.error().is_some());
    assert!(browser.items().is_empty());
}

// ---------------------------------------------------------------------------
// Browser: stale responses (load generations)
// ---------------------------------------------------------------------------

#[test]
fn a_stale_root_response_after_navigating_is_ignored() {
    let mut browser = BrowserState::new();
    browser.set_drive(&drive());
    let stale = begin_load(&mut browser);
    browser.apply(BrowserAction::LoadSucceeded {
        generation: stale,
        items: vec![file("root-1", "root.txt", 1)],
        next_page: Some(token("root-next")),
    });
    browser.apply(BrowserAction::Select(Some(item_id("root-1"))));

    // Navigate into A while a root response is still in flight.
    browser.apply(BrowserAction::NavigateInto {
        id: item_id("f1"),
        name: "Documents".to_string(),
    });
    assert!(browser.generation() > stale);

    browser.apply(BrowserAction::LoadSucceeded {
        generation: stale,
        items: vec![file("stale", "stale.txt", 1)],
        next_page: Some(token("stale-next")),
    });

    assert!(
        browser.items().is_empty(),
        "a stale root response must not repopulate folder A"
    );
    assert_eq!(browser.next_page(), None);
    assert_eq!(browser.selected_id(), None);
    assert_eq!(
        browser.status(),
        &FolderStatus::Loading,
        "the current folder keeps its own loading state"
    );

    // The response for the current generation still lands.
    let current = browser.generation();
    browser.apply(BrowserAction::LoadSucceeded {
        generation: current,
        items: vec![file("a1", "a.txt", 1)],
        next_page: None,
    });
    assert_eq!(browser.items().len(), 1);
    assert_eq!(browser.status(), &FolderStatus::Loaded);
}

#[test]
fn a_stale_append_from_folder_a_after_navigating_to_b_is_ignored() {
    let mut browser = BrowserState::new();
    browser.set_drive(&drive());
    let generation_a = begin_load(&mut browser);
    browser.apply(BrowserAction::NavigateInto {
        id: item_id("f-a"),
        name: "Folder A".to_string(),
    });
    let generation_into_a = browser.generation();
    browser.apply(BrowserAction::LoadSucceeded {
        generation: generation_into_a,
        items: vec![file("a1", "a1.txt", 1)],
        next_page: Some(token("a-next")),
    });
    assert_ne!(generation_a, generation_into_a);

    let more_a = begin_more(&mut browser);
    browser.apply(BrowserAction::NavigateTo(0));
    let generation_b = begin_load(&mut browser);
    browser.apply(BrowserAction::LoadSucceeded {
        generation: generation_b,
        items: vec![file("b1", "b1.txt", 1)],
        next_page: None,
    });
    assert_eq!(browser.breadcrumbs().len(), 1);

    browser.apply(BrowserAction::MoreSucceeded {
        generation: more_a,
        items: vec![file("a2", "a2.txt", 2)],
        next_page: Some(token("a-again")),
    });

    let names: Vec<_> = browser.items().iter().map(|item| item.name()).collect();
    assert_eq!(
        names,
        vec!["b1.txt"],
        "a page from folder A must not append to folder B"
    );
    assert_eq!(browser.next_page(), None);
    assert!(!browser.is_loading_more());
}

#[test]
fn stale_failure_and_append_failure_are_ignored() {
    let mut browser = BrowserState::new();
    browser.set_drive(&drive());
    let stale = begin_load(&mut browser);
    browser.apply(BrowserAction::NavigateRoot);
    let current = begin_load(&mut browser);

    browser.apply(BrowserAction::LoadFailed {
        generation: stale,
        message: "stale failure".to_string(),
    });
    assert_eq!(
        browser.status(),
        &FolderStatus::Loading,
        "a stale failure must not replace the current load"
    );

    browser.apply(BrowserAction::MoreStarted { generation: stale });
    assert!(!browser.is_loading_more());
    browser.apply(BrowserAction::MoreFailed {
        generation: stale,
        message: "stale append failure".to_string(),
    });
    assert_eq!(browser.append_error(), None);

    browser.apply(BrowserAction::LoadFailed {
        generation: current,
        message: "current failure".to_string(),
    });
    assert_eq!(
        browser.status(),
        &FolderStatus::Error("current failure".to_string())
    );
}

#[test]
fn navigation_invalidates_the_in_flight_generation() {
    let mut browser = BrowserState::new();
    browser.set_drive(&drive());
    let generation = begin_load(&mut browser);

    browser.apply(BrowserAction::NavigateInto {
        id: item_id("f1"),
        name: "Documents".to_string(),
    });

    assert!(browser.generation() > generation);
    browser.apply(BrowserAction::LoadSucceeded {
        generation,
        items: vec![file("stale", "stale.txt", 1)],
        next_page: None,
    });
    assert!(
        browser.items().is_empty(),
        "a response for the folder the user left must be dropped"
    );
}

#[test]
fn loading_a_new_drive_invalidates_any_previous_generation() {
    let mut browser = BrowserState::new();
    browser.set_drive(&drive());
    let generation = begin_load(&mut browser);

    browser.set_drive(&Drive::new(item_id("root-2"), None));

    assert!(browser.generation() > generation);
    browser.apply(BrowserAction::LoadSucceeded {
        generation,
        items: vec![file("stale", "stale.txt", 1)],
        next_page: None,
    });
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

    let generation = browser.generation();
    browser.apply(BrowserAction::LoadSucceeded {
        generation,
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
    let session_id = state.session_id();
    state.apply(UiAction::DriveLoaded {
        session_id,
        account_id: account().id().clone(),
        drive: drive(),
    });
    let generation = state.browser().generation();
    state.apply(UiAction::Browser(BrowserAction::LoadSucceeded {
        generation,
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
        transfers: vec![transfer(TransferState::Running, 10)],
        status: queue_status(),
    });
    assert_eq!(queue.active_count(), 1);

    queue.apply(QueueAction::Updated(transfer(TransferState::Running, 40)));
    assert_eq!(queue.transfers().len(), 1);
    assert_eq!(queue.transfers()[0].bytes_done(), 40);
    assert_eq!(queue.transfers()[0].progress_percent(), 40);
}

#[test]
fn queue_aggregates_overall_progress_and_directional_speeds() {
    let mut queue = QueueState::new();
    let mut running_download = Transfer::new(
        TransferId::new("d1").unwrap(),
        TransferDirection::Download,
        Some(item_id("i1")),
        ItemName::new("report.pdf").unwrap(),
        100,
    );
    running_download.start().unwrap();
    running_download.advance(25).unwrap();
    running_download.set_speed(1_000).unwrap();

    let mut running_upload = Transfer::new(
        TransferId::new("u1").unwrap(),
        TransferDirection::Upload,
        None,
        ItemName::new("big.bin").unwrap(),
        200,
    );
    running_upload.start().unwrap();
    running_upload.advance(50).unwrap();
    running_upload.set_speed(500).unwrap();

    let queued = Transfer::new(
        TransferId::new("q1").unwrap(),
        TransferDirection::Upload,
        None,
        ItemName::new("queued.bin").unwrap(),
        100,
    );
    assert_eq!(queued.state(), TransferState::Queued);
    let mut failed = Transfer::new(
        TransferId::new("f1").unwrap(),
        TransferDirection::Upload,
        None,
        ItemName::new("failed.bin").unwrap(),
        100,
    );
    failed.start().unwrap();
    failed.fail("offline").unwrap();

    let mut done = Transfer::new(
        TransferId::new("done").unwrap(),
        TransferDirection::Download,
        None,
        ItemName::new("done.bin").unwrap(),
        100,
    );
    done.start().unwrap();
    done.set_speed(9_999).unwrap();
    done.complete().unwrap();

    queue.apply(QueueAction::Refreshed {
        transfers: vec![running_download, running_upload, queued, failed, done],
        status: queue_status(),
    });

    // Overall progress covers active transfers (running + queued), not finished rows.
    let (done_bytes, total_bytes) = queue.overall_bytes();
    assert_eq!((done_bytes, total_bytes), (75, 300));
    assert!((queue.overall_progress() - 0.25).abs() < 1e-9);
    assert_eq!(queue.download_speed_bps(), 1_000);
    assert_eq!(queue.upload_speed_bps(), 500);
    assert_eq!(queue.overall_speed_bps(), 1_500);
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
    assert_eq!(queue.transfers()[0].state(), TransferState::Done);
    assert_eq!(queue.active_count(), 0);
    assert!(queue.has_finished());
}

#[test]
fn cancel_and_retry_are_reflected_from_snapshots() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Updated(transfer(TransferState::Running, 10)));
    queue.apply(QueueAction::Updated(transfer(TransferState::Cancelled, 10)));
    assert_eq!(queue.transfers()[0].state(), TransferState::Cancelled);

    queue.apply(QueueAction::Updated(transfer(TransferState::Queued, 10)));
    assert_eq!(queue.transfers()[0].state(), TransferState::Queued);
    assert_eq!(queue.active_count(), 1);
}

#[test]
fn clear_finished_keeps_failed_and_active_transfers() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Refreshed {
        transfers: vec![
            transfer(TransferState::Done, 100),
            transfer(TransferState::Cancelled, 10),
            transfer(TransferState::Failed, 10),
            transfer(TransferState::Running, 10),
        ],
        status: queue_status(),
    });
    assert!(queue.has_finished());
    assert_eq!(
        queue.active_count(),
        1,
        "only the running row is active; failed is retryable but idle"
    );

    queue.apply(QueueAction::FinishedCleared);

    let remaining: Vec<_> = queue.transfers().iter().map(|t| t.state()).collect();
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
        transfers: vec![transfer(TransferState::Queued, 0)],
        status: TransferQueueStatus {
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

#[test]
fn a_queue_error_is_cleared_by_the_next_refresh_and_can_be_dismissed() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Failed("retry failed".to_string()));
    queue.apply(QueueAction::Refreshed {
        transfers: vec![transfer(TransferState::Running, 10)],
        status: queue_status(),
    });
    assert_eq!(
        queue.last_error(),
        None,
        "a successful refresh proves the failure is no longer current"
    );

    queue.apply(QueueAction::Failed("cancel failed".to_string()));
    assert_eq!(queue.last_error(), Some("cancel failed"));
    queue.apply(QueueAction::DismissedError);
    assert_eq!(queue.last_error(), None);
}

#[test]
fn the_pause_control_follows_manual_pause_and_yields_to_rate_limits() {
    let mut queue = QueueState::new();
    assert_eq!(queue.pause_button_label(), "Pause");
    assert!(queue.can_toggle_pause());
    assert!(queue.next_manual_pause());

    queue.apply(QueueAction::PauseChanged(true));
    assert_eq!(queue.pause_button_label(), "Resume");
    assert!(!queue.next_manual_pause());

    queue.apply(QueueAction::Refreshed {
        transfers: vec![],
        status: TransferQueueStatus {
            manually_paused: false,
            running: 0,
            max_concurrent: 3,
            rate_limited_until: Some(Utc.with_ymd_and_hms(2026, 12, 14, 10, 31, 0).unwrap()),
        },
    });
    assert_eq!(
        queue.pause_button_label(),
        "Rate limited",
        "the button must not promise a Resume that cannot clear the rate limit"
    );
    assert!(
        !queue.can_toggle_pause(),
        "the control is disabled while the queue is rate limited"
    );
}

#[test]
fn resuming_manually_never_clears_an_active_rate_limit() {
    let mut queue = QueueState::new();
    queue.apply(QueueAction::Refreshed {
        transfers: vec![],
        status: TransferQueueStatus {
            manually_paused: true,
            running: 0,
            max_concurrent: 3,
            rate_limited_until: Some(Utc.with_ymd_and_hms(2026, 12, 14, 10, 31, 0).unwrap()),
        },
    });

    queue.apply(QueueAction::PauseChanged(false));

    assert!(!queue.status().manually_paused);
    assert!(queue.is_rate_limited(), "the rate limit is not a UI flag");
    assert!(
        queue.is_paused(),
        "the queue is still paused until the rate limit expires"
    );
}

// ---------------------------------------------------------------------------
// UiState: screens, sign-out, events
// ---------------------------------------------------------------------------

#[test]
fn screens_switch_without_losing_browser_state() {
    let mut state = UiState::new();
    state.apply(UiAction::RestoreFinished(Some(account())));
    let session_id = state.session_id();
    state.apply(UiAction::DriveLoaded {
        session_id,
        account_id: account().id().clone(),
        drive: drive(),
    });
    let generation = state.browser().generation();
    state.apply(UiAction::Browser(BrowserAction::LoadSucceeded {
        generation,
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
    let session_id = state.session_id();
    state.apply(UiAction::DriveLoaded {
        session_id,
        account_id: account().id().clone(),
        drive: drive(),
    });
    let generation = state.browser().generation();
    state.apply(UiAction::Browser(BrowserAction::LoadSucceeded {
        generation,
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
    assert!(!state.browser().has_drive());
    assert!(state.queue().transfers().is_empty());
    assert!(state.drive().is_none());
}

#[test]
fn loading_the_drive_seeds_the_browser_root() {
    let mut state = UiState::new();
    state.apply(UiAction::RestoreFinished(Some(account())));
    let session_id = state.session_id();
    state.apply(UiAction::DriveLoaded {
        session_id,
        account_id: account().id().clone(),
        drive: drive(),
    });

    assert!(state.browser().has_drive());
    assert_eq!(state.browser().root_item_id(), Some(&item_id("root-1")));
    assert!(state.browser().items().is_empty());
}

#[test]
fn editing_after_a_save_failure_clears_the_stale_error() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Stable,
    });
    settings.apply(SettingsAction::SaveFailed("disk full".to_string()));
    assert_eq!(settings.save_error(), Some("disk full"));
    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));
    assert!(settings.save_error().is_none());
    settings.apply(SettingsAction::SaveFailed("disk full".to_string()));
    settings.apply(SettingsAction::UpdateChannelChanged(UpdateChannel::Nightly));
    assert!(settings.save_error().is_none());
}

#[test]
fn a_failed_browser_load_while_signed_in_stays_in_the_shell() {
    let mut state = UiState::new();
    state.apply(UiAction::RestoreFinished(Some(account())));
    let session_id = state.session_id();
    state.apply(UiAction::DriveLoaded {
        session_id,
        account_id: account().id().clone(),
        drive: drive(),
    });
    let generation = state.browser().generation();
    state.apply(UiAction::Browser(BrowserAction::LoadFailed {
        generation,
        message: "offline".to_string(),
    }));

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

    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::Dark,
        update_channel: UpdateChannel::Stable,
    });

    assert_eq!(settings.theme(), ThemeChoice::Dark);
    assert!(!settings.is_dirty());
    assert!(settings.note().is_none());
}

#[test]
fn changing_the_theme_marks_settings_dirty_and_savable() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Stable,
    });
    assert!(!settings.is_dirty());

    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Light));
    assert_eq!(settings.theme(), ThemeChoice::Light);
    assert!(settings.is_dirty());
    assert!(settings.note().is_none());

    settings.apply(SettingsAction::SaveRequested);
    assert!(settings.save_error().is_none());
    settings.apply(SettingsAction::SaveSucceeded {
        theme: ThemeChoice::Light,
        update_channel: UpdateChannel::Stable,
    });

    assert!(!settings.is_dirty());
    assert_eq!(settings.note(), Some("Settings saved."));
}

#[test]
fn reverting_a_theme_change_clears_the_dirty_flag() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::Dark,
        update_channel: UpdateChannel::Stable,
    });

    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Light));
    assert!(settings.is_dirty());

    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));
    assert!(!settings.is_dirty());
}

#[test]
fn a_failed_save_keeps_the_pending_theme_and_reports_the_error() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Stable,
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
        update_channel: UpdateChannel::Stable,
    });
    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));
    settings.apply(SettingsAction::SaveFailed("disk full".to_string()));
    assert_eq!(settings.save_error(), Some("disk full"));

    settings.apply(SettingsAction::SaveSucceeded {
        theme: ThemeChoice::Dark,
        update_channel: UpdateChannel::Stable,
    });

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
        update_channel: UpdateChannel::Stable,
    });
    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));
    assert_eq!(settings.theme(), ThemeChoice::Dark);
    settings.apply(SettingsAction::SaveSucceeded {
        theme: ThemeChoice::Dark,
        update_channel: UpdateChannel::Stable,
    });
    assert!(!settings.is_dirty());
}

#[test]
fn a_save_that_finishes_after_another_theme_change_keeps_the_newer_choice_dirty() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Stable,
    });

    // User picks Dark and saves, then switches to Light before the save returns.
    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));
    settings.apply(SettingsAction::SaveRequested);
    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Light));
    settings.apply(SettingsAction::SaveSucceeded {
        theme: ThemeChoice::Dark,
        update_channel: UpdateChannel::Stable,
    });

    assert_eq!(settings.theme(), ThemeChoice::Light);
    assert!(
        settings.is_dirty(),
        "the saved theme is Dark, so Light is still pending"
    );
}

#[test]
fn a_late_save_does_not_revert_the_choice_in_the_other_order() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Stable,
    });

    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Light));
    settings.apply(SettingsAction::SaveRequested);
    settings.apply(SettingsAction::ThemeChanged(ThemeChoice::Dark));
    settings.apply(SettingsAction::SaveSucceeded {
        theme: ThemeChoice::Light,
        update_channel: UpdateChannel::Stable,
    });

    assert_eq!(settings.theme(), ThemeChoice::Dark);
    assert!(settings.is_dirty());
}

#[test]
fn settings_load_adopts_the_persisted_update_channel() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Nightly,
    });
    assert_eq!(settings.update_channel(), UpdateChannel::Nightly);
    assert_eq!(settings.saved_update_channel(), UpdateChannel::Nightly);
    assert!(!settings.is_dirty());
}

#[test]
fn changing_the_update_channel_marks_settings_dirty_until_saved() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Stable,
    });

    settings.apply(SettingsAction::UpdateChannelChanged(UpdateChannel::Nightly));
    assert_eq!(settings.update_channel(), UpdateChannel::Nightly);
    assert_eq!(
        settings.saved_update_channel(),
        UpdateChannel::Stable,
        "a pending selector change must not become the effective channel before saving"
    );
    assert!(settings.is_dirty());
    assert!(settings.note().is_none());

    settings.apply(SettingsAction::SaveRequested);
    settings.apply(SettingsAction::SaveSucceeded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Nightly,
    });
    assert!(!settings.is_dirty());
    assert_eq!(settings.saved_update_channel(), UpdateChannel::Nightly);
    assert_eq!(settings.note(), Some("Settings saved."));
}

#[test]
fn channel_preference_stays_follow_build_when_matching_the_build_channel() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Nightly,
    });
    assert_eq!(
        settings.channel_preference(UpdateChannel::Nightly),
        None,
        "the build channel itself is stored as follow-build, not as an explicit override"
    );
    assert_eq!(
        settings.channel_preference(UpdateChannel::Stable),
        Some(UpdateChannel::Nightly)
    );

    settings.apply(SettingsAction::UpdateChannelChanged(UpdateChannel::Stable));
    assert_eq!(
        settings.channel_preference(UpdateChannel::Nightly),
        Some(UpdateChannel::Stable)
    );
    assert_eq!(settings.channel_preference(UpdateChannel::Stable), None);
}

#[test]
fn a_failed_channel_save_keeps_the_pending_choice_dirty() {
    let mut settings = SettingsState::new();
    settings.apply(SettingsAction::Loaded {
        theme: ThemeChoice::System,
        update_channel: UpdateChannel::Stable,
    });
    settings.apply(SettingsAction::UpdateChannelChanged(UpdateChannel::Nightly));
    settings.apply(SettingsAction::SaveFailed("disk full".to_string()));
    assert_eq!(settings.update_channel(), UpdateChannel::Nightly);
    assert!(settings.is_dirty());
    assert_eq!(settings.save_error(), Some("disk full"));
}

#[test]
fn a_signed_out_ui_ignores_late_transfer_events_and_queue_refreshes() {
    let mut state = UiState::new();
    state.apply(UiAction::RestoreFinished(Some(account())));
    state.apply(UiAction::TransferUpdated(transfer(
        TransferState::Running,
        10,
    )));
    assert_eq!(state.queue().transfers().len(), 1);

    state.apply(UiAction::SignedOut);
    assert!(state.queue().transfers().is_empty());

    // A cancelled event from the queue reset arrives after sign-out.
    state.apply(UiAction::TransferUpdated(transfer(
        TransferState::Cancelled,
        10,
    )));
    state.apply(UiAction::QueueRefreshed {
        session_id: state.session_id(),
        transfers: vec![transfer(TransferState::Cancelled, 10)],
        status: queue_status(),
    });

    assert!(state.queue().transfers().is_empty());
    assert!(!state.is_signed_in());
}

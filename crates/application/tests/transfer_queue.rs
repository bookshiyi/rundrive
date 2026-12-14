mod support;

use std::sync::Arc;
use std::time::Duration;

use rundrive_application::{
    AppEvent, CancelToken, DownloadRequest, TransferQueue, TransferQueueStatus, UploadRequest,
};
use rundrive_domain::{
    AppError, DriveId, ItemId, ItemName, LocalPath, TransferDirection, TransferId, TransferState,
};
use support::*;
use tokio::time::timeout;

fn queue(
    graph: Arc<FakeGraph>,
    local: Arc<FakeLocalFiles>,
    events: Arc<FakeEvents>,
    clock: Arc<ManualClock>,
    timer: Arc<ManualTimer>,
) -> TransferQueue {
    graph.gate_downloads();
    TransferQueue::new(graph, local, events, clock, Arc::new(TokioSpawner), timer)
}

fn download_request(id: &str, item: &str, size: u64) -> DownloadRequest {
    DownloadRequest {
        drive_id: DriveId::new("drive-1").unwrap(),
        item_id: ItemId::new(item).unwrap(),
        name: ItemName::new(format!("{id}.bin")).unwrap(),
        size,
        destination: local_path(&format!("/tmp/{id}.bin")),
        transfer_id: TransferId::new(id).unwrap(),
        cancel: CancelToken::new(),
    }
}

fn upload_request(id: &str, source: &str) -> UploadRequest {
    UploadRequest {
        drive_id: DriveId::new("drive-1").unwrap(),
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new(format!("{id}.bin")).unwrap(),
        source: LocalPath::new(source.into()).unwrap(),
        transfer_id: TransferId::new(id).unwrap(),
        cancel: CancelToken::new(),
    }
}

async fn wait_for_active(graph: &FakeGraph, expected: usize) {
    timeout(Duration::from_secs(2), async {
        loop {
            let notified = graph.download_started.notified();
            if graph.active_downloads() >= expected {
                return;
            }
            notified.await;
        }
    })
    .await
    .expect("downloads did not become active");
}

async fn wait_for_status<F>(queue: &TransferQueue, predicate: F) -> TransferQueueStatus
where
    F: Fn(&TransferQueueStatus) -> bool,
{
    timeout(Duration::from_secs(2), async {
        loop {
            let status = queue.status();
            if predicate(&status) {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("queue status did not reach the expected value")
}

async fn wait_for_all_terminal(
    queue: &TransferQueue,
    expected: usize,
) -> Vec<rundrive_application::TransferSnapshot> {
    timeout(Duration::from_secs(3), async {
        loop {
            let transfers = queue.transfers();
            if transfers.len() == expected && transfers.iter().all(|t| t.state.is_terminal()) {
                return transfers;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("transfers did not finish")
}

#[tokio::test]
async fn queue_emits_queued_running_progress_and_done_in_order() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"ab", b"cd"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local.clone(), events.clone(), clock, timer);

    let id = queue.enqueue_download(download_request("d1", "item-1", 4));
    graph.release_downloads(1);
    let emitted = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Done),
    )
    .await
    .unwrap();

    let states = transfer_states(&emitted, &id);
    let rank = |state: &TransferState| match state {
        TransferState::Queued => 0,
        TransferState::Running => 1,
        TransferState::Paused => 2,
        TransferState::Failed | TransferState::Done | TransferState::Cancelled => 3,
    };
    assert!(
        states
            .windows(2)
            .all(|window| rank(&window[0]) <= rank(&window[1])),
        "transfer states must not move backwards: {states:?}"
    );
    assert_eq!(states.first(), Some(&TransferState::Queued));
    assert_eq!(states.get(1), Some(&TransferState::Running));
    assert_eq!(states.last(), Some(&TransferState::Done));
    assert_eq!(
        states
            .iter()
            .filter(|state| **state == TransferState::Done)
            .count(),
        1,
        "completion must be emitted exactly once"
    );
    assert!(
        emitted
            .iter()
            .filter(|event| matches!(event, AppEvent::TransferQueueChanged))
            .count()
            >= 2,
        "queue-changed must be emitted for enqueue and completion"
    );

    let snapshots = queue.transfers();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].state, TransferState::Done);
    assert_eq!(snapshots[0].bytes_done, 4);
    assert_eq!(snapshots[0].progress_percent, 100);
    assert!(local.sink.snapshot().finished);
}

#[tokio::test]
async fn concurrency_is_capped_at_three() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local, events, clock, timer);

    for index in 1..=4 {
        queue.enqueue_download(download_request(
            &format!("d{index}"),
            &format!("item-{index}"),
            1,
        ));
    }

    wait_for_active(&graph, 3).await;
    assert_eq!(graph.max_active_downloads(), 3);
    assert_eq!(graph.download_calls(), 3);
    assert_eq!(queue.status().running, 3);
    assert_eq!(
        queue.transfers()[3].state,
        TransferState::Queued,
        "the fourth job must wait for a slot"
    );

    graph.release_downloads(4);
    let transfers = wait_for_all_terminal(&queue, 4).await;
    assert_eq!(graph.max_active_downloads(), 3);
    assert!(transfers.iter().all(|t| t.state == TransferState::Done));
}

#[tokio::test]
async fn cancel_before_start_never_touches_the_network_or_disk() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local.clone(), events, clock, timer);

    queue.set_paused(true);
    let id = queue.enqueue_download(download_request("d1", "item-1", 1));
    assert_eq!(queue.transfers()[0].state, TransferState::Queued);
    assert!(queue.cancel_transfer(&id));
    assert_eq!(queue.transfers()[0].state, TransferState::Cancelled);

    queue.set_paused(false);
    graph.release_downloads(1);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(graph.download_calls(), 0);
    assert!(local.sinks_created.lock().unwrap().is_empty());
    assert!(!local.sink.snapshot().aborted);
}

#[tokio::test]
async fn cancel_during_run_is_cooperative_and_aborts_the_partial_file() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 2))
            .with_download_chunks(vec![b"aa", b"bb"]),
    );
    *graph.download_pause_after_chunks.lock().unwrap() = Some(1);
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local.clone(), events.clone(), clock, timer);

    let id = queue.enqueue_download(download_request("d1", "item-1", 4));
    graph.release_downloads(1);
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_progress(&id),
    )
    .await
    .expect("the first chunk should be written before cancelling");

    assert!(queue.cancel_transfer(&id));
    graph.download_resume.notify_one();
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Cancelled),
    )
    .await
    .unwrap();

    let sink = local.sink.snapshot();
    assert!(sink.aborted);
    assert!(!sink.finished);
    assert_eq!(sink.bytes, b"aa");
    assert_eq!(queue.transfers()[0].state, TransferState::Cancelled);
}

#[tokio::test]
async fn retry_requeues_a_failed_transfer_and_preserves_its_identity() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    *graph.download_error_once.lock().unwrap() =
        Some(AppError::Network("connection reset".to_string()));
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local, events.clone(), clock, timer);

    let id = queue.enqueue_download(download_request("d1", "item-1", 1));
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Failed),
    )
    .await
    .unwrap();
    assert_eq!(queue.transfers()[0].state, TransferState::Failed);
    assert!(
        queue.transfers()[0]
            .error
            .as_deref()
            .unwrap()
            .contains("connection reset")
    );
    assert_eq!(graph.download_calls(), 1);

    assert!(queue.retry_transfer(&id));
    assert_eq!(queue.transfers()[0].state, TransferState::Queued);
    graph.release_downloads(1);
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Done),
    )
    .await
    .unwrap();

    assert_eq!(graph.download_calls(), 2);
    assert!(queue.transfers()[0].state == TransferState::Done);
    assert!(!queue.retry_transfer(&id), "done transfers cannot retry");
}

#[tokio::test]
async fn clear_finished_removes_only_done_and_cancelled_jobs() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local, events.clone(), clock, timer);

    let done_id = queue.enqueue_download(download_request("done", "item-done", 1));
    graph.release_downloads(1);
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&done_id, TransferState::Done),
    )
    .await
    .unwrap();

    queue.set_paused(true);
    let cancelled_id = queue.enqueue_download(download_request("cancel", "item-cancel", 1));
    assert!(queue.cancel_transfer(&cancelled_id));
    queue.set_paused(false);

    *graph.download_error_once.lock().unwrap() = Some(AppError::Network("offline".to_string()));
    let failed_id = queue.enqueue_download(download_request("failed", "item-failed", 1));
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&failed_id, TransferState::Failed),
    )
    .await
    .unwrap();

    assert_eq!(queue.clear_finished(), 2);
    let remaining = queue.transfers();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, failed_id);
    assert_eq!(remaining[0].state, TransferState::Failed);
    assert_eq!(queue.clear_finished(), 0);
}

#[tokio::test]
async fn busy_error_pauses_the_whole_queue_until_retry_after_and_auto_retries() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    *graph.download_error_once.lock().unwrap() = Some(AppError::Busy {
        retry_after_secs: Some(5),
    });
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(
        graph.clone(),
        local,
        events.clone(),
        clock.clone(),
        timer.clone(),
    );

    let first = queue.enqueue_download(download_request("busy", "item-busy", 1));
    let status = wait_for_status(&queue, |status| status.rate_limited_until.is_some()).await;
    assert!(status.paused);
    assert_eq!(graph.downloads_for(&ItemId::new("item-busy").unwrap()), 1);
    assert_eq!(queue.transfers()[0].state, TransferState::Queued);

    let second = queue.enqueue_download(download_request("queued", "item-queued", 1));
    assert_eq!(graph.downloads_for(&ItemId::new("item-queued").unwrap()), 0);
    assert_eq!(queue.transfers()[1].state, TransferState::Queued);

    timer.wait_until_sleeping(1).await;
    clock.advance_seconds(6);
    timer.release();
    graph.release_downloads(2);

    let transfers = wait_for_all_terminal(&queue, 2).await;
    assert!(transfers.iter().all(|t| t.state == TransferState::Done));
    assert_eq!(graph.downloads_for(&ItemId::new("item-busy").unwrap()), 2);
    assert_eq!(graph.downloads_for(&ItemId::new("item-queued").unwrap()), 1);
    assert!(!queue.is_paused());
    assert_ne!(first, second);
}

#[tokio::test]
async fn busy_without_retry_after_uses_the_default_pause() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    *graph.download_error_once.lock().unwrap() = Some(AppError::Busy {
        retry_after_secs: None,
    });
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph, local, events, clock, timer);

    queue.enqueue_download(download_request("busy-default", "item-busy", 1));
    let status = wait_for_status(&queue, |status| status.rate_limited_until.is_some()).await;
    assert_eq!(
        status.rate_limited_until,
        Some(test_time() + chrono::Duration::seconds(5))
    );
    assert_eq!(status.running, 0);
    let id = TransferId::new("busy-default").unwrap();
    assert!(queue.cancel_transfer(&id));
}

#[tokio::test]
async fn manual_pause_blocks_new_starts_until_resumed() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local, events.clone(), clock, timer);

    queue.set_paused(true);
    assert!(queue.status().manually_paused);
    let id = queue.enqueue_download(download_request("d1", "item-1", 1));
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(graph.download_calls(), 0);
    assert_eq!(queue.transfers()[0].state, TransferState::Queued);

    queue.set_paused(false);
    graph.release_downloads(1);
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Done),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn uploads_run_through_the_same_queue_and_simple_upload_path() {
    let graph = Arc::new(FakeGraph::new(
        test_profile(),
        test_drive(),
        test_item("uploaded.bin", 5),
    ));
    let local = Arc::new(FakeLocalFiles::default().with_source("/tmp/u1.bin", b"hello".to_vec()));
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local, events.clone(), clock, timer);

    let id = queue.enqueue_upload(upload_request("u1", "/tmp/u1.bin"));
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Done),
    )
    .await
    .unwrap();

    let snapshot = &queue.transfers()[0];
    assert_eq!(snapshot.direction, TransferDirection::Upload);
    assert_eq!(snapshot.state, TransferState::Done);
    assert_eq!(snapshot.bytes_done, 5);
    assert_eq!(graph.upload_small_calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_job_that_fails_before_emitting_events_is_still_marked_failed_and_frees_its_slot() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local, events.clone(), clock, timer);

    let missing = queue.enqueue_upload(upload_request("missing", "/tmp/does-not-exist.bin"));
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&missing, TransferState::Failed),
    )
    .await
    .unwrap();
    assert!(
        queue.transfers()[0]
            .error
            .as_deref()
            .unwrap()
            .contains("not found")
    );

    let id = queue.enqueue_download(download_request("after", "item-1", 1));
    graph.release_downloads(1);
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Done),
    )
    .await
    .unwrap();
    assert_eq!(queue.transfers().len(), 2);
}

#[tokio::test]
async fn cancelled_transfers_can_be_retried_with_a_fresh_cancel_token() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local, events.clone(), clock, timer);

    queue.set_paused(true);
    let id = queue.enqueue_download(download_request("d1", "item-1", 1));
    assert!(queue.cancel_transfer(&id));
    assert!(queue.retry_transfer(&id));
    assert_eq!(queue.transfers()[0].state, TransferState::Queued);

    queue.set_paused(false);
    graph.release_downloads(1);
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Done),
    )
    .await
    .unwrap();
    assert_eq!(graph.download_calls(), 1);
}

#[tokio::test]
async fn app_services_exposes_the_queue_api_without_transport_types() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let services = rundrive_application::AppServices::new(
        Arc::new(FakeAuth::default()),
        graph.clone(),
        Arc::new(FakeSecrets::default()),
        Arc::new(FakeAccounts::default()),
        events.clone(),
        local,
        clock,
        Arc::new(TokioSpawner),
        timer,
    );

    let id = services.enqueue_download(download_request("api", "item-api", 1));
    graph.release_downloads(1);
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Done),
    )
    .await
    .unwrap();

    let transfers = services.transfers();
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers[0].state, TransferState::Done);
    assert!(!services.is_paused());
    assert_eq!(services.queue_status().max_concurrent, 3);
    assert_eq!(services.clear_finished(), 1);
    assert!(services.transfers().is_empty());
}

#[tokio::test]
async fn cancel_all_cancels_queued_jobs_without_starting_them() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local, events.clone(), clock, timer);

    queue.set_paused(true);
    let first = queue.enqueue_download(download_request("q1", "item-q1", 1));
    let second = queue.enqueue_download(download_request("q2", "item-q2", 1));
    assert_eq!(queue.cancel_all(), 2);
    assert!(
        queue
            .transfers()
            .iter()
            .all(|transfer| transfer.state == TransferState::Cancelled)
    );

    queue.set_paused(false);
    graph.release_downloads(2);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(graph.download_calls(), 0);
    let emitted = events.events();
    for id in [&first, &second] {
        assert!(!transfer_states(&emitted, id).contains(&TransferState::Failed));
    }
}

#[tokio::test]
async fn cancel_all_cooperatively_aborts_a_running_download() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 2))
            .with_download_chunks(vec![b"aa", b"bb"]),
    );
    *graph.download_pause_after_chunks.lock().unwrap() = Some(1);
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph.clone(), local.clone(), events.clone(), clock, timer);

    let id = queue.enqueue_download(download_request("running", "item-running", 4));
    graph.release_downloads(1);
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_progress(&id),
    )
    .await
    .unwrap();

    assert_eq!(queue.cancel_all(), 1);
    graph.download_resume.notify_one();
    let emitted = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Cancelled),
    )
    .await
    .unwrap();

    assert!(!transfer_states(&emitted, &id).contains(&TransferState::Failed));
    let sink = local.sink.snapshot();
    assert!(sink.aborted);
    assert!(!sink.finished);
}

#[tokio::test]
async fn sign_out_cancels_running_transfers_without_emitting_failed() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(Vec::new()),
    );
    graph.gate_downloads();
    *graph.download_error_after_gate.lock().unwrap() = Some(AppError::AuthRequired);
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let services = rundrive_application::AppServices::new(
        Arc::new(FakeAuth::default()),
        graph.clone(),
        Arc::new(FakeSecrets::default()),
        Arc::new(FakeAccounts::default()),
        events.clone(),
        local.clone(),
        clock,
        Arc::new(TokioSpawner),
        timer,
    );

    let id = services.enqueue_download(download_request("signout", "item-signout", 1));
    wait_for_active(&graph, 1).await;
    services.sign_out().await.unwrap();
    graph.release_downloads(1);

    let emitted = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&id, TransferState::Cancelled),
    )
    .await
    .unwrap();
    assert!(
        !transfer_states(&emitted, &id).contains(&TransferState::Failed),
        "sign-out must not surface an auth failure as Failed: {emitted:?}"
    );
    assert!(local.sink.snapshot().aborted);
    assert!(
        services.transfers().is_empty(),
        "a late terminal event must not re-add the signed-out job"
    );
}

#[tokio::test]
async fn sign_out_resets_the_queue_and_never_starts_old_queued_jobs() {
    let graph = Arc::new(
        FakeGraph::new(test_profile(), test_drive(), test_item("a", 1))
            .with_download_chunks(vec![b"x"]),
    );
    graph.gate_downloads();
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let services = rundrive_application::AppServices::new(
        Arc::new(FakeAuth::default()),
        graph.clone(),
        Arc::new(FakeSecrets::default()),
        Arc::new(FakeAccounts::default()),
        events.clone(),
        local,
        clock,
        Arc::new(TokioSpawner),
        timer,
    );

    services.set_paused(true);
    let old = services.enqueue_download(download_request("old", "item-old", 1));
    services.sign_out().await.unwrap();

    assert!(services.transfers().is_empty());
    assert!(!services.is_paused(), "sign-out resets the manual pause");
    services.set_paused(false);
    graph.release_downloads(2);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(graph.download_calls(), 0, "old queued rows must not start");

    let new_id = services.enqueue_download(download_request("new", "item-new", 1));
    graph.release_downloads(1);
    let _ = timeout(
        Duration::from_secs(2),
        events.wait_for_transfer_state(&new_id, TransferState::Done),
    )
    .await
    .unwrap();

    let transfers = services.transfers();
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers[0].id, new_id);
    assert_ne!(transfers[0].id, old);
}

#[tokio::test]
async fn app_services_transfer_ids_share_a_sequence_within_the_same_millisecond() {
    let graph = Arc::new(FakeGraph::new(
        test_profile(),
        test_drive(),
        test_item("a", 1),
    ));
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let services = rundrive_application::AppServices::new(
        Arc::new(FakeAuth::default()),
        graph,
        Arc::new(FakeSecrets::default()),
        Arc::new(FakeAccounts::default()),
        events,
        local,
        clock,
        Arc::new(TokioSpawner),
        timer,
    );

    let first = services.next_transfer_id("download");
    let second = services.next_transfer_id("download");
    let third = services.transfer_ids().next("download");

    assert_ne!(first, second);
    assert_ne!(second, third);
    assert_ne!(first, third);
    assert!(first.as_str().starts_with("download-"));
}

#[tokio::test]
async fn unknown_ids_and_invalid_operations_are_ignored() {
    let graph = Arc::new(FakeGraph::new(
        test_profile(),
        test_drive(),
        test_item("a", 1),
    ));
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let clock = Arc::new(ManualClock::default());
    let timer = Arc::new(ManualTimer::default());
    let queue = queue(graph, local, events, clock, timer);

    let unknown = TransferId::new("unknown").unwrap();
    assert!(!queue.cancel_transfer(&unknown));
    assert!(!queue.retry_transfer(&unknown));
    assert_eq!(queue.clear_finished(), 0);
    assert!(queue.transfers().is_empty());
}

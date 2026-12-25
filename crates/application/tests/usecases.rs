mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use rundrive_application::{
    AppEvent, CancelToken, ChunkOutcome, CreateFolder, DownloadFile, DownloadRequest,
    ListChildrenRequest, ListFolder, LoadDrive, RefreshFolder, RestoreSession, SignIn, SignOut,
    TransferIdFactory, UploadFile, UploadRequest,
};
use rundrive_domain::{
    AppError, ItemId, ItemName, LocalPath, RefreshToken, TransferDirection, TransferState,
};
use support::*;

fn token(raw: &str) -> RefreshToken {
    RefreshToken::new(raw).unwrap()
}

fn transfer_states(events: &FakeEvents) -> Vec<TransferState> {
    events
        .events()
        .into_iter()
        .filter_map(|event| match event {
            AppEvent::TransferUpdated { transfer } => Some(transfer.state()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn sign_in_persists_account_and_current_refresh_token() {
    let accounts = Arc::new(FakeAccounts::default());
    let auth = Arc::new(
        FakeAuth::default()
            .with_accounts(accounts.clone())
            .with_sign_in(Ok(()), token("refresh-1")),
    );
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a", 1),
    ));

    let account = SignIn::new(auth.clone(), graph).execute().await.unwrap();

    assert_eq!(accounts.get().unwrap(), account);
    assert_eq!(
        auth.persisted_token(account.id()).unwrap().expose_secret(),
        "refresh-1"
    );
}

#[tokio::test]
async fn a_token_rotated_during_get_me_is_the_one_persisted() {
    let accounts = Arc::new(FakeAccounts::default());
    let auth = Arc::new(
        FakeAuth::default()
            .with_accounts(accounts.clone())
            .with_sign_in(Ok(()), token("refresh-1"))
            .with_current_token(token("refresh-2")),
    );
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a", 1),
    ));

    let account = SignIn::new(auth.clone(), graph).execute().await.unwrap();

    assert_eq!(
        auth.persisted_token(account.id()).unwrap().expose_secret(),
        "refresh-2",
        "the token written must be the one held after /me"
    );
}

#[tokio::test]
async fn sign_in_failure_does_not_persist_anything() {
    let auth =
        Arc::new(FakeAuth::default().with_sign_in(Err(AppError::AuthRequired), token("refresh-1")));
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a", 1),
    ));
    let accounts = Arc::new(FakeAccounts::default());

    let result = SignIn::new(auth.clone(), graph).execute().await;

    assert_eq!(result, Err(AppError::AuthRequired));
    assert!(accounts.get().is_none());
    assert!(auth.persisted_token(test_account().id()).is_none());
}

#[tokio::test]
async fn restore_returns_none_when_no_account_is_stored() {
    let auth = Arc::new(FakeAuth::default());
    let secrets = Arc::new(FakeSecrets::default());
    let accounts = Arc::new(FakeAccounts::default());

    let result = RestoreSession::new(auth.clone(), secrets, accounts)
        .execute()
        .await;

    assert_eq!(result, Ok(None));
    assert!(auth.restored_tokens.lock().unwrap().is_empty());
}

#[tokio::test]
async fn restore_passes_the_stored_token_to_the_gateway() {
    let account = test_account();
    let auth = Arc::new(FakeAuth::default().with_restore(Ok(())));
    let secrets = Arc::new(FakeSecrets::default().with_token(account.id(), token("refresh-1")));
    let accounts = Arc::new(FakeAccounts::default().with_account(account.clone()));

    let result = RestoreSession::new(auth.clone(), secrets.clone(), accounts)
        .execute()
        .await
        .unwrap();

    assert_eq!(result, Some(account.clone()));
    assert_eq!(
        auth.restored_tokens.lock().unwrap()[0].expose_secret(),
        "refresh-1"
    );
    assert_eq!(
        secrets.token(account.id()).unwrap().expose_secret(),
        "refresh-1",
        "the auth gateway owns rotation persistence"
    );
}

#[tokio::test]
async fn restore_with_a_missing_secret_clears_the_stale_account() {
    let auth = Arc::new(FakeAuth::default());
    let secrets = Arc::new(FakeSecrets::default());
    let accounts = Arc::new(FakeAccounts::default().with_account(test_account()));

    let result = RestoreSession::new(auth.clone(), secrets, accounts.clone())
        .execute()
        .await;

    assert_eq!(result, Ok(None));
    assert!(
        accounts.get().is_none(),
        "stale account metadata must be cleared"
    );
    assert!(auth.restored_tokens.lock().unwrap().is_empty());
}

#[tokio::test]
async fn restore_failure_propagates_and_keeps_the_account_for_retry() {
    let account = test_account();
    let auth = Arc::new(FakeAuth::default().with_restore(Err(AppError::AuthRequired)));
    let secrets = Arc::new(FakeSecrets::default().with_token(account.id(), token("refresh-1")));
    let accounts = Arc::new(FakeAccounts::default().with_account(account));

    let result = RestoreSession::new(auth, secrets, accounts.clone())
        .execute()
        .await;

    assert_eq!(result, Err(AppError::AuthRequired));
    assert!(accounts.get().is_some());
}

#[tokio::test]
async fn sign_out_clears_token_and_account() {
    let account = test_account();
    let auth = Arc::new(FakeAuth::default());
    let secrets = Arc::new(FakeSecrets::default().with_token(account.id(), token("refresh-1")));
    let accounts = Arc::new(FakeAccounts::default().with_account(account.clone()));

    SignOut::new(auth.clone(), secrets.clone(), accounts.clone())
        .execute()
        .await
        .unwrap();

    assert!(accounts.get().is_none());
    assert!(secrets.token(account.id()).is_none());
    assert!(auth.sign_out_called.load(Ordering::SeqCst));
}

#[tokio::test]
async fn sign_out_does_not_depend_on_readable_account_metadata() {
    let account = test_account();
    let account_id = account.id().clone();
    let auth = Arc::new(FakeAuth::default());
    let secrets = Arc::new(FakeSecrets::default().with_token(&account_id, token("refresh-1")));
    let accounts = Arc::new(
        FakeAccounts::default()
            .with_account(account)
            .with_load_error(AppError::Io("account.json is corrupt".to_string())),
    );

    let result = SignOut::new(auth.clone(), secrets.clone(), accounts.clone())
        .execute()
        .await;

    assert_eq!(result, Ok(()));
    assert!(
        auth.sign_out_called.load(Ordering::SeqCst),
        "in-memory credentials must be cleared even if metadata cannot load"
    );
    assert!(
        secrets.token(&account_id).is_none(),
        "the service secret is cleared without needing the account id"
    );
    assert!(accounts.get().is_none(), "the account record is removed");
}

#[tokio::test]
async fn sign_out_clears_local_state_even_if_secret_clear_fails() {
    let account = test_account();
    let auth = Arc::new(FakeAuth::default());
    let secrets = Arc::new(FakeSecrets::default().with_token(account.id(), token("refresh-1")));
    *secrets.clear_error.lock().unwrap() = Some(AppError::Io("keyring unavailable".to_string()));
    let accounts = Arc::new(FakeAccounts::default().with_account(account));

    let result = SignOut::new(auth, secrets, accounts.clone())
        .execute()
        .await;

    assert_eq!(result, Err(AppError::Io("keyring unavailable".to_string())));
    assert!(accounts.get().is_none());
}

#[tokio::test]
async fn load_drive_returns_the_default_drive() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a", 1),
    ));
    let drive = LoadDrive::new(graph).execute().await.unwrap();

    assert_eq!(drive, test_drive());
}

#[tokio::test]
async fn load_drive_failure_propagates() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a", 1),
    ));
    *graph.drive_error.lock().unwrap() = Some(AppError::Network("offline".to_string()));

    let result = LoadDrive::new(graph).execute().await;

    assert!(matches!(result, Err(AppError::Network(_))));
}

#[tokio::test]
async fn list_folder_passes_the_opaque_page_token() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a", 1),
    ));
    let request = ListChildrenRequest {
        folder_id: Some(ItemId::new("folder-1").unwrap()),
        page: Some(page_token("next-page")),
    };

    let page = ListFolder::new(graph.clone())
        .execute(request.clone())
        .await
        .unwrap();

    assert_eq!(page.items().len(), 1);
    let listed = graph.listed.lock().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].page.as_ref().unwrap().as_str(), "next-page");
}

#[tokio::test]
async fn refresh_folder_starts_from_the_first_page() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a", 1),
    ));

    RefreshFolder::new(graph.clone())
        .execute(Some(ItemId::new("folder-1").unwrap()))
        .await
        .unwrap();

    let listed = graph.listed.lock().unwrap();
    assert!(listed[0].page.is_none());
}

#[tokio::test]
async fn download_success_streams_commits_and_marks_the_transfer_done() {
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("report.pdf", 6))
            .with_download_chunks(vec![b"abc", b"def"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let request = DownloadRequest {
        item_id: ItemId::new("item-1").unwrap(),
        name: ItemName::new("report.pdf").unwrap(),
        size: 6,
        destination: local_path("/tmp/report.pdf"),
        transfer_id: rundrive_domain::TransferId::new("d1").unwrap(),
        cancel: CancelToken::default(),
    };

    let transfer = DownloadFile::new(graph, local.clone(), events.clone())
        .execute(request)
        .await
        .unwrap();

    assert_eq!(transfer.state(), TransferState::Done);
    assert_eq!(transfer.direction(), TransferDirection::Download);
    assert_eq!(transfer.bytes_done(), 6);
    let sink = local.sink.snapshot();
    assert_eq!(sink.bytes, b"abcdef");
    assert!(sink.finished);
    assert!(!sink.aborted);
    let states = transfer_states(&events);
    assert_eq!(states.first(), Some(&TransferState::Running));
    assert_eq!(states.last(), Some(&TransferState::Done));
}

#[tokio::test]
async fn download_larger_than_the_listing_completes_with_the_actual_byte_count() {
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("report.pdf", 8))
            .with_download_chunks(vec![b"12345678", b"90ab"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let request = DownloadRequest {
        item_id: ItemId::new("item-1").unwrap(),
        name: ItemName::new("report.pdf").unwrap(),
        size: 8,
        destination: local_path("/tmp/report.pdf"),
        transfer_id: rundrive_domain::TransferId::new("d-grown").unwrap(),
        cancel: CancelToken::default(),
    };

    let transfer = DownloadFile::new(graph, local.clone(), events.clone())
        .execute(request)
        .await
        .unwrap();

    assert_eq!(transfer.state(), TransferState::Done);
    assert_eq!(transfer.bytes_done(), 12);
    assert_eq!(transfer.bytes_total(), 8);
    assert_eq!(local.sink.snapshot().bytes, b"1234567890ab");
    let states = transfer_states(&events);
    assert_eq!(states.last(), Some(&TransferState::Done));
}

#[tokio::test]
async fn download_progress_is_throttled_but_always_reports_completion() {
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("many.bin", 1000))
            .with_download_chunks(Vec::new()),
    );
    *graph.download_chunks.lock().unwrap() = (0..1000).map(|_| vec![0x41]).collect();
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let request = DownloadRequest {
        item_id: ItemId::new("item-many").unwrap(),
        name: ItemName::new("many.bin").unwrap(),
        size: 1000,
        destination: local_path("/tmp/many.bin"),
        transfer_id: rundrive_domain::TransferId::new("d-throttle").unwrap(),
        cancel: CancelToken::default(),
    };

    let transfer = DownloadFile::new(graph, local, events.clone())
        .execute(request)
        .await
        .unwrap();

    assert_eq!(transfer.state(), TransferState::Done);
    assert_eq!(transfer.bytes_done(), 1000);
    let updates: Vec<_> = events
        .events()
        .into_iter()
        .filter_map(|event| match event {
            AppEvent::TransferUpdated { transfer } if transfer.id().as_str() == "d-throttle" => {
                Some(transfer)
            }
            _ => None,
        })
        .collect();
    assert!(
        updates.len() < 200,
        "1000 one-byte chunks must not produce 1000 progress events, got {}",
        updates.len()
    );
    assert_eq!(updates.last().unwrap().state(), TransferState::Done);
}

#[tokio::test]
async fn download_progress_updates_carry_a_measured_speed() {
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("many.bin", 1000))
            .with_download_chunks(Vec::new()),
    );
    *graph.download_chunks.lock().unwrap() = (0..1000).map(|_| vec![0x41]).collect();
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let request = DownloadRequest {
        item_id: ItemId::new("item-many").unwrap(),
        name: ItemName::new("many.bin").unwrap(),
        size: 1000,
        destination: local_path("/tmp/many.bin"),
        transfer_id: rundrive_domain::TransferId::new("d-speed").unwrap(),
        cancel: CancelToken::default(),
    };

    DownloadFile::new(graph, local, events.clone())
        .execute(request)
        .await
        .unwrap();

    let updates: Vec<_> = events
        .events()
        .into_iter()
        .filter_map(|event| match event {
            AppEvent::TransferUpdated { transfer } if transfer.id().as_str() == "d-speed" => {
                Some(transfer)
            }
            _ => None,
        })
        .collect();
    assert!(
        updates.iter().any(|transfer| {
            transfer.state() == TransferState::Running
                && transfer.bytes_done() > 0
                && transfer.speed_bps() > 0
        }),
        "running progress updates must include a positive speed: {updates:?}"
    );
    assert!(
        updates
            .last()
            .is_some_and(|transfer| transfer.state() == TransferState::Done),
        "the final event must still be Done"
    );
}

#[tokio::test]
async fn download_failure_aborts_the_partial_file_and_marks_failure() {
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("report.pdf", 6))
            .with_download_chunks(vec![b"abc", b"def"]),
    );
    *graph.fail_after_chunks.lock().unwrap() = Some(1);
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let request = DownloadRequest {
        item_id: ItemId::new("item-1").unwrap(),
        name: ItemName::new("report.pdf").unwrap(),
        size: 6,
        destination: local_path("/tmp/report.pdf"),
        transfer_id: rundrive_domain::TransferId::new("d2").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = DownloadFile::new(graph, local.clone(), events.clone())
        .execute(request)
        .await;

    assert!(matches!(result, Err(AppError::Network(_))));
    let sink = local.sink.snapshot();
    assert!(sink.aborted);
    assert!(!sink.finished);
    assert_eq!(sink.bytes, b"abc");
    let states = transfer_states(&events);
    assert_eq!(states.last(), Some(&TransferState::Failed));
}

#[tokio::test]
async fn download_pre_cancelled_never_touches_the_network_or_disk() {
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("report.pdf", 6))
            .with_download_chunks(vec![b"abc"]),
    );
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    let cancel = CancelToken::default();
    cancel.cancel();
    let request = DownloadRequest {
        item_id: ItemId::new("item-1").unwrap(),
        name: ItemName::new("report.pdf").unwrap(),
        size: 6,
        destination: local_path("/tmp/report.pdf"),
        transfer_id: rundrive_domain::TransferId::new("d3").unwrap(),
        cancel,
    };

    let result = DownloadFile::new(graph.clone(), local.clone(), events.clone())
        .execute(request)
        .await;

    assert_eq!(result, Err(AppError::Cancelled));
    assert!(graph.download_calls.load(Ordering::SeqCst) == 0);
    assert!(local.sinks_created.lock().unwrap().is_empty());
    assert_eq!(transfer_states(&events), vec![TransferState::Cancelled]);
}

#[tokio::test]
async fn download_cancelled_mid_stream_aborts_without_committing() {
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("report.pdf", 6))
            .with_download_chunks(vec![b"abc", b"def"]),
    );
    let cancel = CancelToken::default();
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    *graph.cancel_after_chunks.lock().unwrap() = Some((1, cancel.clone()));
    let request = DownloadRequest {
        item_id: ItemId::new("item-1").unwrap(),
        name: ItemName::new("report.pdf").unwrap(),
        size: 6,
        destination: local_path("/tmp/report.pdf"),
        transfer_id: rundrive_domain::TransferId::new("d4").unwrap(),
        cancel,
    };

    let result = DownloadFile::new(graph, local.clone(), events.clone())
        .execute(request)
        .await;

    assert_eq!(result, Err(AppError::Cancelled));
    let sink = local.sink.snapshot();
    assert!(sink.aborted);
    assert!(!sink.finished);
    let states = transfer_states(&events);
    assert_eq!(states.last(), Some(&TransferState::Cancelled));
}

#[tokio::test]
async fn download_cancelled_on_the_last_chunk_does_not_commit() {
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("report.pdf", 3))
            .with_download_chunks(vec![b"abc"]),
    );
    let cancel = CancelToken::default();
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    *graph.cancel_after_chunks.lock().unwrap() = Some((1, cancel.clone()));
    let request = DownloadRequest {
        item_id: ItemId::new("item-1").unwrap(),
        name: ItemName::new("report.pdf").unwrap(),
        size: 3,
        destination: local_path("/tmp/report.pdf"),
        transfer_id: rundrive_domain::TransferId::new("d-last").unwrap(),
        cancel,
    };

    let result = DownloadFile::new(graph, local.clone(), events.clone())
        .execute(request)
        .await;

    assert_eq!(result, Err(AppError::Cancelled));
    let sink = local.sink.snapshot();
    assert!(sink.aborted);
    assert!(
        !sink.finished,
        "a cancelled download must not commit its sink"
    );
}

#[tokio::test]
async fn download_cancelled_during_a_network_failure_reports_cancelled() {
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("report.pdf", 3))
            .with_download_chunks(vec![b"abc"]),
    );
    let cancel = CancelToken::default();
    let local = Arc::new(FakeLocalFiles::default());
    let events = Arc::new(FakeEvents::default());
    *graph.cancel_after_chunks.lock().unwrap() = Some((1, cancel.clone()));
    *graph.fail_after_chunks.lock().unwrap() = Some(1);
    let request = DownloadRequest {
        item_id: ItemId::new("item-1").unwrap(),
        name: ItemName::new("report.pdf").unwrap(),
        size: 3,
        destination: local_path("/tmp/report.pdf"),
        transfer_id: rundrive_domain::TransferId::new("d-race").unwrap(),
        cancel,
    };

    let result = DownloadFile::new(graph, local.clone(), events.clone())
        .execute(request)
        .await;

    assert_eq!(result, Err(AppError::Cancelled));
    assert!(!local.sink.snapshot().finished);
    assert_eq!(
        transfer_states(&events).last(),
        Some(&TransferState::Cancelled)
    );
}

#[tokio::test]
async fn small_upload_uses_simple_upload_and_emits_completion() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a.txt", 5),
    ));
    let local = Arc::new(FakeLocalFiles::default().with_source("/tmp/a.txt", b"hello".to_vec()));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("a.txt").unwrap(),
        source: LocalPath::new("/tmp/a.txt".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u1").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph.clone(), local, events.clone(), Arc::new(NoWaitTimer))
        .execute(request)
        .await
        .unwrap();

    assert_eq!(result.item.name(), "a.txt");
    let calls = graph.upload_small_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.as_str(), "a.txt");
    assert_eq!(calls[0].1, b"hello");
    assert_eq!(graph.sessions_created.load(Ordering::SeqCst), 0);
    let states = transfer_states(&events);
    assert_eq!(states.first(), Some(&TransferState::Running));
    assert_eq!(states.last(), Some(&TransferState::Done));
    assert_eq!(result.transfer.direction(), TransferDirection::Upload);
}

#[tokio::test]
async fn small_upload_emits_streamed_progress_and_speed() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("hello.txt", 100),
    ));
    let local = Arc::new(FakeLocalFiles::default().with_source("/tmp/hello.txt", vec![7u8; 100]));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("hello.txt").unwrap(),
        source: LocalPath::new("/tmp/hello.txt".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u-small-progress").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph, local, events.clone(), Arc::new(NoWaitTimer))
        .execute(request)
        .await
        .unwrap();

    assert_eq!(result.transfer.state(), TransferState::Done);
    let updates: Vec<_> = events
        .events()
        .into_iter()
        .filter_map(|event| match event {
            AppEvent::TransferUpdated { transfer }
                if transfer.id().as_str() == "u-small-progress" =>
            {
                Some(transfer)
            }
            _ => None,
        })
        .collect();
    assert!(
        updates.iter().any(|transfer| {
            transfer.state() == TransferState::Running
                && transfer.bytes_done() > 0
                && transfer.speed_bps() > 0
        }),
        "streamed upload bytes and speed must be emitted while still running: {updates:?}"
    );
    assert!(
        updates
            .last()
            .is_some_and(|transfer| transfer.state() == TransferState::Done),
        "the last event must remain Done"
    );
}

#[tokio::test]
async fn a_failed_simple_upload_keeps_partial_progress() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("hello.txt", 100),
    ));
    *graph.upload_small_error.lock().unwrap() = Some(AppError::Network("reset".to_string()));
    let local = Arc::new(FakeLocalFiles::default().with_source("/tmp/hello.txt", vec![7u8; 100]));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("hello.txt").unwrap(),
        source: LocalPath::new("/tmp/hello.txt".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u-small-fail").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph, local, events.clone(), Arc::new(NoWaitTimer))
        .execute(request)
        .await;
    assert!(matches!(result, Err(AppError::Network(_))));

    let updates: Vec<_> = events
        .events()
        .into_iter()
        .filter_map(|event| match event {
            AppEvent::TransferUpdated { transfer } if transfer.id().as_str() == "u-small-fail" => {
                Some(transfer)
            }
            _ => None,
        })
        .collect();
    assert!(
        updates
            .iter()
            .any(|transfer| transfer.state() == TransferState::Running
                && transfer.bytes_done() == 50),
        "partial progress must be reported before the failure: {updates:?}"
    );
    let last = updates.last().unwrap();
    assert_eq!(last.state(), TransferState::Failed);
    assert_eq!(last.bytes_done(), 50);
}

#[tokio::test]
async fn a_late_simple_upload_progress_callback_cannot_resurrect_a_done_transfer() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("hello.txt", 100),
    ));
    let local = Arc::new(FakeLocalFiles::default().with_source("/tmp/hello.txt", vec![7u8; 100]));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("hello.txt").unwrap(),
        source: LocalPath::new("/tmp/hello.txt".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u-small-late").unwrap(),
        cancel: CancelToken::default(),
    };

    UploadFile::new(graph.clone(), local, events.clone(), Arc::new(NoWaitTimer))
        .execute(request)
        .await
        .unwrap();
    let before = events.events().len();
    let callback = graph
        .retained_upload_progress
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    callback(75);
    callback(100);

    assert_eq!(
        events.events().len(),
        before,
        "a late progress callback must not emit after Done"
    );
    let last = events
        .events()
        .into_iter()
        .rev()
        .find_map(|event| match event {
            AppEvent::TransferUpdated { transfer } if transfer.id().as_str() == "u-small-late" => {
                Some(transfer)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(last.state(), TransferState::Done);
}

#[tokio::test]
async fn large_upload_uses_a_session_and_sequential_chunks() {
    let size = rundrive_application::SIMPLE_UPLOAD_LIMIT + 1;
    let data = vec![7u8; size as usize];
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("big.bin", size),
    ));
    *graph.upload_total.lock().unwrap() = size;
    let local = Arc::new(FakeLocalFiles::default().with_source("/tmp/big.bin", data));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("big.bin").unwrap(),
        source: LocalPath::new("/tmp/big.bin".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u2").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph.clone(), local, events.clone(), Arc::new(NoWaitTimer))
        .execute(request)
        .await
        .unwrap();

    assert_eq!(result.transfer.state(), TransferState::Done);
    assert_eq!(result.transfer.bytes_done(), size);
    assert_eq!(graph.sessions_created.load(Ordering::SeqCst), 1);
    let chunks = graph.chunk_calls.lock().unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0], (0u64, rundrive_application::UPLOAD_CHUNK_SIZE));
    assert_eq!(
        chunks[1],
        (rundrive_application::UPLOAD_CHUNK_SIZE as u64, 1)
    );
    let updates: Vec<_> = events
        .events()
        .into_iter()
        .filter_map(|event| match event {
            AppEvent::TransferUpdated { transfer } if transfer.id().as_str() == "u2" => {
                Some(transfer)
            }
            _ => None,
        })
        .collect();
    assert!(
        updates.iter().any(|transfer| {
            transfer.state() == TransferState::Running
                && transfer.bytes_done() > 0
                && transfer.speed_bps() > 0
        }),
        "upload-session progress must include a measured speed: {updates:?}"
    );
    assert!(graph.upload_small_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_rate_limited_chunk_is_reused_instead_of_restarting_the_session() {
    let size = rundrive_application::SIMPLE_UPLOAD_LIMIT + 1;
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("big.bin", size))
            .with_chunk_outcomes(vec![Err(AppError::Busy {
                retry_after_secs: Some(2),
            })]),
    );
    *graph.upload_total.lock().unwrap() = size;
    let local =
        Arc::new(FakeLocalFiles::default().with_source("/tmp/big.bin", vec![0u8; size as usize]));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("big.bin").unwrap(),
        source: LocalPath::new("/tmp/big.bin".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u-busy").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph.clone(), local, events, Arc::new(NoWaitTimer))
        .execute(request)
        .await
        .unwrap();

    assert_eq!(result.transfer.state(), TransferState::Done);
    assert_eq!(
        graph.sessions_created.load(Ordering::SeqCst),
        1,
        "the same upload session must survive a rate-limited chunk"
    );
    let chunks = graph.chunk_calls.lock().unwrap();
    assert_eq!(chunks[0].0, 0);
    assert_eq!(
        chunks[1].0, 0,
        "the rejected chunk is retried at its offset"
    );
}

#[tokio::test]
async fn a_chunk_gives_up_after_bounded_rate_limit_retries() {
    let size = rundrive_application::SIMPLE_UPLOAD_LIMIT + 1;
    let busy = || {
        Err(AppError::Busy {
            retry_after_secs: Some(1),
        })
    };
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("big.bin", size))
            .with_chunk_outcomes(vec![busy(), busy(), busy(), busy()]),
    );
    *graph.upload_total.lock().unwrap() = size;
    let local =
        Arc::new(FakeLocalFiles::default().with_source("/tmp/big.bin", vec![0u8; size as usize]));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("big.bin").unwrap(),
        source: LocalPath::new("/tmp/big.bin".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u-busy-exhausted").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph.clone(), local, events, Arc::new(NoWaitTimer))
        .execute(request)
        .await;

    assert!(matches!(result, Err(AppError::Busy { .. })));
    assert_eq!(
        graph.chunk_calls.lock().unwrap().len(),
        4,
        "three in-place retries plus the original attempt"
    );
    assert_eq!(graph.sessions_cancelled.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancelling_during_a_rate_limit_pause_stops_before_resending() {
    let size = rundrive_application::SIMPLE_UPLOAD_LIMIT + 1;
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("big.bin", size))
            .with_chunk_outcomes(vec![Err(AppError::Busy {
                retry_after_secs: Some(30),
            })]),
    );
    *graph.upload_total.lock().unwrap() = size;
    let local =
        Arc::new(FakeLocalFiles::default().with_source("/tmp/big.bin", vec![0u8; size as usize]));
    let events = Arc::new(FakeEvents::default());
    let timer = Arc::new(ManualTimer::default());
    let cancel = CancelToken::default();
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("big.bin").unwrap(),
        source: LocalPath::new("/tmp/big.bin".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u-cancel-pause").unwrap(),
        cancel: cancel.clone(),
    };

    let upload = {
        let graph = graph.clone();
        let timer = timer.clone();
        let events = events.clone();
        tokio::spawn(async move {
            UploadFile::new(graph, local, events, timer)
                .execute(request)
                .await
        })
    };
    timer.wait_until_sleeping(1).await;
    cancel.cancel();
    timer.release();

    assert_eq!(upload.await.unwrap(), Err(AppError::Cancelled));
    assert_eq!(
        graph.chunk_calls.lock().unwrap().len(),
        1,
        "the chunk must not be sent again after cancellation"
    );
    assert_eq!(graph.sessions_cancelled.load(Ordering::SeqCst), 1);
    assert_eq!(
        transfer_states(&events).last(),
        Some(&TransferState::Cancelled)
    );
}

#[tokio::test]
async fn cancelling_a_session_upload_cancels_the_remote_session() {
    let size = rundrive_application::SIMPLE_UPLOAD_LIMIT + 1;
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("big.bin", size),
    ));
    *graph.upload_total.lock().unwrap() = size;
    let cancel = CancelToken::default();
    *graph.session_cancel_token.lock().unwrap() = Some(cancel.clone());
    *graph.cancel_after_upload_chunks.lock().unwrap() = Some(1);
    let local =
        Arc::new(FakeLocalFiles::default().with_source("/tmp/big.bin", vec![0u8; size as usize]));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("big.bin").unwrap(),
        source: LocalPath::new("/tmp/big.bin".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u3").unwrap(),
        cancel,
    };

    let result = UploadFile::new(graph.clone(), local, events.clone(), Arc::new(NoWaitTimer))
        .execute(request)
        .await;

    assert_eq!(result, Err(AppError::Cancelled));
    assert_eq!(graph.sessions_cancelled.load(Ordering::SeqCst), 1);
    let states = transfer_states(&events);
    assert_eq!(states.last(), Some(&TransferState::Cancelled));
}

#[tokio::test]
async fn expired_upload_session_restarts_from_zero_once() {
    let size = rundrive_application::SIMPLE_UPLOAD_LIMIT + 1;
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("big.bin", size))
            .with_chunk_outcomes(vec![Err(AppError::UploadSessionExpired)]),
    );
    *graph.upload_total.lock().unwrap() = size;
    let local =
        Arc::new(FakeLocalFiles::default().with_source("/tmp/big.bin", vec![0u8; size as usize]));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("big.bin").unwrap(),
        source: LocalPath::new("/tmp/big.bin".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u4").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph.clone(), local.clone(), events, Arc::new(NoWaitTimer))
        .execute(request)
        .await
        .unwrap();

    assert_eq!(result.transfer.state(), TransferState::Done);
    assert_eq!(graph.sessions_created.load(Ordering::SeqCst), 2);
    let chunks = graph.chunk_calls.lock().unwrap();
    assert_eq!(chunks[0].0, 0);
    assert_eq!(chunks[1].0, 0);
    assert_eq!(chunks[2].0, rundrive_application::UPLOAD_CHUNK_SIZE as u64);
    assert_eq!(local.opened.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn expired_session_mid_upload_rewinds_progress_and_cancels_the_old_session() {
    let chunk = rundrive_application::UPLOAD_CHUNK_SIZE as u64;
    let size = chunk * 2 + 8;
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("big.bin", size))
            .with_chunk_outcomes(vec![
                Ok(ChunkOutcome::InProgress { next_offset: None }),
                Ok(ChunkOutcome::InProgress { next_offset: None }),
                Err(AppError::UploadSessionExpired),
            ]),
    );
    *graph.upload_total.lock().unwrap() = size;
    let local =
        Arc::new(FakeLocalFiles::default().with_source("/tmp/big.bin", vec![0u8; size as usize]));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("big.bin").unwrap(),
        source: LocalPath::new("/tmp/big.bin".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u-rewind").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(
        graph.clone(),
        local.clone(),
        events.clone(),
        Arc::new(NoWaitTimer),
    )
    .execute(request)
    .await
    .unwrap();

    assert_eq!(result.transfer.state(), TransferState::Done);
    assert_eq!(result.transfer.bytes_done(), size);
    assert_eq!(graph.sessions_created.load(Ordering::SeqCst), 2);
    assert_eq!(
        graph.sessions_cancelled.load(Ordering::SeqCst),
        1,
        "the expired session must be cancelled exactly once"
    );
    assert_eq!(local.opened.lock().unwrap().len(), 2);
    assert_eq!(graph.chunk_calls.lock().unwrap().len(), 6);
    let states = transfer_states(&events);
    assert_eq!(states.last(), Some(&TransferState::Done));
}

#[tokio::test]
async fn upload_session_seeks_the_source_to_the_range_requested_by_graph() {
    let chunk = rundrive_application::UPLOAD_CHUNK_SIZE as u64;
    let size = chunk * 2 + 16;
    let data: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
    let first_ahead = 5u64;
    let second_ahead = chunk + 7;
    let rewind_to = 3u64;
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("big.bin", size))
            .with_chunk_outcomes(vec![
                Ok(ChunkOutcome::InProgress {
                    next_offset: Some(first_ahead),
                }),
                Ok(ChunkOutcome::InProgress {
                    next_offset: Some(second_ahead),
                }),
                Ok(ChunkOutcome::InProgress {
                    next_offset: Some(rewind_to),
                }),
                Ok(ChunkOutcome::Complete(test_item("big.bin", size))),
            ]),
    );
    *graph.upload_total.lock().unwrap() = size;
    let local = Arc::new(FakeLocalFiles::default().with_source("/tmp/big.bin", data.clone()));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("big.bin").unwrap(),
        source: LocalPath::new("/tmp/big.bin".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u-seek").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph.clone(), local.clone(), events, Arc::new(NoWaitTimer))
        .execute(request)
        .await
        .unwrap();

    assert_eq!(result.transfer.state(), TransferState::Done);
    assert_eq!(result.transfer.bytes_done(), size);
    assert_eq!(
        *local.source_seeks.lock().unwrap(),
        vec![0, first_ahead, second_ahead, rewind_to]
    );

    let sent = graph.chunk_data.lock().unwrap().clone();
    assert_eq!(sent.len(), 4);
    for (offset, bytes) in sent {
        let start = offset as usize;
        let end = start + bytes.len();
        assert_eq!(
            bytes,
            data[start..end],
            "chunk at offset {offset} must match the source range sent in Content-Range"
        );
    }
}

#[tokio::test]
async fn invalid_upload_names_are_rejected_before_touching_disk_or_network() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a.txt", 5),
    ));
    let local = Arc::new(FakeLocalFiles::default().with_source("/tmp/a:b.txt", b"hello".to_vec()));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("a:b.txt").unwrap(),
        source: LocalPath::new("/tmp/a:b.txt".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u-invalid").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph.clone(), local.clone(), events, Arc::new(NoWaitTimer))
        .execute(request)
        .await;

    assert!(matches!(result, Err(AppError::Domain(_))));
    assert!(local.opened.lock().unwrap().is_empty());
    assert!(graph.upload_small_calls.lock().unwrap().is_empty());
    assert_eq!(graph.sessions_created.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_chunk_that_reports_no_progress_fails_with_a_protocol_error() {
    let size = rundrive_application::SIMPLE_UPLOAD_LIMIT + 1;
    let graph = Arc::new(
        FakeGraph::new(test_account(), test_drive(), test_item("big.bin", size))
            .with_chunk_outcomes(vec![Ok(ChunkOutcome::InProgress {
                next_offset: Some(0),
            })]),
    );
    *graph.upload_total.lock().unwrap() = size;
    let local =
        Arc::new(FakeLocalFiles::default().with_source("/tmp/big.bin", vec![0u8; size as usize]));
    let events = Arc::new(FakeEvents::default());
    let request = UploadRequest {
        parent_id: ItemId::new("folder-1").unwrap(),
        name: ItemName::new("big.bin").unwrap(),
        source: LocalPath::new("/tmp/big.bin".into()).unwrap(),
        transfer_id: rundrive_domain::TransferId::new("u5").unwrap(),
        cancel: CancelToken::default(),
    };

    let result = UploadFile::new(graph.clone(), local, events.clone(), Arc::new(NoWaitTimer))
        .execute(request)
        .await;

    assert!(matches!(result, Err(AppError::Protocol(_))));
    assert_eq!(graph.sessions_cancelled.load(Ordering::SeqCst), 1);
    let states = transfer_states(&events);
    assert_eq!(states.last(), Some(&TransferState::Failed));
}

#[tokio::test]
async fn create_folder_delegates_to_the_gateway() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a", 1),
    ));
    let folder = CreateFolder::new(graph.clone())
        .execute(
            ItemId::new("parent-1").unwrap(),
            ItemName::new("Reports").unwrap(),
        )
        .await
        .unwrap();

    assert!(folder.is_folder());
    assert_eq!(folder.name(), "New folder");
    let calls = graph.folder_calls.lock().unwrap();
    assert_eq!(calls[0].0.as_str(), "parent-1");
    assert_eq!(calls[0].1.as_str(), "Reports");
}

#[tokio::test]
async fn create_folder_rejects_names_that_are_invalid_for_onedrive() {
    let graph = Arc::new(FakeGraph::new(
        test_account(),
        test_drive(),
        test_item("a", 1),
    ));

    let result = CreateFolder::new(graph.clone())
        .execute(
            ItemId::new("parent-1").unwrap(),
            ItemName::new("a:b").unwrap(),
        )
        .await;

    assert!(matches!(result, Err(AppError::Domain(_))));
    assert!(graph.folder_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn transfer_id_factory_generates_unique_prefixed_ids() {
    let clock = Arc::new(FakeClock::default());
    let factory = TransferIdFactory::new(clock);

    let first = factory.next("download");
    let second = factory.next("download");

    assert!(first.as_str().starts_with("download-"));
    assert!(second.as_str().starts_with("download-"));
    assert_ne!(first, second);

    // A malformed prefix is sanitized, never silently replaced by a different id.
    let sanitized = factory.next("bad prefix\twith/separators");
    assert!(sanitized.as_str().starts_with("badprefixwithseparators-"));
}

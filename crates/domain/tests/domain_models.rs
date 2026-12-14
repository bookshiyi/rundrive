use std::path::PathBuf;

use rundrive_domain::{
    Account, AccountId, AccountType, AppError, DomainError, DriveId, FolderPage, ItemId, ItemKind,
    ItemName, LocalPath, PageToken, RemotePath, Transfer, TransferDirection, TransferId,
    TransferState,
};

#[test]
fn account_id_trims_and_rejects_invalid_values() {
    assert!(AccountId::new("").is_err());
    assert!(AccountId::new("   ").is_err());
    assert!(AccountId::new("abc\0def").is_err());
    assert_eq!(AccountId::new(" abc ").unwrap().as_str(), "abc");
    assert_eq!(AccountId::new("a".repeat(128)).unwrap().as_str().len(), 128);
    assert!(AccountId::new("a".repeat(129)).is_err());
}

#[test]
fn drive_and_item_ids_reject_empty_values() {
    assert!(DriveId::new("").is_err());
    assert!(ItemId::new(" ").is_err());
    assert_eq!(DriveId::new("d1").unwrap().as_str(), "d1");
    assert_eq!(ItemId::new("i1").unwrap().as_str(), "i1");
}

#[test]
fn page_token_is_opaque_and_non_empty() {
    assert!(PageToken::new("").is_err());
    assert!(PageToken::new("  ").is_err());
    let token =
        PageToken::new("https://graph.microsoft.com/v1.0/me/drive/root/children?$skiptoken=abc")
            .unwrap();
    assert!(token.as_str().contains("$skiptoken"));
}

#[test]
fn item_name_rejects_path_traversal_and_separators() {
    assert!(ItemName::new("").is_err());
    assert!(ItemName::new("   ").is_err());
    assert!(ItemName::new(".").is_err());
    assert!(ItemName::new("..").is_err());
    assert!(ItemName::new("a/b").is_err());
    assert!(ItemName::new("a\\b").is_err());
    assert!(ItemName::new("a\0b").is_err());
    assert!(ItemName::new("a".repeat(256)).is_err());

    assert_eq!(ItemName::new("report.pdf").unwrap().as_str(), "report.pdf");
    assert_eq!(
        ItemName::new("Ünïcode 2026.txt").unwrap().as_str(),
        "Ünïcode 2026.txt"
    );
}

#[test]
fn listing_names_stay_permissive_but_uploads_reject_onedrive_rules() {
    // Names that already exist remotely must remain parseable when listing.
    let parseable = ItemName::new("a:b.txt").unwrap();
    assert_eq!(parseable.as_str(), "a:b.txt");
    assert!(parseable.validate_for_upload().is_err());

    for name in [
        "star*.txt",
        "question?.txt",
        "quote\".txt",
        "less<.txt",
        "greater>.txt",
        "pipe|.txt",
        "trailing.",
        "trailing ",
        "CON",
        "con.txt",
        "PRN",
        "AUX",
        "NUL",
        "COM1",
        "LPT9",
    ] {
        let name = ItemName::new(name).unwrap();
        assert!(
            name.validate_for_upload().is_err(),
            "{} should be invalid for upload",
            name.as_str()
        );
    }

    for name in ["report.pdf", "Ünïcode 2026.txt", "COM0", "LPT10", ".hidden"] {
        ItemName::new(name)
            .unwrap()
            .validate_for_upload()
            .unwrap_or_else(|error| panic!("{name} should be valid for upload: {error}"));
    }
}

#[test]
fn remote_path_is_normalized_and_never_escapes_root() {
    let root = RemotePath::root();
    assert!(root.is_root());
    assert_eq!(root.to_string(), "/");

    let path = RemotePath::parse("/Documents/2026/report.pdf").unwrap();
    assert!(!path.is_root());
    assert_eq!(path.segments().len(), 3);
    assert_eq!(path.to_string(), "/Documents/2026/report.pdf");
    assert_eq!(path.parent().unwrap().to_string(), "/Documents/2026");
    assert_eq!(
        path.child(&ItemName::new("next.txt").unwrap()).to_string(),
        "/Documents/2026/report.pdf/next.txt"
    );

    assert!(RemotePath::parse("").is_err());
    assert!(RemotePath::parse("Documents//x").is_err());
    assert!(RemotePath::parse("/../x").is_err());
    assert!(RemotePath::parse("/a/./b").is_err());
    assert!(RemotePath::parse("a/b").is_err());
    assert_eq!(
        RemotePath::parse("/Documents")
            .unwrap()
            .parent()
            .unwrap()
            .to_string(),
        "/"
    );
}

#[test]
fn local_path_is_validated() {
    assert!(LocalPath::new(PathBuf::new()).is_err());
    let path = LocalPath::new(PathBuf::from("/home/user/report.pdf")).unwrap();
    assert_eq!(
        path.as_path(),
        std::path::Path::new("/home/user/report.pdf")
    );
    assert_eq!(path.file_name(), Some("report.pdf"));
}

#[test]
fn folder_page_exposes_pagination_state() {
    let page = FolderPage::new(Vec::new(), Some(PageToken::new("next").unwrap()));
    assert!(page.has_more());
    assert!(page.items().is_empty());
    assert_eq!(page.next_page_token().unwrap().as_str(), "next");

    let last = FolderPage::new(Vec::new(), None);
    assert!(!last.has_more());
    assert!(last.next_page_token().is_none());
}

#[test]
fn account_requires_display_name_and_personal_type() {
    let id = AccountId::new("account-1").unwrap();
    let account = Account::new(
        id.clone(),
        "Ada Lovelace".to_string(),
        AccountType::Personal,
        "consumers".to_string(),
    )
    .unwrap();
    assert_eq!(account.id(), &id);
    assert_eq!(account.display_name(), "Ada Lovelace");
    assert_eq!(account.account_type(), AccountType::Personal);

    assert!(
        Account::new(
            id,
            "".to_string(),
            AccountType::Personal,
            "consumers".to_string()
        )
        .is_err()
    );
}

#[test]
fn drive_exposes_the_root_item_id() {
    let drive = rundrive_domain::Drive::new(
        DriveId::new("drive-1").unwrap(),
        "personal".to_string(),
        ItemId::new("root-item-1").unwrap(),
        Some(rundrive_domain::DriveQuota::new(100, 10, 90)),
    );
    assert_eq!(drive.root_item_id().as_str(), "root-item-1");
    assert_eq!(drive.id().as_str(), "drive-1");
}

#[test]
fn drive_item_kind_helpers_work() {
    let folder = rundrive_domain::DriveItem::folder(
        ItemId::new("f1").unwrap(),
        None,
        ItemName::new("Documents").unwrap(),
        chrono::Utc::now(),
    );
    assert!(folder.is_folder());
    assert_eq!(folder.kind(), ItemKind::Folder);

    let file = rundrive_domain::DriveItem::file(
        ItemId::new("x1").unwrap(),
        None,
        ItemName::new("report.pdf").unwrap(),
        1024,
        chrono::Utc::now(),
    );
    assert!(!file.is_folder());
    assert_eq!(file.size(), 1024);
}

#[test]
fn transfer_follows_the_documented_state_machine() {
    let id = TransferId::new("t1").unwrap();
    let mut transfer = Transfer::new(
        id,
        TransferDirection::Download,
        Some(ItemId::new("i1").unwrap()),
        ItemName::new("report.pdf").unwrap(),
        100,
    );

    assert_eq!(transfer.state(), TransferState::Queued);
    transfer.start().unwrap();
    assert_eq!(transfer.state(), TransferState::Running);
    transfer.advance(40).unwrap();
    assert_eq!(transfer.bytes_done(), 40);
    assert!(
        transfer.advance(61).is_err(),
        "progress must not exceed total"
    );

    transfer.pause().unwrap();
    assert!(
        transfer.advance(1).is_err(),
        "paused transfers do not advance"
    );

    transfer.start().unwrap();
    transfer.fail("network reset").unwrap();
    assert_eq!(transfer.state(), TransferState::Failed);
    assert_eq!(transfer.error(), Some("network reset"));

    transfer.retry().unwrap();
    assert_eq!(transfer.state(), TransferState::Queued);
    assert_eq!(transfer.error(), None);

    transfer.start().unwrap();
    transfer.complete().unwrap();
    assert_eq!(transfer.state(), TransferState::Done);
    assert_eq!(transfer.progress_percent(), 100);

    assert!(transfer.cancel().is_err(), "done is terminal");
    assert!(transfer.start().is_err(), "done is terminal");
}

#[test]
fn transfer_cancellation_is_terminal_and_progress_is_saturating() {
    let mut transfer = Transfer::new(
        TransferId::new("t2").unwrap(),
        TransferDirection::Upload,
        None,
        ItemName::new("a.bin").unwrap(),
        0,
    );
    transfer.start().unwrap();
    transfer.advance(0).unwrap();
    assert_eq!(transfer.progress_percent(), 0);
    transfer.cancel().unwrap();
    assert_eq!(transfer.state(), TransferState::Cancelled);
    assert!(transfer.start().is_err());
    assert!(transfer.retry().is_err());
}

#[test]
fn invalid_transitions_are_rejected() {
    let mut transfer = Transfer::new(
        TransferId::new("t3").unwrap(),
        TransferDirection::Download,
        None,
        ItemName::new("a.bin").unwrap(),
        10,
    );
    assert!(transfer.pause().is_err(), "queued transfer cannot pause");
    assert!(
        transfer.complete().is_err(),
        "queued transfer cannot complete"
    );
    assert!(
        transfer.fail("nope").is_err(),
        "queued transfer cannot fail"
    );
}

#[test]
fn app_error_display_is_safe_and_actionable() {
    let auth = AppError::AuthRequired;
    assert!(auth.to_string().contains("sign in"));

    let domain = AppError::Domain(DomainError::EmptyId("account id"));
    assert!(domain.to_string().contains("account id"));

    let busy = AppError::Busy {
        retry_after_secs: Some(12),
    };
    assert!(busy.to_string().contains("12"));

    let cancelled = AppError::Cancelled;
    assert_eq!(cancelled.to_string(), "operation cancelled");

    let config = AppError::Configuration("client id is not configured");
    assert!(config.to_string().contains("client id"));
}

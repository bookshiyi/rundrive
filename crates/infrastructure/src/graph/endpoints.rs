use rundrive_domain::{DriveId, ItemId, ItemName};

/// Fields requested for every `DriveItem` response.
pub const ITEM_SELECT: &str =
    "id,name,size,lastModifiedDateTime,eTag,cTag,folder,file,parentReference,webUrl";
pub const ME_SELECT: &str = "id,displayName,userPrincipalName";
pub const DRIVE_SELECT: &str = "id,driveType,quota,owner";
pub const ROOT_SELECT: &str = "id";
pub const CHILDREN_TOP: &str = "200";

fn base(base_url: &str) -> &str {
    base_url.trim_end_matches('/')
}

fn encode(segment: &str) -> String {
    let mut url = url::Url::parse("http://localhost/").expect("static URL is valid");
    url.path_segments_mut()
        .expect("base URL supports path segments")
        .push(segment);
    url.path().trim_start_matches('/').to_string()
}

pub fn me(base_url: &str) -> String {
    format!("{}/me", base(base_url))
}

pub fn drive(base_url: &str) -> String {
    format!("{}/me/drive", base(base_url))
}

/// The default drive root item, used to obtain the root folder id.
pub fn default_drive_root(base_url: &str) -> String {
    format!("{}/me/drive/root", base(base_url))
}

pub fn root_children(base_url: &str) -> String {
    format!("{}/me/drive/root/children", base(base_url))
}

pub fn item_children(base_url: &str, folder_id: &ItemId) -> String {
    format!(
        "{}/me/drive/items/{}/children",
        base(base_url),
        encode(folder_id.as_str())
    )
}

pub fn item_content(base_url: &str, item_id: &ItemId) -> String {
    format!(
        "{}/me/drive/items/{}/content",
        base(base_url),
        encode(item_id.as_str())
    )
}

pub fn simple_upload(base_url: &str, parent_id: &ItemId, name: &ItemName) -> String {
    format!(
        "{}/me/drive/items/{}:/{}:/content",
        base(base_url),
        encode(parent_id.as_str()),
        encode(name.as_str())
    )
}

pub fn create_upload_session(base_url: &str, parent_id: &ItemId, name: &ItemName) -> String {
    format!(
        "{}/me/drive/items/{}:/{}:/createUploadSession",
        base(base_url),
        encode(parent_id.as_str()),
        encode(name.as_str())
    )
}

pub fn create_folder(base_url: &str, parent_id: &ItemId) -> String {
    format!(
        "{}/me/drive/items/{}/children",
        base(base_url),
        encode(parent_id.as_str())
    )
}

/// Used only when constructing the default drive endpoint from a `DriveId`
/// (kept for future multi-drive support without changing call sites).
pub fn drive_root(base_url: &str, drive_id: &DriveId) -> String {
    format!(
        "{}/drives/{}/root/children",
        base(base_url),
        encode(drive_id.as_str())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_percent_encoded_in_upload_paths() {
        let parent = ItemId::new("folder-1").unwrap();
        let name = ItemName::new("hello world #1.txt").unwrap();
        assert_eq!(
            simple_upload("https://graph.example/v1.0", &parent, &name),
            "https://graph.example/v1.0/me/drive/items/folder-1:/hello%20world%20%231.txt:/content"
        );
        assert!(
            create_upload_session("https://graph.example/v1.0", &parent, &name)
                .ends_with("/createUploadSession")
        );
    }

    #[test]
    fn trailing_slashes_in_the_base_url_are_ignored() {
        assert_eq!(
            me("https://graph.example/v1.0/"),
            "https://graph.example/v1.0/me"
        );
    }
}

//! Local drafts and public references for released workspace files.

use flowy_pa_harness::Asset;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetRef {
    pub parent_id: String,
    pub asset_id: String,
    pub task_id: String,
    pub revision: String,
    pub name: String,
    pub media_type: String,
    pub sha256: String,
}

impl AssetRef {
    pub fn new(parent_id: &str, asset: &Asset) -> Self {
        Self {
            parent_id: parent_id.to_owned(),
            asset_id: asset.id.clone(),
            task_id: asset.task.clone(),
            revision: asset.revision.to_string(),
            name: asset.name.clone(),
            media_type: media_type(&asset.name).to_owned(),
            sha256: asset.sha256.clone(),
        }
    }
}

fn media_type(name: &str) -> &'static str {
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("md" | "markdown") => "text/markdown",
        Some("txt") => "text/plain",
        Some("html" | "htm") => "text/html",
        _ => "application/octet-stream",
    }
}

mod drafts;
pub use drafts::{
    MAX_UPLOAD, ParseState, Selection, Upload, UploadError, UploadState,
    Uploads,
};

mod library;
pub use library::LibraryItem;
#[cfg(test)]
mod tests;
const PREVIEW_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Preview<T> {
    #[serde(rename = "ref")]
    pub reference: T,
    pub text: String,
}

pub(crate) fn preview_text(
    name: &str,
    bytes: &[u8],
) -> Result<String, UploadError> {
    if bytes.len() > PREVIEW_BYTES {
        return Err(UploadError::PreviewLimit);
    }
    let valid =
        std::str::from_utf8(bytes).map_err(|_| UploadError::Unsupported)?;
    if valid.contains('\0') {
        return Err(UploadError::Unsupported);
    }
    match media_type(name) {
        "text/plain" | "text/markdown" => Ok(valid.to_owned()),
        "text/html" => crate::client::static_html(valid)
            .map_err(|_| UploadError::Unsupported),
        _ => Err(UploadError::Unsupported),
    }
}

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

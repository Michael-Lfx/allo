use super::ParseState;
use super::{AssetRef, Preview, Upload, UploadError, Uploads, preview_text};
use flowy_pa_harness::{Harness, Snapshot};
use serde::Serialize;
use std::collections::HashSet;

impl Uploads {
    pub fn open(
        &self,
        h: &Harness,
        message_id: &str,
        upload_id: &str,
    ) -> Result<Preview<Upload>, UploadError> {
        let view = h.snapshot().map_err(|_| UploadError::Unavailable)?;
        self.open_from(&view, message_id, upload_id)
    }

    pub(crate) fn open_from(
        &self,
        view: &Snapshot,
        message_id: &str,
        upload_id: &str,
    ) -> Result<Preview<Upload>, UploadError> {
        let expected = view
            .messages
            .iter()
            .find(|m| m.id == message_id)
            .and_then(|m| {
                m.upload_ids
                    .iter()
                    .zip(m.upload_names.iter().zip(&m.upload_sha256))
                    .find(|(id, _)| *id == upload_id)
            })
            .map(|(_, (name, hash))| (name.as_str(), hash.as_str()))
            .ok_or(UploadError::NotFound)?;
        let (reference, bytes, _) =
            self.checked_copy(upload_id, Some(expected))?;
        let text = preview_text(&reference.name, &bytes)?;
        Ok(Preview { reference, text })
    }

    pub fn asset_open(
        &self,
        h: &Harness,
        parent_id: &str,
        asset_id: &str,
    ) -> Result<Preview<AssetRef>, UploadError> {
        let view = h.snapshot().map_err(|_| UploadError::Unavailable)?;
        self.asset_open_from(&view, parent_id, asset_id, || {
            h.read_document(parent_id, asset_id)
        })
    }

    pub(crate) fn asset_open_from(
        &self,
        view: &Snapshot,
        parent_id: &str,
        asset_id: &str,
        read: impl FnOnce() -> Result<(String, Vec<u8>), String>,
    ) -> Result<Preview<AssetRef>, UploadError> {
        let asset = view
            .messages
            .iter()
            .filter(|m| m.reply_to.as_deref() == Some(parent_id))
            .flat_map(|m| &m.assets)
            .find(|asset| asset.id == asset_id)
            .ok_or(UploadError::NotFound)?;
        let (name, bytes) = read().map_err(|_| UploadError::AssetChanged)?;
        Ok(Preview {
            reference: AssetRef::new(parent_id, asset),
            text: preview_text(&name, &bytes)?,
        })
    }

    pub fn library(
        &self,
        h: &Harness,
        query: Option<&str>,
    ) -> Result<Vec<LibraryItem>, UploadError> {
        let view = h.snapshot().map_err(|_| UploadError::Unavailable)?;
        self.library_from(&view, query)
    }

    pub(crate) fn library_from(
        &self,
        view: &Snapshot,
        query: Option<&str>,
    ) -> Result<Vec<LibraryItem>, UploadError> {
        let query = query.unwrap_or_default().trim().to_lowercase();
        let matches = |name: &str| name.to_lowercase().contains(&query);
        let mut items = Vec::new();
        let mut uploads = HashSet::new();
        let mut outputs = HashSet::new();
        for message in &view.messages {
            for (id, (name, digest)) in message
                .upload_ids
                .iter()
                .zip(message.upload_names.iter().zip(&message.upload_sha256))
            {
                if uploads.insert(id) && matches(name) {
                    let reference = self
                        .linked_upload(id, name, digest)
                        .unwrap_or_else(|_| Upload {
                            upload_id: id.clone(),
                            name: name.clone(),
                            state: super::UploadState::Failed,
                            parse_state: ParseState::Failed,
                        });
                    items.push(LibraryItem::Upload {
                        message_id: message.id.clone(),
                        reference,
                    });
                }
            }
            if let Some(parent) = &message.reply_to {
                for asset in &message.assets {
                    if matches(&asset.name) && outputs.insert(&asset.id) {
                        items.push(LibraryItem::Output {
                            message_id: message.id.clone(),
                            reference: AssetRef::new(parent, asset),
                        });
                    }
                }
            }
        }
        items.reverse();
        Ok(items)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LibraryItem {
    Upload {
        message_id: String,
        #[serde(rename = "ref")]
        reference: Upload,
    },
    Output {
        message_id: String,
        #[serde(rename = "ref")]
        reference: AssetRef,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn only_published_outputs_are_visible_and_html_is_inert() {
        let root = tempfile::tempdir().unwrap();
        let files = Uploads::new(root.path());
        let (model, stream) = crate::fixture::sample();
        let harness =
            Harness::open(root.path(), "local-workspace", model, stream)
                .unwrap();
        let parent = harness.submit("深圳").unwrap();
        assert!(files.library(&harness, None).unwrap().is_empty());
        let rows = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let rows = files.library(&harness, Some("shenzhen")).unwrap();
                if !rows.is_empty() {
                    return rows;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let [LibraryItem::Output { reference, .. }] = rows.as_slice() else {
            panic!("expected one published document");
        };
        assert_eq!(reference.parent_id, parent);
        assert_eq!(reference.revision, "1");
        assert_eq!(
            files
                .asset_open(&harness, "other", &reference.asset_id)
                .unwrap_err()
                .code(),
            "NOT_FOUND"
        );
        let preview = files
            .asset_open(&harness, &parent, &reference.asset_id)
            .unwrap();
        assert_eq!(&preview.reference, reference);
        assert_eq!(preview.text, "深圳正文\n第三天盐田海鲜粥");
        let original =
            harness.open_asset(&parent, &reference.asset_id).unwrap();
        assert!(
            std::str::from_utf8(&original)
                .unwrap()
                .contains("<script>hidden()")
        );
    }
}

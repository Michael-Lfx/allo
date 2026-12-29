use flowy_pa_harness::{Harness, Input, InputError, Receipt, UploadBinding};
use flowy_platform::{
    fs,
    persistence::{
        atomic_create_durable, atomic_write_durable,
        ensure_no_symlink_components,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

pub const MAX_UPLOAD: u64 = 100 * 1024 * 1024;
const SELECTION_LIFETIME: Duration = Duration::from_secs(300);

#[derive(Debug, PartialEq, Eq)]
pub enum UploadError {
    PreviewLimit,
    Conflict,
    InvalidInput,
    Forbidden,
    NotFound,
    AssetChanged,
    Unavailable,
    Unconfirmed,
    Unsupported,
}

impl UploadError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::PreviewLimit => "PREVIEW_LIMIT",
            Self::Conflict => "INPUT_CONFLICT",
            Self::InvalidInput => "INVALID_INPUT",
            Self::Forbidden => "FORBIDDEN",
            Self::NotFound => "NOT_FOUND",
            Self::AssetChanged => "ASSET_CHANGED",
            Self::Unavailable => "UNAVAILABLE",
            Self::Unconfirmed => "UNCONFIRMED",
            Self::Unsupported => "UNSUPPORTED",
        }
    }
}

impl From<std::io::Error> for UploadError {
    fn from(error: std::io::Error) -> Self {
        use std::io::ErrorKind;
        match error.kind() {
            ErrorKind::NotFound => Self::NotFound,
            ErrorKind::InvalidInput | ErrorKind::PermissionDenied => {
                Self::Forbidden
            }
            _ => Self::Unavailable,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    pub selection_id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Upload {
    pub upload_id: String,
    pub name: String,
    pub state: UploadState,
    pub parse_state: ParseState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UploadState {
    Receiving,
    Accepted,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ParseState {
    Pending,
    Parsed,
    Unsupported,
    Failed,
}

struct Pending {
    window: String,
    epoch: String,
    selected_at: Instant,
    name: String,
    file: File,
    size: u64,
    modified: SystemTime,
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    upload: Upload,
    selection_id: String,
    sha256: String,
}

#[derive(Default)]
struct Drafts {
    selections: HashMap<String, Pending>,
    receiving: HashMap<String, Record>,
}

pub struct Uploads {
    root: PathBuf,
    drafts: Mutex<Drafts>,
}

fn valid_id(id: &str) -> bool {
    Uuid::try_parse(id).is_ok_and(|uuid| {
        uuid.get_version_num() == 7
            && uuid.get_variant() == uuid::Variant::RFC4122
            && uuid.to_string() == id
    })
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

impl Uploads {
    pub(crate) fn forget(&self, epoch: &str) {
        if let Ok(mut drafts) = self.drafts.try_lock() {
            drafts.selections.retain(|_, entry| entry.epoch != epoch);
        }
    }

    pub fn new(root: &Path) -> Self {
        Self {
            root: root.join("uploads"),
            drafts: Mutex::default(),
        }
    }

    /// Called by the native picker, paste or drop handler, never with a renderer path.
    pub fn select(
        &self,
        window: &str,
        epoch: &str,
        path: &Path,
    ) -> Result<Selection, UploadError> {
        if window.is_empty()
            || epoch.is_empty()
            || !path.is_absolute()
            || fs::has_unsafe_unc_or_device_prefix(
                path.as_os_str().as_encoded_bytes(),
            )
        {
            return Err(UploadError::Forbidden);
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| valid_name(name))
            .ok_or(UploadError::InvalidInput)?
            .to_owned();
        ensure_no_symlink_components(path)?;
        // Retain the selected file itself. A later path replacement cannot redirect the read.
        let file = fs::open_regular_reader(path)?;
        let meta = file.metadata()?;
        if meta.len() > MAX_UPLOAD {
            return Err(UploadError::Unsupported);
        }
        let mut drafts = self.lock()?;
        drafts.selections.retain(|_, entry| {
            entry.selected_at.elapsed() < SELECTION_LIFETIME
        });
        if drafts.selections.len() >= 256 {
            return Err(UploadError::Unavailable);
        }
        let selection_id = Uuid::now_v7().to_string();
        drafts.selections.insert(
            selection_id.clone(),
            Pending {
                window: window.to_owned(),
                epoch: epoch.to_owned(),
                selected_at: Instant::now(),
                name: name.clone(),
                file,
                size: meta.len(),
                modified: meta.modified()?,
            },
        );
        Ok(Selection { selection_id, name })
    }

    fn read_record(&self, id: &str) -> Result<Record, UploadError> {
        if !valid_id(id) {
            return Err(UploadError::InvalidInput);
        }
        let path = self.root.join(format!("{id}.json"));
        ensure_no_symlink_components(&path)?;
        let mut bytes = Vec::new();
        fs::open_regular_reader(&path)?
            .take(16 * 1024)
            .read_to_end(&mut bytes)?;
        let record: Record = serde_json::from_slice(&bytes)
            .map_err(|_| UploadError::AssetChanged)?;
        if record.upload.upload_id != id || !valid_name(&record.upload.name) {
            return Err(UploadError::AssetChanged);
        }
        Ok(record)
    }

    fn save_record(&self, record: &Record) -> Result<(), UploadError> {
        let bytes =
            serde_json::to_vec(record).map_err(|_| UploadError::Unavailable)?;
        let path = self.root.join(format!("{}.json", record.upload.upload_id));
        atomic_write_durable(&path, &bytes)
            .map_err(|_| UploadError::Unconfirmed)
    }

    fn copy_reader(&self, id: &str) -> Result<File, UploadError> {
        let path = self.root.join(id);
        ensure_no_symlink_components(&path)?;
        Ok(fs::open_regular_reader(&path)?)
    }

    fn status(&self, record: &Record) -> Result<Upload, UploadError> {
        if record.upload.state == UploadState::Accepted {
            self.copy_reader(&record.upload.upload_id)?;
        }
        Ok(record.upload.clone())
    }

    pub fn get(&self, id: &str) -> Result<Upload, UploadError> {
        let drafts = self.lock()?;
        if let Some(record) = drafts.receiving.get(id) {
            return Ok(record.upload.clone());
        }
        self.status(&self.read_record(id)?)
    }

    pub fn accept(
        &self,
        window: &str,
        epoch: &str,
        upload_id: &str,
        selection_id: &str,
    ) -> Result<Upload, UploadError> {
        let mut drafts = self.lock()?;
        // Resolve retries from the saved receipt without opening a new source.
        let replay = |record: &Record| {
            if record.selection_id == selection_id {
                self.status(record)
            } else {
                Err(UploadError::Conflict)
            }
        };
        if let Some(record) = drafts.receiving.get(upload_id) {
            return replay(record);
        }
        match self.read_record(upload_id) {
            Ok(record) => return replay(&record),
            Err(UploadError::NotFound) => (),
            Err(error) => return Err(error),
        }
        let pending = drafts
            .selections
            .get(selection_id)
            .ok_or(UploadError::NotFound)?;
        if pending.window != window
            || pending.epoch != epoch
            || pending.selected_at.elapsed() >= SELECTION_LIFETIME
        {
            return Err(UploadError::Forbidden);
        }
        let entry = drafts
            .selections
            .remove(selection_id)
            .ok_or(UploadError::NotFound)?;
        drafts.receiving.insert(
            upload_id.to_owned(),
            Record {
                upload: Upload {
                    upload_id: upload_id.to_owned(),
                    name: entry.name.clone(),
                    state: UploadState::Receiving,
                    parse_state: ParseState::Pending,
                },
                selection_id: selection_id.to_owned(),
                sha256: String::new(),
            },
        );
        drop(drafts);

        let result = self.copy_selected(upload_id, entry);
        let mut drafts = self.lock()?;
        let Some(mut record) = drafts.receiving.remove(upload_id) else {
            // Cancellation committed while we were reading the already-open source.
            return Ok(self.read_record(upload_id)?.upload);
        };
        match result {
            Ok((sha256, parse_state)) => {
                record.sha256 = sha256;
                record.upload.parse_state = parse_state;
                record.upload.state = UploadState::Accepted;
            }
            Err(error) => {
                record.upload.state = UploadState::Failed;
                self.save_record(&record)?;
                return Err(error);
            }
        }
        self.save_record(&record)?;
        Ok(record.upload)
    }

    fn copy_selected(
        &self,
        id: &str,
        entry: Pending,
    ) -> Result<(String, ParseState), UploadError> {
        let mut bytes = Vec::new();
        (&entry.file).take(entry.size + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != entry.size
            || entry.file.metadata()?.modified()? != entry.modified
        {
            return Err(UploadError::AssetChanged);
        }
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        let parse_state = match super::media_type(&entry.name) {
            "text/plain" | "text/markdown"
                if std::str::from_utf8(&bytes).is_ok()
                    && !bytes.contains(&0) =>
            {
                ParseState::Parsed
            }
            "text/plain" | "text/markdown" => ParseState::Failed,
            "text/html" if super::preview_text(&entry.name, &bytes).is_ok() => {
                ParseState::Parsed
            }
            "text/html" => ParseState::Failed,
            _ => ParseState::Unsupported,
        };
        atomic_create_durable(&self.root.join(id), &bytes)
            .map_err(|_| UploadError::Unconfirmed)?;
        Ok((sha256, parse_state))
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Drafts>, UploadError> {
        self.drafts.lock().map_err(|_| UploadError::Unavailable)
    }

    fn accepted(
        &self,
        id: &str,
        expected: Option<(&str, &str)>,
    ) -> Result<Record, UploadError> {
        let record = self.read_record(id)?;
        if record.upload.state != UploadState::Accepted {
            return Err(UploadError::NotFound);
        }
        if expected.is_some_and(|(name, digest)| {
            record.upload.name != name || record.sha256 != digest
        }) {
            return Err(UploadError::AssetChanged);
        }
        Ok(record)
    }

    pub(super) fn linked_upload(
        &self,
        id: &str,
        name: &str,
        digest: &str,
    ) -> Result<Upload, UploadError> {
        self.status(&self.accepted(id, Some((name, digest)))?)
    }

    pub(super) fn checked_copy(
        &self,
        id: &str,
        expected: Option<(&str, &str)>,
    ) -> Result<(Upload, Vec<u8>, String), UploadError> {
        let record = self.accepted(id, expected)?;
        let mut bytes = Vec::new();
        self.copy_reader(id)?
            .take(MAX_UPLOAD + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_UPLOAD
            || format!("{:x}", Sha256::digest(&bytes)) != record.sha256
        {
            return Err(UploadError::AssetChanged);
        }
        Ok((record.upload, bytes, record.sha256))
    }

    pub fn cancel(&self, h: &Harness, id: &str) -> Result<Upload, UploadError> {
        self.cancel_from(id, || {
            h.snapshot().map_err(|_| UploadError::Unavailable)
        })
    }

    pub(crate) fn cancel_from(
        &self,
        id: &str,
        read: impl FnOnce() -> Result<flowy_pa_harness::Snapshot, UploadError>,
    ) -> Result<Upload, UploadError> {
        let mut drafts = self.lock()?;
        let view = read()?;
        if view
            .messages
            .iter()
            .any(|message| message.upload_ids.iter().any(|bound| bound == id))
        {
            return Err(UploadError::Forbidden);
        }
        let mut record = match drafts.receiving.get(id) {
            Some(value) => value.clone(),
            None => self.read_record(id)?,
        };
        if record.upload.state != UploadState::Cancelled {
            record.upload.state = UploadState::Cancelled;
            self.save_record(&record)?;
            drafts.receiving.remove(id);
        }
        Ok(record.upload)
    }
}

impl From<UploadError> for InputError {
    fn from(error: UploadError) -> Self {
        match error {
            UploadError::NotFound => Self::NotFound,
            UploadError::AssetChanged => Self::AssetChanged,
            UploadError::Unsupported | UploadError::PreviewLimit => {
                Self::Unsupported
            }
            UploadError::Unavailable => Self::Unavailable,
            UploadError::Unconfirmed => Self::Unconfirmed,
            UploadError::InvalidInput
            | UploadError::Conflict
            | UploadError::Forbidden => Self::InvalidInput,
        }
    }
}

impl Uploads {
    /// Serialize cancellation with validation and the single durable input write.
    pub(crate) fn submit(
        &self,
        h: &Harness,
        input: Input,
        can_parse_text: bool,
    ) -> Result<Receipt, InputError> {
        let _guard = self.lock().map_err(|_| InputError::Unconfirmed)?;
        if input.upload_ids.is_empty()
            || h.input_get(&input.input_id)?.intake == "accepted"
        {
            return h.input_submit(input);
        }

        let mut budget = 64 * 1024;
        let mut bindings = Vec::new();
        for id in &input.upload_ids {
            let (upload, bytes, sha256) = self.checked_copy(id, None)?;
            let text = if can_parse_text
                && upload.parse_state == ParseState::Parsed
                && bytes.len() <= budget
            {
                let value = super::preview_text(&upload.name, &bytes)?;
                budget = budget
                    .checked_sub(value.len())
                    .ok_or(InputError::Unsupported)?;
                value
            } else {
                String::new()
            };
            bindings.push(UploadBinding {
                upload_id: id.clone(),
                name: upload.name,
                text,
                sha256,
            });
        }
        h.input_submit_with_uploads(input, &bindings)
    }
}

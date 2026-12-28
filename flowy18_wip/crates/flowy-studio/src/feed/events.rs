//! Feed-emitted events and `gpui::EventEmitter` registrations for `ChatFeed`.
//! Owns event payload types only; does not handle panel routing or UI rendering.

use super::ChatFeed;

pub struct OpenTask(pub String);
pub struct OpenAttention(pub crate::AttentionNavTarget);
#[derive(Clone, Debug)]
pub enum ArtifactAction {
    Preview(String),
    SaveAs(String),
    LocateSource {
        session_id: String,
        artifact_id: String,
    },
    OverrideDeliver {
        session_id: Option<String>,
        report_id: String,
        artifact_path: String,
    },
    /// User-triggered CAS/WAL undo request emitted from [`super::VerifySummaryBanner`].
    UndoVerifiedMutation {
        run_id: String,
        task_id: String,
        target_wal_seq: u64,
    },
}

impl gpui::EventEmitter<OpenTask> for ChatFeed {}
impl gpui::EventEmitter<OpenAttention> for ChatFeed {}
impl gpui::EventEmitter<ArtifactAction> for ChatFeed {}

/// Ask the panel to reveal a file's folder. The feed only emits: opening can
/// fail, and the failure needs the panel's notice channel.
pub struct RevealFile(pub String);

impl gpui::EventEmitter<RevealFile> for ChatFeed {}

/// Ask the panel to open the deliverables drawer for one turn's files.
pub struct OpenDeliverables(pub Vec<flowy_agent::FileEntry>);

impl gpui::EventEmitter<OpenDeliverables> for ChatFeed {}

/// Ask the panel to attach a structured quote from a chat bubble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuoteMessage {
    pub role: crate::quote::QuoteRole,
    pub text: String,
    pub source_message_id: Option<String>,
    pub attachment_summary: Option<String>,
    pub preview_image: Option<std::path::PathBuf>,
}

impl QuoteMessage {
    #[must_use]
    pub fn from_active_quote(quote: crate::quote::ActiveQuote) -> Self {
        Self {
            role: quote.role,
            text: quote.excerpt,
            source_message_id: quote.source_message_id,
            attachment_summary: quote.attachment_summary,
            preview_image: quote.preview_image,
        }
    }
}

impl gpui::EventEmitter<QuoteMessage> for ChatFeed {}
impl gpui::EventEmitter<crate::ports::InspectRequest> for ChatFeed {}

/// Ask the panel to execute a context chip action clicked inside a sent bubble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BubbleChipActivated(pub crate::context_chips::ContextChipAction);

impl gpui::EventEmitter<BubbleChipActivated> for ChatFeed {}

/// Ask the panel to open the shared local-file / image lightbox preview modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewLocalFile(pub crate::panel::LocalFilePreviewRequest);

impl gpui::EventEmitter<PreviewLocalFile> for ChatFeed {}

/// Ask the panel to show a localized transient notice triggered by a feed click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedNotice(pub &'static str);

impl gpui::EventEmitter<FeedNotice> for ChatFeed {}

/// Ask the panel to retry a failed or interrupted scheduled automation run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryAutomation {
    pub automation_id: String,
    pub run_id: String,
}

impl gpui::EventEmitter<RetryAutomation> for ChatFeed {}
impl gpui::EventEmitter<super::window_controller::HistoryPageRequest>
    for ChatFeed
{
}

/// Ask the panel to open the Save-as-Memory editor for a user message bubble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveMessageAsMemory(pub Option<String>);

impl gpui::EventEmitter<SaveMessageAsMemory> for ChatFeed {}

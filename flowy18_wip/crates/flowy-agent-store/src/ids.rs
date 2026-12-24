//! Strongly typed domain identifiers and content digests for Flowy 1.8.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::store_error::{StoreError, StoreResult};

/// Maximum concurrent background work slots in the homogeneous worker pool.
pub const MAX_WORK_SLOTS: u8 = 4;

/// Hard upper bound on mutation WAL entries per task.
pub const MAX_WAL_ENTRIES_PER_TASK: u64 = 256;

fn validate_non_empty_id(
    kind: &'static str,
    raw: String,
) -> StoreResult<String> {
    if raw.is_empty() || raw.trim() != raw {
        return Err(StoreError::InvalidIdentifier {
            kind,
            reason:
                "identifier must be non-empty without surrounding whitespace"
                    .to_owned(),
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(StoreError::InvalidIdentifier {
            kind,
            reason: "identifier must not contain control characters".to_owned(),
        });
    }
    Ok(raw)
}

macro_rules! define_string_id {
    ($name:ident, $kind:literal, $prefix:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(
            Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize,
        )]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Validates and wraps a non-empty identifier string.
            pub fn new(raw: impl Into<String>) -> StoreResult<Self> {
                validate_non_empty_id($kind, raw.into()).map(Self)
            }

            /// Generates a time-ordered `UUIDv7` identifier with a domain prefix.
            pub fn generate() -> Self {
                Self(format!("{}-{}", $prefix, Uuid::now_v7()))
            }

            /// Returns the identifier as a string slice.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer)?;
                Self::new(raw).map_err(serde::de::Error::custom)
            }
        }
    };
}

define_string_id!(
    AssignmentId,
    "AssignmentId",
    "assignment",
    "One delegated responsibility on a Router goal."
);
define_string_id!(
    AttemptId,
    "AttemptId",
    "attempt",
    "One execution attempt issued for a receipt or formal assignment."
);
define_string_id!(
    BoardTaskId,
    "BoardTaskId",
    "board",
    "Persistent Router goal identity, independent of execution receipts."
);
define_string_id!(
    OperationKey,
    "OperationKey",
    "op",
    "Stable cross-attempt idempotency key for an external or logical operation."
);
define_string_id!(
    ReceiptId,
    "ReceiptId",
    "receipt",
    "Durable unified intake receipt identifier, distinct from business task and attempt IDs."
);
define_string_id!(
    SessionId,
    "SessionId",
    "sess",
    "Unique identifier for a user-facing router or background work session."
);
define_string_id!(
    TaskId,
    "TaskId",
    "task",
    "Unique identifier for a dispatched unit of work."
);
define_string_id!(
    TaskScopeId,
    "TaskScopeId",
    "scope",
    "Unique identifier for a task's bound workspace or resource scope."
);
define_string_id!(
    RunId,
    "RunId",
    "run",
    "Unique identifier for a single execution or verification run."
);
define_string_id!(
    TicketId,
    "TicketId",
    "tkt",
    "Unique identifier for a single-use approval ticket."
);
define_string_id!(
    BootId,
    "BootId",
    "boot",
    "Unique identifier for one host process boot epoch."
);

/// Zero-based index of a slot inside the bounded background work pool (`0..4`).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize,
)]
#[serde(transparent)]
pub struct WorkSlotId(u8);

impl WorkSlotId {
    /// Constructs a validated work slot identifier (`0..MAX_WORK_SLOTS`).
    pub fn new(slot: u8) -> StoreResult<Self> {
        if slot >= MAX_WORK_SLOTS {
            return Err(StoreError::InvalidIdentifier {
                kind: "WorkSlotId",
                reason: format!("slot {slot} out of range 0..{MAX_WORK_SLOTS}"),
            });
        }
        Ok(Self(slot))
    }

    /// Returns the raw zero-based slot index.
    pub const fn as_u8(self) -> u8 {
        self.0
    }
}

impl fmt::Display for WorkSlotId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "slot-{}", self.0)
    }
}

impl<'de> Deserialize<'de> for WorkSlotId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = u8::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// Strictly monotonic per-task mutation WAL sequence number (`0..=256`).
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
)]
#[serde(transparent)]
pub struct WalSeq(u64);

impl WalSeq {
    /// Sequence number representing no mutations recorded yet.
    pub const ZERO: Self = Self(0);

    /// Wraps a raw sequence number.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw `u64` sequence value.
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Advances to the next sequence number, failing closed past [`MAX_WAL_ENTRIES_PER_TASK`].
    pub fn next_for_task(self, task_id: &TaskId) -> StoreResult<Self> {
        let next = self.0.saturating_add(1);
        if next > MAX_WAL_ENTRIES_PER_TASK {
            return Err(StoreError::WalCapReached {
                task_id: task_id.as_str().to_owned(),
                limit: MAX_WAL_ENTRIES_PER_TASK,
            });
        }
        Ok(Self(next))
    }
}

impl fmt::Display for WalSeq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// 32-byte `SHA-256` content digest serialized as lowercase 64-character hex.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentDigest([u8; 32]);

impl ContentDigest {
    /// Computes the `SHA-256` digest of `bytes`.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let hash = Sha256::digest(bytes);
        let mut raw = [0_u8; 32];
        raw.copy_from_slice(&hash);
        Self(raw)
    }

    /// Parses a 64-character hex-encoded `SHA-256` digest.
    pub fn from_hex(hex: &str) -> StoreResult<Self> {
        if hex.len() != 64 {
            return Err(StoreError::InvalidIdentifier {
                kind: "ContentDigest",
                reason: format!("expected 64 hex chars, got {}", hex.len()),
            });
        }
        let mut raw = [0_u8; 32];
        let bytes = hex.as_bytes();
        for (idx, slot) in raw.iter_mut().enumerate() {
            let hi = decode_hex_nibble(bytes[idx * 2])?;
            let lo = decode_hex_nibble(bytes[idx * 2 + 1])?;
            *slot = (hi << 4) | lo;
        }
        Ok(Self(raw))
    }

    /// Returns the raw 32-byte digest.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Formats the digest as a lowercase 64-character hexadecimal string.
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for &byte in &self.0 {
            out.push(HEX[usize::from(byte >> 4)] as char);
            out.push(HEX[usize::from(byte & 0x0f)] as char);
        }
        out
    }
}

fn decode_hex_nibble(byte: u8) -> StoreResult<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(StoreError::InvalidIdentifier {
            kind: "ContentDigest",
            reason: format!("invalid hex byte 0x{byte:02x}"),
        }),
    }
}

impl fmt::Debug for ContentDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContentDigest({})", self.to_hex())
    }
}

impl fmt::Display for ContentDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl Serialize for ContentDigest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for ContentDigest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::from_hex(&raw).map_err(serde::de::Error::custom)
    }
}

/// Cross-platform stable file identity (POSIX `(dev, ino)` or Windows volume + file ID).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VolumeFileId {
    pub volume_id: u64,
    pub file_id: u128,
}

impl VolumeFileId {
    /// Creates a new volume-scoped file identity.
    pub const fn new(volume_id: u64, file_id: u128) -> Self {
        Self { volume_id, file_id }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ContentDigest, MAX_WAL_ENTRIES_PER_TASK, MAX_WORK_SLOTS, SessionId,
        TaskId, VolumeFileId, WalSeq, WorkSlotId,
    };

    #[test]
    fn string_ids_reject_empty_and_control_chars() {
        assert!(SessionId::new("").is_err());
        assert!(SessionId::new("   ").is_err());
        assert!(SessionId::new("bad\nid").is_err());
        assert!(SessionId::new("bad\0id").is_err());

        let generated = SessionId::generate();
        assert!(generated.as_str().starts_with("sess-"));
    }

    #[test]
    fn work_slot_and_wal_seq_enforce_bounds() {
        for slot in 0..MAX_WORK_SLOTS {
            assert_eq!(
                WorkSlotId::new(slot).expect("valid slot").as_u8(),
                slot
            );
        }
        assert!(WorkSlotId::new(MAX_WORK_SLOTS).is_err());

        let task = TaskId::new("task-1").expect("valid");
        let last = WalSeq::new(MAX_WAL_ENTRIES_PER_TASK - 1)
            .next_for_task(&task)
            .expect("256th allowed");
        assert_eq!(last.as_u64(), MAX_WAL_ENTRIES_PER_TASK);
        assert!(last.next_for_task(&task).is_err());
    }

    #[test]
    fn content_digest_hex_and_serde_roundtrip() {
        let digest = ContentDigest::from_bytes(b"flowy-1.8");
        let hex = digest.to_hex();
        assert_eq!(hex.len(), 64);
        assert_eq!(ContentDigest::from_hex(&hex).expect("parse hex"), digest);

        let json = serde_json::to_string(&digest).expect("serialize");
        let decoded: ContentDigest =
            serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, digest);
        assert!(ContentDigest::from_hex("short").is_err());

        let vol = VolumeFileId::new(7, 42);
        assert_eq!(vol.volume_id, 7);
        assert_eq!(vol.file_id, 42);
    }
}

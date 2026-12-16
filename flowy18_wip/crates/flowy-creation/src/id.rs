//! Stable opus identifiers.
//!
//! A model must not invent these. `normalize_on_save` asks the host entropy
//! source for any id that is missing or duplicated.

use thiserror::Error;

const CROCKFORD: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdPrefix {
    Opus,
    Chapter,
    Episode,
    Scene,
    Character,
    Location,
    Prop,
    Clip,
}

impl IdPrefix {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opus => "opus",
            Self::Chapter => "chp",
            Self::Episode => "ep",
            Self::Scene => "sc",
            Self::Character => "chr",
            Self::Location => "loc",
            Self::Prop => "prp",
            Self::Clip => "clp",
        }
    }

    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "opus" => Some(Self::Opus),
            "chp" => Some(Self::Chapter),
            "ep" => Some(Self::Episode),
            "sc" => Some(Self::Scene),
            "chr" => Some(Self::Character),
            "loc" => Some(Self::Location),
            "prp" => Some(Self::Prop),
            "clp" => Some(Self::Clip),
            _ => None,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum IdFault {
    #[error("secure random source failed")]
    Entropy,
}

#[must_use]
pub fn is_stable_id(raw: &str) -> bool {
    let Some((prefix, suffix)) = raw.split_once('-') else {
        return false;
    };
    IdPrefix::parse(prefix).is_some() && is_crockford8(suffix)
}

#[must_use]
pub fn is_scene_id(raw: &str) -> bool {
    let Some(suffix) = raw.strip_prefix("sc-") else {
        return false;
    };
    is_crockford8(suffix)
}

pub fn new_id(prefix: IdPrefix) -> Result<String, IdFault> {
    let mut bytes = [0u8; 5];
    getrandom::fill(&mut bytes).map_err(|_| IdFault::Entropy)?;
    let mut value: u64 = 0;
    for byte in bytes {
        value = (value << 8) | u64::from(byte);
    }
    let mut suffix = ['0'; 8];
    for slot in (0..8).rev() {
        let index = usize::try_from(value & 0b1_1111).unwrap_or(0);
        let Some(symbol) = CROCKFORD.get(index).copied() else {
            return Err(IdFault::Entropy);
        };
        suffix[slot] = char::from(symbol);
        value >>= 5;
    }
    let mut id = String::with_capacity(prefix.as_str().len() + 1 + 8);
    id.push_str(prefix.as_str());
    id.push('-');
    for symbol in suffix {
        id.push(symbol);
    }
    Ok(id)
}

fn is_crockford8(suffix: &str) -> bool {
    let bytes = suffix.as_bytes();
    if bytes.len() != 8 {
        return false;
    }
    bytes.iter().all(|byte| CROCKFORD.contains(byte))
}

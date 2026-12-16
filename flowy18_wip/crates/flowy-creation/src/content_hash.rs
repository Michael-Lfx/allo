//! Content hashes for screenplay blocks.
//!
//! A clip's `source_range` stores these hashes instead of line numbers, so a
//! rewritten sentence goes stale without depending on where it sits in the file.

use sha2::{Digest, Sha256};

const HEX: [char; 16] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e',
    'f',
];

#[must_use]
pub fn content_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let high = usize::from(byte >> 4);
        let low = usize::from(byte & 0x0f);
        hex.push(HEX[high]);
        hex.push(HEX[low]);
    }
    hex
}

#[must_use]
pub fn hash_lines(lines: &[String]) -> String {
    let mut joined = String::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            joined.push('\n');
        }
        joined.push_str(line);
    }
    content_hash(&joined)
}

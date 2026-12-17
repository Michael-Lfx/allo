//! Authority is pinned in the desktop binary, never downloaded from the mirror.
use super::{INVALID, Result};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;

#[derive(Deserialize, Debug)]
pub struct Package {
    pub stage: u8,
    pub file: String,
    pub bytes: u64,
    pub sha256: String,
    pub urls: [String; 2],
}
#[derive(Deserialize)]
struct Catalog {
    version: String,
    target: String,
    client: String,
    packages: [Package; 2],
}

fn hex<const N: usize>(value: &str) -> Result<[u8; N]> {
    let text = value.trim();
    if text.len() != 2 * N || !text.is_ascii() {
        return Err(INVALID);
    }
    let mut out = [0; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
            .map_err(|_| INVALID)?;
    }
    Ok(out)
}

pub fn packages() -> Result<[Package; 2]> {
    verify(&include_str!("../windows-x64.json").replace("\r\n", "\n"))
}

fn verify(raw: &str) -> Result<[Package; 2]> {
    let key = hex::<32>(include_str!("../windows-x64.pub"))?;
    let sig = hex::<64>(include_str!("../windows-x64.sig"))?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(raw.as_bytes(), &sig)
        .map_err(|_| INVALID)?;
    let spec: Catalog = serde_json::from_str(raw).map_err(|_| INVALID)?;
    if spec.target != "windows-x86_64"
        || spec.version != "1.0.1"
        || !env!("CARGO_PKG_VERSION").starts_with(&format!("{}.", spec.client))
    {
        return Err(INVALID);
    }
    for (i, p) in spec.packages.iter().enumerate() {
        if usize::from(p.stage) != i + 1
            || p.file != ["core.zip", "libreoffice.zip"][i]
            || !(1..=1_000_000_000).contains(&p.bytes)
            || p.urls
                .iter()
                .any(|u| !u.starts_with("https://") || !u.ends_with(&p.file))
        {
            return Err(INVALID);
        }
        hex::<32>(&p.sha256)?;
    }
    Ok(spec.packages)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_catalog_rejects_modified_bytes() {
        assert!(packages().is_ok());
        assert!(
            verify(
                &include_str!("../windows-x64.json")
                    .replace("modelscope.ai", "untrusted.test")
            )
            .is_err()
        );
    }
}

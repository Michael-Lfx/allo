//! Presigned upload grant.
//!
//! `url` is the short-lived PUT target. Generation inputs use `public_url`.

use serde_json::{Value, json};

use crate::records::envelope_data;

pub const OSS_PRESIGN_PATH: &str = "/uploads/oss/presignPut";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresignRequest {
    pub file_name: String,
    pub content_type: String,
    pub expires_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresignGrant {
    pub upload_url: String,
    pub public_url: String,
    pub content_type: String,
}

#[must_use]
pub fn build_presign_body(request: &PresignRequest) -> Value {
    json!({
        "fileName": request.file_name,
        "contentType": request.content_type,
        "expiresSeconds": request.expires_seconds
    })
}

pub fn parse_presign(bytes: &[u8]) -> Result<PresignGrant, &'static str> {
    let data = envelope_data(bytes)?;
    let upload_url = https_field(&data, "url")?;
    let public_url = https_field(&data, "publicUrl")?;
    if upload_url == public_url {
        return Err("presign");
    }
    let content_type = data
        .get("requiredHeaders")
        .and_then(|headers| headers.get("Content-Type"))
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream")
        .to_string();
    Ok(PresignGrant {
        upload_url,
        public_url,
        content_type,
    })
}

fn https_field(value: &Value, key: &str) -> Result<String, &'static str> {
    let text = value
        .get(key)
        .and_then(Value::as_str)
        .ok_or("presign")?
        .trim();
    if text.starts_with("https://") {
        Ok(text.to_string())
    } else {
        Err("presign")
    }
}

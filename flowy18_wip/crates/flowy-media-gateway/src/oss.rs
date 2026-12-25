//! Presigned upload grant.
//!
//! `url` is the short-lived PUT target. Generation inputs use `public_url`.
//! The PUT must send `required_headers` verbatim; the signature binds them.
//! The live CDN may return `publicUrl` as `http` or `https`; both are kept.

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
    pub required_headers: Vec<(String, String)>,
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
    let method = data
        .get("method")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or("PUT");
    if !method.eq_ignore_ascii_case("PUT") {
        return Err("presign");
    }
    let upload_url = https_field(&data, "url")?;
    let public_url = public_field(&data, "publicUrl")?;
    if upload_url == public_url {
        return Err("presign");
    }
    let required_headers = required_headers(&data);
    let content_type = header_value(&required_headers, "content-type")
        .unwrap_or("application/octet-stream")
        .to_string();
    Ok(PresignGrant {
        upload_url,
        public_url,
        content_type,
        required_headers,
    })
}

/// Headers for the OSS PUT. Missing `Content-Type` is filled from the upload.
#[must_use]
pub fn put_headers(
    grant: &PresignGrant,
    content_type: &str,
) -> Vec<(String, String)> {
    let mut headers = grant.required_headers.clone();
    if header_value(&headers, "content-type").is_none() {
        let content_type = content_type.trim();
        let content_type = if content_type.is_empty() {
            "application/octet-stream"
        } else {
            content_type
        };
        headers.push(("Content-Type".into(), content_type.to_string()));
    }
    headers
}

fn required_headers(data: &Value) -> Vec<(String, String)> {
    let Some(map) = data.get("requiredHeaders").and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let mut headers = Vec::new();
    for (name, value) in map {
        let Some(text) = value.as_str() else {
            continue;
        };
        let name = name.trim();
        let text = text.trim();
        if name.is_empty() || text.is_empty() {
            continue;
        }
        headers.push((name.to_string(), text.to_string()));
    }
    headers
}

fn header_value<'a>(
    headers: &'a [(String, String)],
    name: &str,
) -> Option<&'a str> {
    headers.iter().find_map(|(key, value)| {
        key.eq_ignore_ascii_case(name).then_some(value.as_str())
    })
}

fn https_field(value: &Value, key: &str) -> Result<String, &'static str> {
    let text = text_field(value, key)?;
    if text.starts_with("https://") {
        Ok(text)
    } else {
        Err("presign")
    }
}

fn public_field(value: &Value, key: &str) -> Result<String, &'static str> {
    let text = text_field(value, key)?;
    if text.starts_with("https://") || text.starts_with("http://") {
        Ok(text)
    } else {
        Err("presign")
    }
}

fn text_field(value: &Value, key: &str) -> Result<String, &'static str> {
    let text = value
        .get(key)
        .and_then(Value::as_str)
        .ok_or("presign")?
        .trim();
    if text.is_empty() {
        Err("presign")
    } else {
        Ok(text.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_presign, put_headers};

    #[test]
    fn parse_keeps_required_headers_and_public_url() {
        let body = br#"{
            "code": 200,
            "data": {
                "method": "PUT",
                "url": "https://oss.example/put/obj.png",
                "requiredHeaders": {
                    "Content-Type": "image/png",
                    "x-oss-meta-kind": "frame"
                },
                "publicUrl": "https://cdn.example/obj.png"
            }
        }"#;
        let grant = parse_presign(body);
        assert!(grant.is_ok());
        let Ok(grant) = grant else {
            return;
        };
        assert_eq!(grant.public_url, "https://cdn.example/obj.png");
        assert_eq!(grant.content_type, "image/png");
        let headers = put_headers(&grant, "image/jpeg");
        assert!(headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type") && value == "image/png"
        }));
        assert!(headers.iter().any(|(name, value)| {
            name == "x-oss-meta-kind" && value == "frame"
        }));
    }

    #[test]
    fn missing_content_type_uses_the_upload_mime() {
        let body = br#"{
            "code": 200,
            "data": {
                "url": "https://oss.example/put/obj.jpg",
                "publicUrl": "https://cdn.example/obj.jpg"
            }
        }"#;
        let grant = parse_presign(body);
        assert!(grant.is_ok());
        let Ok(grant) = grant else {
            return;
        };
        let headers = put_headers(&grant, "image/jpeg");
        assert_eq!(headers, vec![("Content-Type".into(), "image/jpeg".into())]);
    }

    #[test]
    fn missing_public_url_is_rejected() {
        let body = br#"{
            "code": 200,
            "data": {
                "url": "https://oss.example/put/obj.png"
            }
        }"#;
        assert_eq!(parse_presign(body), Err("presign"));
    }

    #[test]
    fn http_public_url_from_the_cdn_is_kept() {
        let body = br#"{
            "code": 200,
            "data": {
                "method": "PUT",
                "url": "https://oss.example/put/obj.png",
                "requiredHeaders": { "Content-Type": "image/png" },
                "publicUrl": "http://download.example/obj.png"
            }
        }"#;
        let grant = parse_presign(body);
        assert!(grant.is_ok());
        let Ok(grant) = grant else {
            return;
        };
        assert_eq!(grant.upload_url, "https://oss.example/put/obj.png");
        assert_eq!(grant.public_url, "http://download.example/obj.png");
    }
}

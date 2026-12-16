//! Versioned, unambiguous, non-secret canonical service route identity (`last_route_key`).
//!
//! A session persists an optional `last_route_key` (`v1:<64 lowercase hex>`)
//! derived from a canonical structured tuple describing the verified outbound
//! destination:
//! `(channel, issuer, service, canonical_endpoint, verified_subject, billing_identity, credential_ref_version)`.
//!
//! Raw API keys, JWTs, secrets, and URLs containing query-string or userinfo
//! credentials are NEVER persisted and fail closed before producing a key.

use std::fmt;

use sha2::{Digest as _, Sha256};
use url::Url;

/// Canonical version prefix for all v1 service route keys.
pub const ROUTE_KEY_VERSION_PREFIX: &str = "v1:";

const ROUTE_KEY_DOMAIN: &[u8] = b"flowy.session.route_key.v1\0";
const CRED_REF_DOMAIN: &[u8] = b"flowy.route.cred-ref.v1\0";
const SHA256_HEX_LEN: usize = 64;

/// Non-secret versioned fingerprint of an active credential (such as an API key
/// or BYOK secret) used to detect same-endpoint credential changes without
/// ever storing or logging raw secrets.
#[derive(Clone, PartialEq, Eq)]
pub struct CredentialRefVersion(String);

impl CredentialRefVersion {
    /// Derives a one-way SHA-256 credential reference fingerprint from a raw
    /// secret string. Returns `None` if `secret` is empty or whitespace-only.
    #[must_use]
    pub fn from_secret(secret: &str) -> Option<Self> {
        let trimmed = secret.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut hasher = Sha256::new();
        hasher.update(CRED_REF_DOMAIN);
        hasher.update(trimmed.as_bytes());
        Some(Self(encode_lower_hex(&hasher.finalize())))
    }

    /// Derives a normalized non-secret reference fingerprint from an already
    /// opaque reference identifier (e.g., key version ID). Returns `None` if
    /// `reference` is empty or whitespace-only.
    #[must_use]
    pub fn from_opaque_ref(reference: &str) -> Option<Self> {
        Self::from_secret(reference)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for CredentialRefVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix: String = self.0.chars().take(12).collect();
        f.debug_tuple("CredentialRefVersion")
            .field(&format!("{prefix}..."))
            .finish()
    }
}

/// Failure reason returned when a [`ServiceRouteDescriptor`] cannot produce a
/// verified canonical route key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteKeyError {
    EmptyChannel,
    EmptyIssuer,
    EmptyService,
    InvalidEndpoint,
    EndpointContainsCredentials,
    UnverifiedSubject,
    EmptyBillingIdentity,
}

/// Structured description of the active outbound service destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRouteDescriptor {
    /// High-level delivery channel (e.g. `"flowy_cloud"`, `"local_engine"`, `"byok"`).
    pub channel: String,
    /// Issuing authority or auth origin (e.g. `"https://server.flowyaipc.com"`, `"local-device"`).
    pub issuer: String,
    /// Target service/provider identifier (e.g. `"flowy"`, `"openai"`, `"local"`).
    pub service: String,
    /// Target HTTP(S) endpoint URL (normalized; query/userinfo/fragment fail closed).
    pub endpoint: String,
    /// Verified non-empty subject identity (e.g. `"uid:42"`, `"local-device"`).
    /// Empty or `None` ALWAYS fails closed as [`RouteKeyError::UnverifiedSubject`].
    pub verified_subject: Option<String>,
    /// Non-secret billing identity / mode (e.g. `"flowy_cloud_jwt"`, `"flowy_api_key"`, `"local_engine"`).
    pub billing_identity: String,
    /// Optional non-secret credential fingerprint (required to detect same-endpoint
    /// API key / BYOK credential changes without persisting secrets).
    pub credential_ref_version: Option<CredentialRefVersion>,
}

impl ServiceRouteDescriptor {
    /// Computes the deterministic, versioned, non-secret canonical route key
    /// (`v1:<64 lowercase hex>`).
    ///
    /// # Errors
    /// Returns a [`RouteKeyError`] if any required identity field is empty or
    /// unverified, or if `endpoint` / URL-form `issuer` is invalid or carries
    /// credentials (`username`, `password`, `query`, or `fragment`).
    pub fn canonical_route_key(&self) -> Result<String, RouteKeyError> {
        let channel = normalize_lower_non_empty(
            &self.channel,
            RouteKeyError::EmptyChannel,
        )?;
        let issuer = canonicalize_issuer(&self.issuer)?;
        let service = normalize_lower_non_empty(
            &self.service,
            RouteKeyError::EmptyService,
        )?;
        let endpoint = canonicalize_route_endpoint(&self.endpoint)?;
        let subject = self
            .verified_subject
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(RouteKeyError::UnverifiedSubject)?;
        let billing_identity = normalize_lower_non_empty(
            &self.billing_identity,
            RouteKeyError::EmptyBillingIdentity,
        )?;

        let mut hasher = Sha256::new();
        hasher.update(ROUTE_KEY_DOMAIN);
        update_framed(&mut hasher, channel.as_bytes());
        update_framed(&mut hasher, issuer.as_bytes());
        update_framed(&mut hasher, service.as_bytes());
        update_framed(&mut hasher, endpoint.as_bytes());
        update_framed(&mut hasher, subject.as_bytes());
        update_framed(&mut hasher, billing_identity.as_bytes());
        match self.credential_ref_version.as_ref() {
            Some(cred_ref) => {
                hasher.update([1_u8]);
                update_framed(&mut hasher, cred_ref.as_str().as_bytes());
            }
            None => {
                hasher.update([0_u8]);
            }
        }
        Ok(format!(
            "{ROUTE_KEY_VERSION_PREFIX}{}",
            encode_lower_hex(&hasher.finalize())
        ))
    }
}

/// Snapshot binding a displayed route-confirmation prompt to the exact
/// `(session_id, current_route_key, service_epoch)` shown to the user.
///
/// Prevents stale confirmation clicks across session switches, `B -> C`
/// route transitions, or `B -> C -> B` round-trips from authorizing a
/// different session, destination, or runtime service epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteConfirmationToken {
    pub session_id: String,
    pub current_route_key: String,
    pub service_epoch: u64,
}

/// Evaluation of whether a session may send outbound requests under the active
/// service route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionRouteStatus {
    /// No host service route gate has been configured (headless unit-test default).
    Unconfigured,
    /// Existing session's persisted `last_route_key` matches the current verified
    /// destination (DM-07: skips re-confirmation).
    Matched { route_key: String },
    /// Brand-new session created in the current service epoch with no prior
    /// messages or persisted route key.
    NewSession { route_key: String },
    /// User explicitly confirmed continuing this session under the active
    /// verified route in the current service epoch.
    Confirmed { route_key: String },
    /// Existing session has a different or missing `last_route_key` (account
    /// switch, issuer/endpoint/credential change, or legacy session) and MUST
    /// block all outbound requests until explicitly confirmed (DM-08).
    ConfirmationRequired {
        saved_route_key: Option<String>,
        confirmation: RouteConfirmationToken,
    },
    /// Active service destination is disconnected, missing, or has an empty /
    /// unverified subject or invalid endpoint (DM-08).
    DestinationUnverified,
}

impl SessionRouteStatus {
    #[must_use]
    pub const fn allows_outbound(&self) -> bool {
        matches!(
            self,
            Self::Unconfigured
                | Self::Matched { .. }
                | Self::NewSession { .. }
                | Self::Confirmed { .. }
        )
    }

    #[must_use]
    pub const fn rejection_notice(&self) -> Option<&'static str> {
        match self {
            Self::ConfirmationRequired { .. } => {
                Some("notice.route_confirmation_required")
            }
            Self::DestinationUnverified => {
                Some("notice.route_identity_unverified")
            }
            Self::Unconfigured
            | Self::Matched { .. }
            | Self::NewSession { .. }
            | Self::Confirmed { .. } => None,
        }
    }
}

/// Canonicalizes an HTTP(S) endpoint URL for route identity hashing.
///
/// Lowercases scheme and host, omits default ports (`:80` / `:443`), strips
/// trailing slashes on the path, and **fails closed** on embedded credentials
/// (`username` / `password`), query strings (which may carry API keys/tokens),
/// or fragments.
///
/// # Errors
/// Returns [`RouteKeyError::InvalidEndpoint`] for malformed or non-HTTP(S) URLs
/// and [`RouteKeyError::EndpointContainsCredentials`] when userinfo, query, or
/// fragment components are present.
pub fn canonicalize_route_endpoint(raw: &str) -> Result<String, RouteKeyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RouteKeyError::InvalidEndpoint);
    }
    let parsed =
        Url::parse(trimmed).map_err(|_| RouteKeyError::InvalidEndpoint)?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(RouteKeyError::InvalidEndpoint);
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(RouteKeyError::EndpointContainsCredentials);
    }
    let host = parsed.host_str().ok_or(RouteKeyError::InvalidEndpoint)?;
    let mut out = format!("{scheme}://{host}");
    if let Some(port) = parsed.port() {
        use std::fmt::Write as _;
        let _ = write!(out, ":{port}");
    }
    let path = parsed.path().trim_end_matches('/');
    out.push_str(path);
    Ok(out)
}

/// Validates that `key` is a well-formed canonical v1 route key (`v1:<64 hex>`).
#[must_use]
pub fn is_valid_canonical_route_key(key: &str) -> bool {
    let Some(hex) = key.strip_prefix(ROUTE_KEY_VERSION_PREFIX) else {
        return false;
    };
    hex.len() == SHA256_HEX_LEN
        && hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns `true` ONLY when both `saved` and `current` are present, well-formed
/// canonical route keys, and identical.
///
/// `None == None` and empty/invalid strings NEVER match.
#[must_use]
pub fn route_keys_match(saved: Option<&str>, current: Option<&str>) -> bool {
    let (Some(saved), Some(current)) = (saved, current) else {
        return false;
    };
    is_valid_canonical_route_key(saved)
        && is_valid_canonical_route_key(current)
        && saved == current
}

fn canonicalize_issuer(raw: &str) -> Result<String, RouteKeyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RouteKeyError::EmptyIssuer);
    }
    if trimmed.contains("://") {
        return canonicalize_route_endpoint(trimmed);
    }
    if trimmed.contains(['@', '?', '#']) {
        return Err(RouteKeyError::EndpointContainsCredentials);
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn normalize_lower_non_empty(
    raw: &str,
    empty_err: RouteKeyError,
) -> Result<String, RouteKeyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(empty_err);
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn update_framed(hasher: &mut Sha256, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(len.to_be_bytes());
    hasher.update(bytes);
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        CredentialRefVersion, ROUTE_KEY_VERSION_PREFIX, RouteKeyError,
        ServiceRouteDescriptor, canonicalize_route_endpoint,
        is_valid_canonical_route_key, route_keys_match,
    };

    fn sample_descriptor() -> ServiceRouteDescriptor {
        ServiceRouteDescriptor {
            channel: "flowy_cloud".into(),
            issuer: "https://server.flowyaipc.com".into(),
            service: "flowy".into(),
            endpoint: "https://server.flowyaipc.com/claw/v1".into(),
            verified_subject: Some("uid:42".into()),
            billing_identity: "flowy_cloud_jwt".into(),
            credential_ref_version: None,
        }
    }

    #[test]
    fn canonical_route_key_is_versioned_deterministic_and_non_secret() {
        let mut desc_a = sample_descriptor();
        desc_a.credential_ref_version =
            CredentialRefVersion::from_secret("sk-super-secret-api-key-12345");
        let mut desc_equivalent = desc_a.clone();
        desc_equivalent.channel = " FLOWY_CLOUD ".into();
        desc_equivalent.issuer = "HTTPS://SERVER.FLOWYAIPC.COM:443/".into();
        desc_equivalent.endpoint =
            "HTTPS://SERVER.FLOWYAIPC.COM:443/claw/v1/".into();

        let key_a = desc_a.canonical_route_key().expect("valid route key");
        let key_eq = desc_equivalent
            .canonical_route_key()
            .expect("equivalent route key");
        assert!(key_a.starts_with(ROUTE_KEY_VERSION_PREFIX));
        assert!(is_valid_canonical_route_key(&key_a));
        assert_eq!(key_a, key_eq);
        assert!(route_keys_match(Some(&key_a), Some(&key_eq)));

        // Non-secret invariant: no raw secret, subject, or endpoint URL leaks.
        assert!(!key_a.contains("sk-super-secret"));
        assert!(!key_a.contains("uid:42"));
        assert!(!key_a.contains("flowyaipc"));
    }

    #[test]
    fn every_destination_dimension_changes_route_key_without_boundary_ambiguity()
     {
        let base = sample_descriptor();
        let base_key = base.canonical_route_key().unwrap();

        // Account switch
        let mut other_account = base.clone();
        other_account.verified_subject = Some("uid:99".into());
        assert_ne!(other_account.canonical_route_key().unwrap(), base_key);

        // Issuer change
        let mut other_issuer = base.clone();
        other_issuer.issuer = "https://staging.flowyaipc.com".into();
        assert_ne!(other_issuer.canonical_route_key().unwrap(), base_key);

        // Endpoint change
        let mut other_endpoint = base.clone();
        other_endpoint.endpoint = "https://server.flowyaipc.com/claw/v2".into();
        assert_ne!(other_endpoint.canonical_route_key().unwrap(), base_key);

        // Billing identity change
        let mut other_billing = base.clone();
        other_billing.billing_identity = "flowy_api_key".into();
        assert_ne!(other_billing.canonical_route_key().unwrap(), base_key);

        // Same-endpoint credential change
        let mut cred_1 = base.clone();
        cred_1.credential_ref_version =
            CredentialRefVersion::from_secret("sk-key-one");
        let mut cred_2 = base;
        cred_2.credential_ref_version =
            CredentialRefVersion::from_secret("sk-key-two");
        let k1 = cred_1.canonical_route_key().unwrap();
        let k2 = cred_2.canonical_route_key().unwrap();
        assert_ne!(k1, k2);
        assert_ne!(k1, base_key);

        // Length-prefixed framing prevents field-boundary collision ("ab"|"c" != "a"|"bc").
        let left = ServiceRouteDescriptor {
            channel: "ab".into(),
            issuer: "c".into(),
            service: "svc".into(),
            endpoint: "https://example.com/v1".into(),
            verified_subject: Some("sub".into()),
            billing_identity: "bill".into(),
            credential_ref_version: None,
        };
        let right = ServiceRouteDescriptor {
            channel: "a".into(),
            issuer: "bc".into(),
            ..left.clone()
        };
        assert_ne!(
            left.canonical_route_key().unwrap(),
            right.canonical_route_key().unwrap()
        );
    }

    #[test]
    fn rejects_query_credentials_userinfo_empty_subject_and_none_equals_none() {
        for bad_url in [
            "https://server.flowyaipc.com/claw/v1?api_key=sk-secret",
            "https://server.flowyaipc.com/claw/v1?token=jwt-secret",
            "https://user:pass@server.flowyaipc.com/claw/v1",
            "https://user@server.flowyaipc.com/claw/v1",
            "https://server.flowyaipc.com/claw/v1#frag",
        ] {
            assert_eq!(
                canonicalize_route_endpoint(bad_url),
                Err(RouteKeyError::EndpointContainsCredentials),
                "URL carrying query/userinfo/fragment must fail closed: {bad_url}"
            );
            let mut desc = sample_descriptor();
            desc.endpoint = bad_url.into();
            assert_eq!(
                desc.canonical_route_key(),
                Err(RouteKeyError::EndpointContainsCredentials)
            );
        }

        for invalid_url in [
            "",
            "   ",
            "ftp://server.flowyaipc.com/v1",
            "file:///etc/passwd",
            "not-a-url",
        ] {
            assert_eq!(
                canonicalize_route_endpoint(invalid_url),
                Err(RouteKeyError::InvalidEndpoint)
            );
        }

        // Non-URL issuer carrying embedded credentials / query / fragment fails closed.
        for bad_issuer in [
            "user:pass@issuer-host",
            "issuer-host?api_key=sk-secret",
            "issuer-host#token=abc",
        ] {
            let mut desc = sample_descriptor();
            desc.issuer = bad_issuer.into();
            assert_eq!(
                desc.canonical_route_key(),
                Err(RouteKeyError::EndpointContainsCredentials)
            );
        }

        // Empty or missing verified subject MUST fail closed.
        for subject in [None, Some(String::new()), Some("   ".into())] {
            let mut desc = sample_descriptor();
            desc.verified_subject = subject;
            assert_eq!(
                desc.canonical_route_key(),
                Err(RouteKeyError::UnverifiedSubject)
            );
        }

        // `None == None` and non-canonical strings MUST NEVER match.
        assert!(!route_keys_match(None, None));
        assert!(!route_keys_match(Some(""), Some("")));
        assert!(!route_keys_match(Some("v1:short"), Some("v1:short")));
        assert!(!route_keys_match(
            Some(
                "v1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
            ),
            Some(
                "v1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
            ),
        ));
    }
}

//! Blocking Flowy cloud client for email OTP login.

use crate::config::{Config, REQUEST_TIMEOUT_SECS};
use crate::error::AuthError;
use crate::model_catalog::{AvailableModels, parse_available_models};
use crate::session::Session;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

/// Raw status and body from [`AuthClient::authorized_send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedBody {
    pub status: u16,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct AuthClient {
    config: Config,
}

#[derive(Debug, Serialize)]
struct SendEmailCodeRequest {
    email: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    channel: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    app: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LoginByEmailRequest {
    email: String,
    valid_code: String,
    valid_code_req_no: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    invite_code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    channel: String,
    device: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    app: String,
}

#[derive(Debug, Deserialize)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "marks FlowyEnvelope explicitly crate-internal to match AuthClient::get/post"
)]
pub(crate) struct FlowyEnvelope {
    pub(crate) code: i32,
    #[serde(default)]
    pub(crate) msg: String,
    #[serde(default)]
    pub(crate) data: Value,
}

/// Account-scoped credit balance, in points.
#[derive(Debug, Deserialize)]
struct CreditsBalance {
    balance: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserProfile {
    pub id: i64,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

impl AuthClient {
    #[must_use]
    pub const fn new(config: Config) -> Self {
        Self { config }
    }

    #[must_use]
    pub fn from_env() -> Self {
        Self::new(Config::default())
    }

    #[must_use]
    pub const fn config(&self) -> &Config {
        &self.config
    }

    pub fn send_email_code(&self, email: &str) -> Result<String, AuthError> {
        let email = normalize_email(email);
        if !valid_email(&email) {
            return Err(AuthError::InvalidEmail);
        }
        let body = SendEmailCodeRequest {
            email,
            channel: self.config.channel.clone(),
            app: self.config.app.clone(),
        };
        let env = self.post("/user/getEmailRegisterValidCode", None, &body)?;
        env.into_data_string()
    }

    pub fn login_by_email(
        &self,
        email: &str,
        code: &str,
        req_no: &str,
    ) -> Result<String, AuthError> {
        let email = normalize_email(email);
        let code = normalize_otp(code);
        if !valid_email(&email) {
            return Err(AuthError::InvalidEmail);
        }
        if code.len() != crate::config::EMAIL_OTP_LENGTH {
            return Err(AuthError::OtpRequired);
        }
        if req_no.trim().is_empty() {
            return Err(AuthError::SessionExpired);
        }
        let body = LoginByEmailRequest {
            email,
            valid_code: code,
            valid_code_req_no: req_no.to_string(),
            invite_code: self.config.invite_code.clone(),
            channel: self.config.channel.clone(),
            device: String::new(),
            app: self.config.app.clone(),
        };
        let env = self.post("/user/doLoginByEmail", None, &body)?;
        let code = env.code;
        match env.into_jwt() {
            Ok(token) => Ok(token),
            Err(AuthError::Server(msg)) if is_invalid_otp(&msg, Some(code)) => {
                Err(AuthError::InvalidCode)
            }
            Err(error) => Err(map_verify_error(error)),
        }
    }

    pub fn complete_login(
        &self,
        email: &str,
        code: &str,
        req_no: &str,
    ) -> Result<Session, AuthError> {
        let email = normalize_email(email);
        let token = self.login_by_email(&email, code, req_no)?;
        match self.fetch_me(&token) {
            Ok(profile) => {
                let display_name = profile
                    .nickname
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| display_name_from_email(&email));
                let email = profile
                    .email
                    .filter(|value| !value.is_empty())
                    .unwrap_or(email);
                Ok(Session {
                    access_token: token,
                    email,
                    display_name,
                    user_id: Some(profile.id),
                })
            }
            Err(_) => Ok(Session {
                access_token: token,
                email: email.clone(),
                display_name: display_name_from_email(&email),
                user_id: None,
            }),
        }
    }

    /// Reads the account-scoped credit balance. This never mutates the
    /// session: callers must treat `AuthRequired` as a display error, not as
    /// a reason to sign the user out from a background refresh.
    pub fn credits_balance(
        &self,
        access_token: &str,
    ) -> Result<i64, AuthError> {
        let env = self.get("/credits/balance", Some(access_token))?;
        let data: CreditsBalance = env.into_data()?;
        Ok(data.balance)
    }

    pub fn fetch_me(
        &self,
        access_token: &str,
    ) -> Result<UserProfile, AuthError> {
        let env = self.get("/user/me", Some(access_token))?;
        env.into_data()
    }

    pub fn available_models(
        &self,
        access_token: &str,
    ) -> Result<AvailableModels, AuthError> {
        self.available_models_category(access_token, 1)
    }

    /// `category` 1 is chat, 4 is video, 6 is image, 8 is speech. Other values are refused.
    pub fn available_models_category(
        &self,
        access_token: &str,
        category: u8,
    ) -> Result<AvailableModels, AuthError> {
        if !matches!(category, 1 | 4 | 6 | 8) {
            return Err(AuthError::Server("unsupported model category".into()));
        }
        let mut query = reqwest::Url::parse("https://catalog.invalid/")
            .map_err(|_| AuthError::Transport)?;
        query
            .query_pairs_mut()
            .append_pair("category", &category.to_string())
            .append_pair("app", &self.config.app);
        let path = format!(
            "/api/v2/model/availableListClaw?{}",
            query.query().unwrap_or_default()
        );
        let env = self.get(&path, Some(access_token))?;
        let data = env.into_data::<Value>()?;
        let mut catalog = parse_available_models(&data)?;
        let origin = reqwest::Url::parse(&self.config.effective_base_url())
            .map_err(|_| AuthError::Transport)?;
        let original_count = catalog.cloud.len();
        catalog.cloud.retain(|model| {
            is_trusted_model_endpoint(&origin, &model.endpoint)
        });
        if catalog.cloud.len() != original_count {
            return Err(AuthError::Server(
                "model catalog contains an untrusted endpoint".into(),
            ));
        }
        Ok(catalog)
    }

    /// Lightweight reachability check against the configured API root.
    pub fn diagnose_network(&self) -> bool {
        let Ok(client) = http_client() else {
            return false;
        };
        let url = format!("{}/", self.config.effective_base_url());
        match client.get(&url).timeout(Duration::from_secs(8)).send() {
            Ok(response) => response.status().as_u16() < 500,
            Err(_) => false,
        }
    }

    pub(crate) fn post(
        &self,
        path: &str,
        bearer: Option<&str>,
        body: &impl Serialize,
    ) -> Result<FlowyEnvelope, AuthError> {
        let started = std::time::Instant::now();
        let client = http_client()?;
        let url = self.url(path);
        let safe_url = flowy_net::sanitize_url_for_log(&url);
        let mut request = client
            .post(&url)
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .header("Content-Type", "application/json")
            .header("User-Agent", user_agent())
            .json(body);
        if let Some(token) = bearer {
            request = request
                .header("Authorization", format!("Bearer {token}"))
                .header("token", token);
        }
        let response = match request.send() {
            Ok(response) => response,
            Err(error) => {
                let duration_ms = u64::try_from(started.elapsed().as_millis())
                    .unwrap_or(u64::MAX);
                tracing::warn!(
                    target: "flowy.auth",
                    method = "POST",
                    url = %safe_url,
                    has_bearer = bearer.is_some(),
                    duration_ms,
                    is_timeout = error.is_timeout(),
                    is_connect = error.is_connect(),
                    error = %error,
                    "auth HTTP request failed"
                );
                return Err(AuthError::Transport);
            }
        };
        let status = response.status().as_u16();
        let outcome = parse_response(response, bearer.is_none());
        let duration_ms =
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match &outcome {
            Ok(env) => {
                tracing::debug!(
                    target: "flowy.auth",
                    method = "POST",
                    url = %safe_url,
                    has_bearer = bearer.is_some(),
                    status,
                    code = env.code,
                    duration_ms,
                    "auth HTTP request completed"
                );
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.auth",
                    method = "POST",
                    url = %safe_url,
                    has_bearer = bearer.is_some(),
                    status,
                    duration_ms,
                    error = %error,
                    "auth HTTP request rejected"
                );
            }
        }
        outcome
    }

    pub(crate) fn get(
        &self,
        path: &str,
        bearer: Option<&str>,
    ) -> Result<FlowyEnvelope, AuthError> {
        let started = std::time::Instant::now();
        let client = http_client()?;
        let url = self.url(path);
        let safe_url = flowy_net::sanitize_url_for_log(&url);
        let mut request = client
            .get(&url)
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .header("User-Agent", user_agent());
        if let Some(token) = bearer {
            request = request
                .header("Authorization", format!("Bearer {token}"))
                .header("token", token);
        }
        let response = match request.send() {
            Ok(response) => response,
            Err(error) => {
                let duration_ms = u64::try_from(started.elapsed().as_millis())
                    .unwrap_or(u64::MAX);
                tracing::warn!(
                    target: "flowy.auth",
                    method = "GET",
                    url = %safe_url,
                    has_bearer = bearer.is_some(),
                    duration_ms,
                    is_timeout = error.is_timeout(),
                    is_connect = error.is_connect(),
                    error = %error,
                    "auth HTTP request failed"
                );
                return Err(AuthError::Transport);
            }
        };
        let status = response.status().as_u16();
        let outcome = parse_response(response, bearer.is_none());
        let duration_ms =
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match &outcome {
            Ok(env) => {
                tracing::debug!(
                    target: "flowy.auth",
                    method = "GET",
                    url = %safe_url,
                    has_bearer = bearer.is_some(),
                    status,
                    code = env.code,
                    duration_ms,
                    "auth HTTP request completed"
                );
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.auth",
                    method = "GET",
                    url = %safe_url,
                    has_bearer = bearer.is_some(),
                    status,
                    duration_ms,
                    error = %error,
                    "auth HTTP request rejected"
                );
            }
        }
        outcome
    }

    /// Blocking request with the signed-in bearer token.
    ///
    /// The status and body are returned as the gateway sent them, including
    /// 4xx and 5xx. Callers classify those. This method does not log the body.
    pub fn authorized_send(
        &self,
        method: &str,
        path: &str,
        access_token: &str,
        body: Option<&[u8]>,
    ) -> Result<AuthorizedBody, AuthError> {
        self.authorized_send_with_timeout(
            method,
            path,
            access_token,
            body,
            REQUEST_TIMEOUT_SECS,
        )
    }

    /// Same as [`Self::authorized_send`], with a caller-chosen timeout.
    ///
    /// Media submits use [`MEDIA_REQUEST_TIMEOUT_SECS`] because the model may
    /// not return a task id inside the ordinary 30-second budget.
    pub fn authorized_send_with_timeout(
        &self,
        method: &str,
        path: &str,
        access_token: &str,
        body: Option<&[u8]>,
        timeout_secs: u64,
    ) -> Result<AuthorizedBody, AuthError> {
        self.authorized_send_with_headers(
            method,
            path,
            access_token,
            body,
            timeout_secs,
            &[],
        )
    }

    /// Same as [`Self::authorized_send_with_timeout`], plus caller billing headers.
    pub fn authorized_send_with_headers(
        &self,
        method: &str,
        path: &str,
        access_token: &str,
        body: Option<&[u8]>,
        timeout_secs: u64,
        extra_headers: &[(&str, &str)],
    ) -> Result<AuthorizedBody, AuthError> {
        let token = access_token.trim();
        if token.is_empty() {
            return Err(AuthError::AuthRequired);
        }
        if path.contains("://") || path.trim().starts_with("//") {
            return Err(AuthError::Server(
                "authorized requests stay on the signed-in API host".into(),
            ));
        }
        let url = self.url(path);
        let method_name = method.trim().to_ascii_uppercase();
        if method_name != "GET"
            && method_name != "POST"
            && method_name != "DELETE"
        {
            return Err(AuthError::Server(
                "authorized requests are GET, POST, or DELETE".into(),
            ));
        }
        if (method_name == "GET" && body.is_some())
            || (method_name == "DELETE" && body.is_some())
        {
            return Err(AuthError::Server(
                "authorized requests are GET, POST, or DELETE".into(),
            ));
        }
        let headers = extra_headers
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect::<Vec<_>>();
        let body = body.map(ToOwned::to_owned);
        let token = token.to_string();
        if method_name == "GET" {
            return get_with_proxy_fallback(|client| {
                send_authorized(
                    client,
                    &method_name,
                    &url,
                    &token,
                    body.as_deref(),
                    timeout_secs,
                    &headers,
                )
            });
        }
        let client = http_client()?;
        send_authorized(
            &client,
            &method_name,
            &url,
            &token,
            body.as_deref(),
            timeout_secs,
            &headers,
        )
    }

    /// Unauthenticated GET for public TV and campaign pages.
    pub fn public_get(&self, path: &str) -> Result<AuthorizedBody, AuthError> {
        if path.contains("://") || path.trim().starts_with("//") {
            return Err(AuthError::Server(
                "public requests stay on the signed-in API host".into(),
            ));
        }
        let url = self.url(path);
        get_with_proxy_fallback(|client| send_public(client, &url))
    }

    fn url(&self, path: &str) -> String {
        let base = self.config.effective_base_url();
        let path = path.trim().trim_start_matches('/');
        format!("{base}/{path}")
    }
}

impl FlowyEnvelope {
    fn into_jwt(self) -> Result<String, AuthError> {
        if self.code == 401 {
            return Err(AuthError::AuthRequired);
        }
        if self.code != 200 {
            return Err(AuthError::Server(self.msg));
        }
        match self.data {
            Value::String(token) if !token.is_empty() => Ok(token),
            _ => Err(AuthError::Server(
                "login response data is not a JWT string".into(),
            )),
        }
    }

    fn into_data_string(self) -> Result<String, AuthError> {
        if self.code == 401 {
            return Err(AuthError::AuthRequired);
        }
        if self.code != 200 {
            return Err(AuthError::Server(self.msg));
        }
        match self.data {
            Value::String(value) if !value.is_empty() => Ok(value),
            _ => Err(AuthError::Server(
                "success envelope missing string data".into(),
            )),
        }
    }

    pub(crate) fn into_data<T: for<'de> Deserialize<'de>>(
        self,
    ) -> Result<T, AuthError> {
        if self.code == 401 {
            return Err(AuthError::AuthRequired);
        }
        if self.code != 200 {
            return Err(AuthError::Server(self.msg));
        }
        serde_json::from_value(self.data).map_err(|_| {
            AuthError::Server("success envelope data decode failed".into())
        })
    }
}

fn parse_response(
    response: reqwest::blocking::Response,
    is_auth_flow: bool,
) -> Result<FlowyEnvelope, AuthError> {
    let status = response.status().as_u16();
    let body = response.text().map_err(|_| AuthError::Transport)?;
    if status == 401 {
        return Err(AuthError::AuthRequired);
    }
    let env: FlowyEnvelope = serde_json::from_str(&body).map_err(|_| {
        if status >= 400 {
            AuthError::Transport
        } else {
            AuthError::Server("not valid Flowy JSON envelope".into())
        }
    })?;
    if env.code == 401 {
        return Err(AuthError::AuthRequired);
    }
    if is_auth_flow {
        if is_invalid_otp(&env.msg, Some(env.code)) {
            return Err(AuthError::InvalidCode);
        }
        if is_session_expired_message(&env.msg) {
            return Err(AuthError::SessionExpired);
        }
    }
    if env.code != 200 && status >= 400 {
        return Err(AuthError::Server(env.msg));
    }
    Ok(env)
}

fn is_loopback_http_origin(origin: &reqwest::Url) -> bool {
    origin.scheme() == "http"
        && match origin.host_str() {
            Some("127.0.0.1" | "localhost" | "[::1]") => true,
            Some(host) => host
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|ip| ip.is_loopback()),
            None => false,
        }
}

fn is_trusted_model_endpoint(origin: &reqwest::Url, endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint).is_ok_and(|url| {
        let scheme_ok =
            url.scheme() == "https" || is_loopback_http_origin(origin);
        scheme_ok
            && url.origin() == origin.origin()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

fn elapsed_ms(started: std::time::Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn http_client() -> Result<reqwest::blocking::Client, AuthError> {
    flowy_net::blocking_client().map_err(|_| AuthError::Transport)
}

fn http_client_direct() -> Result<reqwest::blocking::Client, AuthError> {
    flowy_net::blocking_client_direct().map_err(|_| AuthError::Transport)
}

fn proxy_in_use() -> bool {
    flowy_net::effective_proxy_fingerprint() != "direct"
}

fn get_with_proxy_fallback<F>(op: F) -> Result<AuthorizedBody, AuthError>
where
    F: Fn(&reqwest::blocking::Client) -> Result<AuthorizedBody, AuthError>,
{
    if !proxy_in_use() {
        return op(&http_client()?);
    }
    // OS proxy on this machine has hung 30s GETs even when a direct request
    // succeeds. Try the direct client first so plaza browse is not blocked by
    // a stalled proxy hop; fall back to the proxied client if direct fails.
    match op(&http_client_direct()?) {
        Ok(body) => Ok(body),
        Err(direct_error) => match op(&http_client()?) {
            Ok(body) => Ok(body),
            Err(_) => Err(direct_error),
        },
    }
}

fn send_authorized(
    client: &reqwest::blocking::Client,
    method_name: &str,
    url: &str,
    token: &str,
    body: Option<&[u8]>,
    timeout_secs: u64,
    extra_headers: &[(String, String)],
) -> Result<AuthorizedBody, AuthError> {
    let safe_url = flowy_net::sanitize_url_for_log(url);
    let mut request = match method_name {
        "GET" if body.is_none() => client.get(url),
        "POST" => client.post(url),
        "DELETE" if body.is_none() => client.delete(url),
        _ => {
            return Err(AuthError::Server(
                "authorized requests are GET, POST, or DELETE".into(),
            ));
        }
    };
    request = request
        .timeout(Duration::from_secs(timeout_secs))
        .header("User-Agent", user_agent())
        .header("Authorization", format!("Bearer {token}"))
        .header("token", token);
    for (name, value) in extra_headers {
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        if name.eq_ignore_ascii_case("authorization")
            || name.eq_ignore_ascii_case("token")
        {
            continue;
        }
        request = request.header(name, value);
    }
    if let Some(body) = body {
        request = request
            .header("Content-Type", "application/json")
            .body(body.to_vec());
    }
    let started = std::time::Instant::now();
    let response = match request.send() {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(
                target: "flowy.auth",
                method = %method_name,
                url = %safe_url,
                duration_ms = elapsed_ms(started),
                is_timeout = error.is_timeout(),
                error = %error,
                "authorized HTTP request failed"
            );
            return Err(AuthError::Transport);
        }
    };
    let status = response.status().as_u16();
    let bytes = match response.bytes() {
        Ok(bytes) => bytes.to_vec(),
        Err(error) => {
            tracing::warn!(
                target: "flowy.auth",
                method = %method_name,
                url = %safe_url,
                status,
                duration_ms = elapsed_ms(started),
                error = %error,
                "authorized HTTP body failed"
            );
            return Err(AuthError::Transport);
        }
    };
    tracing::debug!(
        target: "flowy.auth",
        method = %method_name,
        url = %safe_url,
        status,
        bytes = bytes.len(),
        duration_ms = elapsed_ms(started),
        "authorized HTTP request completed"
    );
    Ok(AuthorizedBody { status, bytes })
}

fn send_public(
    client: &reqwest::blocking::Client,
    url: &str,
) -> Result<AuthorizedBody, AuthError> {
    let safe_url = flowy_net::sanitize_url_for_log(url);
    let started = std::time::Instant::now();
    let response = match client
        .get(url)
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .header("User-Agent", user_agent())
        .send()
    {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(
                target: "flowy.auth",
                method = "GET",
                url = %safe_url,
                duration_ms = elapsed_ms(started),
                is_timeout = error.is_timeout(),
                error = %error,
                "public HTTP request failed"
            );
            return Err(AuthError::Transport);
        }
    };
    let status = response.status().as_u16();
    let bytes = match response.bytes() {
        Ok(bytes) => bytes.to_vec(),
        Err(error) => {
            tracing::warn!(
                target: "flowy.auth",
                method = "GET",
                url = %safe_url,
                status,
                duration_ms = elapsed_ms(started),
                error = %error,
                "public HTTP body failed"
            );
            return Err(AuthError::Transport);
        }
    };
    Ok(AuthorizedBody { status, bytes })
}

fn user_agent() -> String {
    format!("FlowyGPUI/{}", env!("CARGO_PKG_VERSION"))
}

#[must_use]
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

#[must_use]
pub fn normalize_otp(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_digit)
        .take(crate::config::EMAIL_OTP_LENGTH)
        .collect()
}

#[must_use]
pub fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
}

#[must_use]
pub fn display_name_from_email(email: &str) -> String {
    let local = email.split('@').next().unwrap_or(email);
    let mut chars = local.chars();
    let Some(first) = chars.next() else {
        return "用户".to_string();
    };
    let mut name = first.to_uppercase().collect::<String>();
    name.extend(chars);
    name
}

fn map_verify_error(error: AuthError) -> AuthError {
    match error {
        AuthError::Server(msg) if is_session_expired_message(&msg) => {
            AuthError::SessionExpired
        }
        AuthError::Server(msg) if is_invalid_otp(&msg, None) => {
            AuthError::InvalidCode
        }
        other => other,
    }
}

fn is_session_expired_message(message: &str) -> bool {
    let normalized = message.to_ascii_lowercase();
    // Flowy returns one envelope for a wrong code and a dead code:
    // "Invalid or expired verification code". The parent login UI treats that
    // as a retryable mismatch ("验证码不正确，请重试"), not as an expired session.
    if normalized.contains("invalid or expired")
        || normalized.contains("invalid_or_expired")
    {
        return false;
    }
    normalized.contains("expired")
        || normalized.contains("session expired")
        || message.contains("过期")
        || message.contains("会话失效")
}

fn is_invalid_otp(message: &str, status_like_code: Option<i32>) -> bool {
    if is_session_expired_message(message) {
        return false;
    }
    let normalized = message.to_ascii_lowercase();
    let explicit = message.contains("验证码错误")
        || message.contains("验证码无效")
        || message.contains("验证码不正确")
        || ((normalized.contains("invalid")
            || normalized.contains("incorrect")
            || normalized.contains("wrong"))
            && (normalized.contains("code")
                || normalized.contains("otp")
                || normalized.contains("verification")));
    matches!(status_like_code, Some(400 | 422)) || explicit
}

#[cfg(test)]
mod tests {
    use super::{
        is_invalid_otp, is_session_expired_message, normalize_otp, valid_email,
    };

    #[test]
    fn credits_balance_requires_the_success_envelope_and_a_balance() {
        use super::FlowyEnvelope;

        let ok = FlowyEnvelope {
            code: 200,
            msg: "Success".into(),
            data: serde_json::json!({ "balance": 179_620 }),
        };
        let balance: super::CreditsBalance = ok.into_data().unwrap();
        assert_eq!(balance.balance, 179_620);

        let failed = FlowyEnvelope {
            code: 500,
            msg: "boom".into(),
            data: serde_json::json!({ "balance": 1 }),
        };
        assert!(failed.into_data::<super::CreditsBalance>().is_err());

        let malformed = FlowyEnvelope {
            code: 200,
            msg: String::new(),
            data: serde_json::json!({ "not_balance": 1 }),
        };
        assert!(malformed.into_data::<super::CreditsBalance>().is_err());
    }

    #[test]
    fn email_and_otp_helpers() {
        assert!(valid_email("ada@example.com"));
        assert!(!valid_email("not-an-email"));
        assert_eq!(normalize_otp("12a34b56"), "123456");
    }

    #[test]
    fn classifies_invalid_otp_without_expiry() {
        assert!(is_invalid_otp("验证码无效", Some(422)));
        assert!(is_invalid_otp("wrong verification code", Some(500)));
        assert!(!is_invalid_otp("verification code expired", Some(422)));
    }

    #[test]
    fn attempt_limits_do_not_expire_the_otp_session() {
        assert!(!is_session_expired_message("too many attempts"));
        assert!(!is_session_expired_message("验证码错误次数过多"));
        assert!(is_invalid_otp("验证码错误次数过多", Some(400)));
    }

    #[test]
    fn only_genuine_expiry_ends_the_otp_session() {
        assert!(is_session_expired_message("verification code expired"));
        assert!(is_session_expired_message("验证码已过期"));
        assert!(is_session_expired_message("会话失效，请重新登录"));
    }

    #[test]
    fn upstream_invalid_or_expired_stays_retryable() {
        let message = "Invalid or expired verification code";
        assert!(!is_session_expired_message(message));
        assert!(is_invalid_otp(message, Some(400)));
        assert!(is_invalid_otp(message, None));
    }

    #[test]
    fn model_endpoint_allows_https_and_exact_loopback_http_origin_only() {
        let https_origin =
            reqwest::Url::parse("https://server.flowyaipc.com/claw").unwrap();
        assert!(super::is_trusted_model_endpoint(
            &https_origin,
            "https://server.flowyaipc.com/claw/v1"
        ));
        assert!(!super::is_trusted_model_endpoint(
            &https_origin,
            "http://server.flowyaipc.com/claw/v1"
        ));
        assert!(!super::is_trusted_model_endpoint(
            &https_origin,
            "https://evil.example.com/claw/v1"
        ));

        // Remote plain HTTP must remain rejected even on matching origin.
        let remote_http =
            reqwest::Url::parse("http://remote.example.com/claw").unwrap();
        assert!(!super::is_trusted_model_endpoint(
            &remote_http,
            "http://remote.example.com/claw/v1"
        ));

        // Loopback plain HTTP is permitted only when origin and port match cleanly.
        let local_origin =
            reqwest::Url::parse("http://127.0.0.1:18765/claw").unwrap();
        assert!(super::is_trusted_model_endpoint(
            &local_origin,
            "http://127.0.0.1:18765/claw/v1"
        ));
        assert!(!super::is_trusted_model_endpoint(
            &local_origin,
            "http://127.0.0.1:19999/claw/v1"
        ));
        assert!(!super::is_trusted_model_endpoint(
            &local_origin,
            "http://localhost:18765/claw/v1"
        ));
        assert!(!super::is_trusted_model_endpoint(
            &local_origin,
            "http://127.0.0.1:18765/claw/v1?token=leak"
        ));

        let v6_origin = reqwest::Url::parse("http://[::1]:18765/claw").unwrap();
        assert!(super::is_trusted_model_endpoint(
            &v6_origin,
            "http://[::1]:18765/claw/v1"
        ));
    }
}

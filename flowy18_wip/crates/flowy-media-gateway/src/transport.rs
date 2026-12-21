//! Signed-in JSON call. The body is not written to the log.

use flowy_auth::{
    AuthClient, AuthError, MEDIA_REQUEST_TIMEOUT_SECS, REQUEST_TIMEOUT_SECS,
};
use serde_json::Value;

#[derive(Debug)]
pub struct GatewayResponse {
    pub status: u16,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum GatewayError {
    Auth(AuthError),
    Transport,
    Body,
}

pub fn post_json(
    client: &AuthClient,
    access_token: &str,
    path: &str,
    body: &Value,
) -> Result<GatewayResponse, GatewayError> {
    send(
        client,
        "POST",
        access_token,
        path,
        Some(body),
        MEDIA_REQUEST_TIMEOUT_SECS,
    )
}

pub fn get_path(
    client: &AuthClient,
    access_token: &str,
    path: &str,
) -> Result<GatewayResponse, GatewayError> {
    send(
        client,
        "GET",
        access_token,
        path,
        None,
        REQUEST_TIMEOUT_SECS,
    )
}

pub fn delete_path(
    client: &AuthClient,
    access_token: &str,
    path: &str,
) -> Result<GatewayResponse, GatewayError> {
    send(
        client,
        "DELETE",
        access_token,
        path,
        None,
        REQUEST_TIMEOUT_SECS,
    )
}

fn send(
    client: &AuthClient,
    method: &str,
    access_token: &str,
    path: &str,
    body: Option<&Value>,
    timeout_secs: u64,
) -> Result<GatewayResponse, GatewayError> {
    let bytes = match body {
        Some(body) => {
            Some(serde_json::to_vec(body).map_err(|_| GatewayError::Body)?)
        }
        None => None,
    };
    let response = client
        .authorized_send_with_timeout(
            method,
            path,
            access_token,
            bytes.as_deref(),
            timeout_secs,
        )
        .map_err(|error| match error {
            AuthError::Transport => GatewayError::Transport,
            other => GatewayError::Auth(other),
        })?;
    Ok(GatewayResponse {
        status: response.status,
        bytes: response.bytes,
    })
}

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
    post_json_with_headers(client, access_token, path, body, &[])
}

pub fn post_json_with_headers(
    client: &AuthClient,
    access_token: &str,
    path: &str,
    body: &Value,
    extra_headers: &[(&str, &str)],
) -> Result<GatewayResponse, GatewayError> {
    send(
        client,
        "POST",
        access_token,
        path,
        Some(body),
        MEDIA_REQUEST_TIMEOUT_SECS,
        extra_headers,
    )
}

pub fn get_path(
    client: &AuthClient,
    access_token: &str,
    path: &str,
) -> Result<GatewayResponse, GatewayError> {
    get_path_with_headers(client, access_token, path, &[])
}

pub fn get_path_with_headers(
    client: &AuthClient,
    access_token: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
) -> Result<GatewayResponse, GatewayError> {
    send(
        client,
        "GET",
        access_token,
        path,
        None,
        REQUEST_TIMEOUT_SECS,
        extra_headers,
    )
}

pub fn public_get(
    client: &AuthClient,
    path: &str,
) -> Result<GatewayResponse, GatewayError> {
    let response = client.public_get(path).map_err(|error| match error {
        flowy_auth::AuthError::Transport => GatewayError::Transport,
        other => GatewayError::Auth(other),
    })?;
    Ok(GatewayResponse {
        status: response.status,
        bytes: response.bytes,
    })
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
        &[],
    )
}

fn send(
    client: &AuthClient,
    method: &str,
    access_token: &str,
    path: &str,
    body: Option<&Value>,
    timeout_secs: u64,
    extra_headers: &[(&str, &str)],
) -> Result<GatewayResponse, GatewayError> {
    let bytes = match body {
        Some(body) => {
            Some(serde_json::to_vec(body).map_err(|_| GatewayError::Body)?)
        }
        None => None,
    };
    let response = client
        .authorized_send_with_headers(
            method,
            path,
            access_token,
            bytes.as_deref(),
            timeout_secs,
            extra_headers,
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

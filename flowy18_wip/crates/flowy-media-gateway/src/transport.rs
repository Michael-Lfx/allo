//! Signed-in JSON call. The body is not written to the log.

use flowy_auth::{AuthClient, AuthError};
use serde_json::Value;

#[derive(Debug)]
pub struct GatewayResponse {
    pub status: u16,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum GatewayError {
    Auth(AuthError),
    Body,
}

pub fn post_json(
    client: &AuthClient,
    access_token: &str,
    path: &str,
    body: &Value,
) -> Result<GatewayResponse, GatewayError> {
    send(client, "POST", access_token, path, Some(body))
}

pub fn get_path(
    client: &AuthClient,
    access_token: &str,
    path: &str,
) -> Result<GatewayResponse, GatewayError> {
    send(client, "GET", access_token, path, None)
}

pub fn delete_path(
    client: &AuthClient,
    access_token: &str,
    path: &str,
) -> Result<GatewayResponse, GatewayError> {
    send(client, "DELETE", access_token, path, None)
}

fn send(
    client: &AuthClient,
    method: &str,
    access_token: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<GatewayResponse, GatewayError> {
    let bytes = match body {
        Some(body) => {
            Some(serde_json::to_vec(body).map_err(|_| GatewayError::Body)?)
        }
        None => None,
    };
    let response = client
        .authorized_send(method, path, access_token, bytes.as_deref())
        .map_err(GatewayError::Auth)?;
    Ok(GatewayResponse {
        status: response.status,
        bytes: response.bytes,
    })
}

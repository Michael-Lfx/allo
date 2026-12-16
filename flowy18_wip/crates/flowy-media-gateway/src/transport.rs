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
    let bytes = serde_json::to_vec(body).map_err(|_| GatewayError::Body)?;
    let response = client
        .authorized_send("POST", path, access_token, Some(&bytes))
        .map_err(GatewayError::Auth)?;
    Ok(GatewayResponse {
        status: response.status,
        bytes: response.bytes,
    })
}

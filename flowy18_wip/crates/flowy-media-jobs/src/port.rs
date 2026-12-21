//! Network port used by the executor.
//!
//! API calls stay on the signed-in host. Downloads and presigned uploads use
//! absolute `https` URLs and never send the bearer token.

use flowy_auth::AuthClient;
use flowy_media_gateway::{GatewayError, delete_path, get_path, post_json};
use serde_json::Value;

#[derive(Debug)]
pub struct PortResponse {
    pub status: u16,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum PortFault {
    Auth,
    Transport,
    Body,
}

pub trait MediaPort {
    fn post_json(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<PortResponse, PortFault>;

    fn get(&self, path: &str) -> Result<PortResponse, PortFault>;

    fn delete(&self, path: &str) -> Result<PortResponse, PortFault>;

    fn put_bytes(
        &self,
        url: &str,
        headers: &[(String, String)],
        bytes: &[u8],
    ) -> Result<(), PortFault>;

    fn download(&self, url: &str) -> Result<Vec<u8>, PortFault>;
}

pub struct HttpPort {
    client: AuthClient,
    token: String,
}

impl std::fmt::Debug for HttpPort {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("HttpPort").finish_non_exhaustive()
    }
}

impl HttpPort {
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            client: AuthClient::from_env(),
            token: token.into(),
        }
    }
}

impl MediaPort for HttpPort {
    fn post_json(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<PortResponse, PortFault> {
        match post_json(&self.client, &self.token, path, body) {
            Ok(response) => Ok(PortResponse {
                status: response.status,
                bytes: response.bytes,
            }),
            Err(GatewayError::Auth(_)) => Err(PortFault::Auth),
            Err(GatewayError::Transport) => Err(PortFault::Transport),
            Err(GatewayError::Body) => Err(PortFault::Body),
        }
    }

    fn get(&self, path: &str) -> Result<PortResponse, PortFault> {
        match get_path(&self.client, &self.token, path) {
            Ok(response) => Ok(PortResponse {
                status: response.status,
                bytes: response.bytes,
            }),
            Err(GatewayError::Auth(_)) => Err(PortFault::Auth),
            Err(GatewayError::Transport) => Err(PortFault::Transport),
            Err(GatewayError::Body) => Err(PortFault::Body),
        }
    }

    fn delete(&self, path: &str) -> Result<PortResponse, PortFault> {
        match delete_path(&self.client, &self.token, path) {
            Ok(response) => Ok(PortResponse {
                status: response.status,
                bytes: response.bytes,
            }),
            Err(GatewayError::Auth(_)) => Err(PortFault::Auth),
            Err(GatewayError::Transport) => Err(PortFault::Transport),
            Err(GatewayError::Body) => Err(PortFault::Body),
        }
    }

    fn put_bytes(
        &self,
        url: &str,
        headers: &[(String, String)],
        bytes: &[u8],
    ) -> Result<(), PortFault> {
        let client =
            flowy_net::blocking_client().map_err(|_| PortFault::Transport)?;
        let mut request = client.put(require_https(url)?).body(bytes.to_vec());
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let response = request.send().map_err(|_| PortFault::Transport)?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(PortFault::Transport)
        }
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, PortFault> {
        let client =
            flowy_net::blocking_client().map_err(|_| PortFault::Transport)?;
        let response = client
            .get(require_https(url)?)
            .send()
            .map_err(|_| PortFault::Transport)?;
        if !response.status().is_success() {
            return Err(PortFault::Transport);
        }
        let bytes = response.bytes().map_err(|_| PortFault::Transport)?;
        if bytes.len() > 80_000_000 {
            return Err(PortFault::Body);
        }
        Ok(bytes.to_vec())
    }
}

fn require_https(url: &str) -> Result<&str, PortFault> {
    if url.starts_with("https://") {
        Ok(url)
    } else {
        Err(PortFault::Body)
    }
}

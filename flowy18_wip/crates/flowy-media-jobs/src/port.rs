//! Network port used by the executor.
//!
//! API calls stay on the signed-in host. Downloads and presigned uploads use
//! absolute `http` or `https` URLs and never send the bearer token.

use std::thread;
use std::time::Duration;

use flowy_auth::AuthClient;
use flowy_media_gateway::{GatewayError, delete_path, get_path, post_json};
use reqwest::blocking::Client;
use serde_json::Value;

/// Large result files need a long read window. 1.7.7 used a dedicated OSS
/// client with a 10 minute ceiling for the same class of transfer.
const TRANSFER_TIMEOUT_SECS: u64 = 600;
const CONNECT_TIMEOUT_SECS: u64 = 20;
const TRANSFER_MAX_ATTEMPTS: u32 = 4;
const MAX_DOWNLOAD_BYTES: usize = 80_000_000;
const RETRY_DELAYS_SECS: [u64; 3] = [1, 2, 4];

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
        retry_transfer(|http1| put_once(url, headers, bytes, http1))
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, PortFault> {
        retry_transfer(|http1| download_once(url, http1))
    }
}

fn retry_transfer<T>(
    mut attempt_fn: impl FnMut(bool) -> Result<T, PortFault>,
) -> Result<T, PortFault> {
    let mut last = PortFault::Transport;
    for attempt in 0..TRANSFER_MAX_ATTEMPTS {
        let http1 = attempt > 0;
        match attempt_fn(http1) {
            Ok(value) => return Ok(value),
            Err(PortFault::Body) => return Err(PortFault::Body),
            Err(fault) => last = fault,
        }
        if let Ok(index) = usize::try_from(attempt)
            && let Some(delay) = RETRY_DELAYS_SECS.get(index)
        {
            thread::sleep(Duration::from_secs(*delay));
        }
    }
    Err(last)
}

fn transfer_client(http1: bool) -> Result<Client, PortFault> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .timeout(Duration::from_secs(TRANSFER_TIMEOUT_SECS))
        .tcp_nodelay(true)
        .pool_max_idle_per_host(0);
    if http1 {
        builder = builder.http1_only();
    }
    flowy_net::configure(builder)
        .build()
        .map_err(|_| PortFault::Transport)
}

fn put_once(
    url: &str,
    headers: &[(String, String)],
    bytes: &[u8],
    http1: bool,
) -> Result<(), PortFault> {
    let client = transfer_client(http1)?;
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

fn download_once(url: &str, http1: bool) -> Result<Vec<u8>, PortFault> {
    let client = transfer_client(http1)?;
    let response = client
        .get(require_media_url(url)?)
        .send()
        .map_err(|_| PortFault::Transport)?;
    if !response.status().is_success() {
        return Err(PortFault::Transport);
    }
    let bytes = response.bytes().map_err(|_| PortFault::Transport)?;
    if bytes.is_empty() {
        return Err(PortFault::Transport);
    }
    if bytes.len() > MAX_DOWNLOAD_BYTES {
        return Err(PortFault::Body);
    }
    Ok(bytes.to_vec())
}

fn require_https(url: &str) -> Result<&str, PortFault> {
    if url.starts_with("https://") {
        Ok(url)
    } else {
        Err(PortFault::Body)
    }
}

fn require_media_url(url: &str) -> Result<&str, PortFault> {
    if url.starts_with("https://") || url.starts_with("http://") {
        Ok(url)
    } else {
        Err(PortFault::Body)
    }
}

#[cfg(test)]
mod tests {
    use super::{require_https, require_media_url};

    #[test]
    fn download_keeps_http_and_https_result_urls() {
        assert_eq!(
            require_media_url("https://cdn.example/a.mp4").ok(),
            Some("https://cdn.example/a.mp4")
        );
        assert_eq!(
            require_media_url("http://cdn.example/a.mp4").ok(),
            Some("http://cdn.example/a.mp4")
        );
        assert!(require_media_url("ftp://cdn.example/a.mp4").is_err());
        assert!(require_https("http://cdn.example/a.mp4").is_err());
    }

    #[test]
    #[ignore = "downloads the live storyboard result URL"]
    fn live_storyboard_url_downloads() {
        let url = std::env::var("FLOWY_PROBE_URL").expect("FLOWY_PROBE_URL");
        let port = super::HttpPort::new("probe");
        let bytes = super::MediaPort::download(&port, &url).expect("download");
        assert!(bytes.len() > 1_000);
        assert_eq!(bytes.get(4..8), Some(b"ftyp".as_slice()));
    }
}

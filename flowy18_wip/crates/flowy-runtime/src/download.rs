use super::{Error, Failure, INVALID, Package, Phase, Result};
use flowy_core::{
    fs,
    persistence::{atomic_write_durable, ensure_no_symlink_components},
};
use reqwest::{StatusCode, blocking::Client, header};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const NETWORK: Error = Error::Problem(Failure::Download);
const SAMPLE: Duration = Duration::from_millis(250);
const RESERVE: u64 = 3_000_000_000;

const fn check_space(available: u64, bytes: u64) -> Result<()> {
    if available < RESERVE.saturating_add(bytes) {
        return Err(Error::Problem(Failure::Space));
    }
    Ok(())
}

fn verified(file: &Path, p: &Package) -> Result<bool> {
    let mut hash = Sha256::new();
    let count = io::copy(&mut fs::open_regular_reader(file)?, &mut hash)?;
    Ok(count == p.bytes && format!("{:x}", hash.finalize()) == p.sha256)
}

pub fn fetch(
    root: &Path,
    p: &Package,
    report: &mut impl FnMut(Phase),
) -> Result<PathBuf> {
    let dir = root.join("downloads");
    check_space(fs2::available_space(&dir)?, p.bytes)?;
    let file = dir.join(format!("{}.part", p.sha256));
    let tag = file.with_extension("etag");
    ensure_no_symlink_components(&file)?;
    ensure_no_symlink_components(&tag)?;
    let client = flowy_net::configure(Client::builder())
        .user_agent(concat!("flowy-runtime/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_mins(30))
        .https_only(true)
        .build()?;
    let mut last = NETWORK;
    for attempt in 0..3 {
        let size = fs::probe_symlink_metadata(&file)?.map_or(0, |m| m.len());
        if size > p.bytes {
            fs::remove_file(&file)?;
        }
        if size != p.bytes {
            report(Phase::Download {
                received: if size > p.bytes { 0 } else { size },
                total: p.bytes,
                bytes_per_second: 0,
            });
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(attempt));
            }
            if let Err(e) = transfer(
                &client,
                &p.urls[usize::from(attempt == 1)],
                p,
                &file,
                &tag,
                report,
            ) {
                if matches!(e, Error::Io(_)) {
                    return Err(e);
                }
                tracing::warn!(attempt = attempt + 1, failure = ?e.kind(), "runtime transfer failed");
                last = e;
                continue;
            }
        }
        report(Phase::Verifying);
        if verified(&file, p)? {
            let _ = fs::remove_file(&tag);
            return Ok(file);
        }
        fs::remove_file(&file)?;
        last = INVALID;
    }
    Err(last)
}

fn transfer(
    client: &Client,
    url: &str,
    p: &Package,
    path: &Path,
    tag: &Path,
    report: &mut impl FnMut(Phase),
) -> Result<()> {
    let mut offset = fs::probe_symlink_metadata(path)?.map_or(0, |m| m.len());
    let validator = fs::read_to_string(tag).unwrap_or_default();
    let mut req = client.get(url).header(header::ACCEPT_ENCODING, "identity");
    if offset > 0 && !validator.is_empty() {
        req = req.header(header::RANGE, format!("bytes={offset}-"));
        req = req.header(header::IF_RANGE, &validator);
    }
    let mut response = req.send().map_err(|err| {
        tracing::warn!(
            connect = err.is_connect(),
            timeout = err.is_timeout(),
            redirect = err.is_redirect(),
            "runtime request failed"
        );
        NETWORK
    })?;
    let etag = response
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .filter(|s| s.starts_with('"') && s.ends_with('"'))
        .unwrap_or_default()
        .to_owned();
    match response.status() {
        StatusCode::OK => offset = 0,
        StatusCode::PARTIAL_CONTENT => {
            let range = format!("bytes {offset}-{}/{}", p.bytes - 1, p.bytes);
            if validator.is_empty()
                || response
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    != Some(range.as_str())
                || etag != validator
            {
                let _ = fs::remove_file(tag);
                return Err(INVALID);
            }
        }
        StatusCode::RANGE_NOT_SATISFIABLE if offset > 0 => {
            fs::remove_file(path)?;
            return Err(NETWORK);
        }
        status => {
            tracing::warn!(
                status = status.as_u16(),
                "runtime server rejected download"
            );
            return Err(NETWORK);
        }
    }
    if response
        .content_length()
        .is_some_and(|n| n != p.bytes - offset)
    {
        return Err(INVALID);
    }
    let mut file = fs::open_with(
        path,
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(offset != 0)
            .truncate(offset == 0),
    )?;
    atomic_write_durable(tag, etag.as_bytes())?;
    let mut sample = Instant::now();
    let mut previous = offset;
    let mut buf = vec![0; 128 * 1024];
    let progress = |received, bytes_per_second| Phase::Download {
        received,
        total: p.bytes,
        bytes_per_second,
    };
    report(progress(offset, 0));
    loop {
        let n = response.read(&mut buf).map_err(|_| NETWORK)?;
        if n == 0 {
            break;
        }
        offset += n as u64;
        if offset > p.bytes {
            return Err(INVALID);
        }
        file.write_all(&buf[..n])?;
        let elapsed = sample.elapsed();
        if elapsed >= SAMPLE || offset == p.bytes {
            let ms = u64::try_from(elapsed.as_millis())
                .unwrap_or(u64::MAX)
                .max(1);
            report(progress(offset, (offset - previous) * 1000 / ms));
            previous = offset;
            sample = Instant::now();
        }
    }
    if offset != p.bytes {
        return Err(NETWORK);
    }
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn refuses_insufficient_disk_space_and_corrupt_payloads() -> TestResult {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("part");
        let [mut pkg, _] = crate::catalog::packages()?;
        pkg.bytes = 3;
        pkg.sha256 = format!("{:x}", Sha256::digest(b"abc"));
        assert!(matches!(
            check_space(RESERVE + 2, pkg.bytes),
            Err(Error::Problem(Failure::Space))
        ));
        check_space(RESERVE + 3, pkg.bytes)?;
        fs::write(&file, b"abc")?;
        assert!(verified(&file, &pkg)?);
        fs::write(&file, b"abd")?;
        assert!(!verified(&file, &pkg)?);
        Ok(())
    }

    fn server(
        response: &'static str,
    ) -> io::Result<(String, std::thread::JoinHandle<io::Result<String>>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/", listener.local_addr()?);
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut bytes = vec![0; 4096];
            let len = stream.read(&mut bytes)?;
            stream.write_all(response.as_bytes())?;
            Ok(String::from_utf8_lossy(&bytes[..len]).to_lowercase())
        });
        Ok((url, thread))
    }

    #[test]
    fn resume_and_restart_when_validator_changes() -> TestResult {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("part");
        let tag = temp.path().join("tag");
        let pkg = &crate::catalog::packages()?[0];
        let client = Client::builder().no_proxy().build()?;
        let mut small = Package {
            stage: 1,
            file: pkg.file.clone(),
            bytes: 6,
            sha256: String::new(),
            urls: pkg.urls.clone(),
        };
        for (response, expected) in [
            (
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nETag: \"a\"\r\nContent-Length: 3\r\n\r\ndef",
                "abcdef",
            ),
            (
                "HTTP/1.1 200 OK\r\nETag: \"b\"\r\nContent-Length: 6\r\n\r\n123456",
                "123456",
            ),
        ] {
            fs::write(&file, "abc")?;
            fs::write(&tag, "\"a\"")?;
            let (url, t) = server(response)?;
            transfer(&client, &url, &small, &file, &tag, &mut |_| {})?;
            let req = t.join().map_err(|_| io::Error::other("server"))??;
            assert!(
                req.contains("range: bytes=3-")
                    && req.contains("if-range: \"a\"")
            );
            assert_eq!(fs::read_to_string(&file)?, expected);
        }
        small.bytes = 9;
        let (url, t) = server(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-2/9\r\nContent-Length: 3\r\n\r\nabc",
        )?;
        assert!(
            transfer(&client, &url, &small, &file, &tag, &mut |_| {}).is_err()
        );
        t.join().map_err(|_| io::Error::other("server"))??;
        assert_eq!(fs::read_to_string(file)?, "123456");
        Ok(())
    }
}

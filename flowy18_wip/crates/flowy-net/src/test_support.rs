//! Helpers for single-request HTTP loopback fixtures.

use std::io::{self, BufRead, BufReader, Read};
use std::net::TcpStream;

/// Consume the complete fixed-length request before sending a response.
/// Closing with unread POST bytes can reset the response on Windows.
pub fn drain_request(stream: &TcpStream) -> io::Result<()> {
    if stream.read_timeout()?.is_none() {
        stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    }
    read_message(stream)
}

fn read_message(reader: impl Read) -> io::Result<()> {
    let mut input = BufReader::new(reader.take(1024 * 1024));
    let mut length = 0_u64;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value
                    .trim()
                    .parse()
                    .map_err(|_| io::ErrorKind::InvalidData)?;
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                return Err(io::ErrorKind::Unsupported.into());
            }
        }
    }
    if io::copy(&mut input.take(length), &mut io::sink())? != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drains_segmented_body_and_rejects_short_reads() {
        let head = b"POST /test HTTP/1.1\r\ncontent-Length: 2\r\n\r\n";
        read_message(head.as_slice().chain(b"{}".as_slice())).unwrap();
        let err =
            read_message(head.as_slice().chain(b"{".as_slice())).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        read_message(b"GET /test HTTP/1.1\r\n\r\n".as_slice()).unwrap();
    }
}

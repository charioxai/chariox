// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Loopback HTTP fixture helpers that read a full request (headers and
//! `Content-Length` body) before answering and shut down the write half cleanly.
//!
//! Clients such as `ureq` write HTTP headers and request bodies in separate
//! syscalls. A stand-in server that performs a single `read()` and drops the
//! socket while body bytes remain unread causes Linux to send TCP `RST`,
//! turning an otherwise healthy test into a flaky `Connection reset by peer`.

use std::io::{Read, Write};
use std::net::Shutdown;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn parse_content_length(headers: &[u8]) -> usize {
    String::from_utf8_lossy(headers)
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0)
}

pub async fn read_http_request_async(
    stream: &mut tokio::net::TcpStream,
) -> std::io::Result<Vec<u8>> {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(request);
        }
        request.extend_from_slice(&chunk[..read]);
        if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let content_length = parse_content_length(&request[..header_end]);
    while request.len() < header_end + content_length {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        request.extend_from_slice(&chunk[..read]);
    }
    Ok(request)
}

pub async fn write_http_response_async(
    stream: &mut tokio::net::TcpStream,
    response: &[u8],
) -> std::io::Result<()> {
    stream.write_all(response).await?;
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

pub fn read_http_request(stream: &mut std::net::TcpStream) -> std::io::Result<Vec<u8>> {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(request);
        }
        request.extend_from_slice(&chunk[..read]);
        if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let content_length = parse_content_length(&request[..header_end]);
    while request.len() < header_end + content_length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        request.extend_from_slice(&chunk[..read]);
    }
    Ok(request)
}

pub fn write_http_response(
    stream: &mut std::net::TcpStream,
    response: &[u8],
) -> std::io::Result<()> {
    stream.write_all(response)?;
    stream.flush()?;
    let _ = stream.shutdown(Shutdown::Write);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn async_fixture_drains_split_post_body_without_resetting_client() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request_async(&mut stream).await.unwrap();
            write_http_response_async(
                &mut stream,
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            )
            .await
            .unwrap();
            request
        });

        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let body = br#"{"hello":"world"}"#;
        let headers = format!(
            "POST /relay/token HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        client.write_all(headers.as_bytes()).await.unwrap();
        client.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
        client.write_all(body).await.unwrap();
        client.flush().await.unwrap();

        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        assert!(String::from_utf8_lossy(&response).ends_with("\r\n\r\nok"));
        let received = server.await.unwrap();
        assert!(received.ends_with(body));
    }

    #[test]
    fn sync_fixture_drains_split_post_body_without_resetting_client() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_http_request(&mut stream).unwrap();
            write_http_response(
                &mut stream,
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            )
            .unwrap();
            request
        });

        let mut client = std::net::TcpStream::connect(addr).unwrap();
        let body = br#"{"hello":"world"}"#;
        let headers = format!(
            "POST /speech HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        client.write_all(headers.as_bytes()).unwrap();
        client.flush().unwrap();
        std::thread::sleep(Duration::from_millis(25));
        client.write_all(body).unwrap();
        client.flush().unwrap();

        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        assert!(String::from_utf8_lossy(&response).ends_with("\r\n\r\nok"));
        let received = server.join().unwrap();
        assert!(received.ends_with(body));
    }
}

//! The download client against a local listener: the status, the body and the headers it reads.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};

use super::{MAX_DOWNLOAD_BYTES, header, headers_with};
use crate::error::MarketError;
use crate::fuzzwork::BytesHttp;
use crate::http::UreqHttp;

/// Accepts one connection, answers it with `answer` once its request head arrived, and closes.
fn one_request(answer: &str) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local listener");
    let url = format!("http://{}/", listener.local_addr().expect("an address"));
    let answer = answer.to_owned();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("one connection");
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).expect("the request head") == 1
        {
            head.push(byte[0]);
        }
        stream.write_all(answer.as_bytes()).expect("the answer");
    });
    (url, server)
}

/// Accepts one connection and answers with one byte more than the download limit allows.
fn over_long_request() -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local listener");
    let url = format!("http://{}/", listener.local_addr().expect("an address"));
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("one connection");
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).expect("the request head") == 1
        {
            head.push(byte[0]);
        }
        // One byte past the limit, so the reader must stop with the limit error.
        let declared = MAX_DOWNLOAD_BYTES.checked_add(1).expect("a body size");
        let reply =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {declared}\r\nConnection: close\r\n\r\n");
        stream.write_all(reply.as_bytes()).expect("the reply head");
        let chunk = vec![b'x'; 64 * 1024];
        let mut left = declared;
        while left > 0 {
            let take = left.min(64 * 1024);
            let size = usize::try_from(take).expect("a chunk size");
            // The client stops reading at the limit and closes; that ends the writes.
            if stream.write_all(&chunk[..size]).is_err() {
                return;
            }
            // `take` never exceeds `left`, so this cannot saturate.
            left = left.saturating_sub(take);
        }
    });
    (url, server)
}

#[test]
fn the_download_limit_is_64_megabytes() {
    assert_eq!(MAX_DOWNLOAD_BYTES, 64 * 1024 * 1024);
}

#[test]
fn a_header_is_read_as_text_when_present() {
    let headers = headers_with("etag", b"\"a1\"");
    assert_eq!(header(&headers, "etag"), Some("\"a1\"".to_owned()));
    assert_eq!(header(&headers, "last-modified"), None);
}

#[test]
fn a_header_that_is_not_utf8_is_absent() {
    let headers = headers_with("etag", b"\xFF\xFE");
    assert!(headers.get("etag").is_some());
    assert_eq!(header(&headers, "etag"), None);
}

#[test]
fn a_body_over_the_download_limit_is_too_large() {
    let (url, server) = over_long_request();
    let error = UreqHttp::new()
        .get_bytes(&url, None)
        .expect_err("too large");
    assert_eq!(error, MarketError::TooLarge);
    server.join().expect("the server");
}

#[test]
fn a_download_reads_the_status_and_body() {
    let (url, server) =
        one_request("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello");
    let answer = UreqHttp::new().get_bytes(&url, None).expect("download");
    server.join().expect("the server");
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, b"hello");
    assert!(answer.retry_after.is_none());
}

#[test]
fn a_download_reports_a_failed_status() {
    let (url, server) = one_request(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let answer = UreqHttp::new().get_bytes(&url, None).expect("download");
    server.join().expect("the server");
    assert_eq!(answer.status, 503);
    assert!(answer.body.is_empty());
    assert!(answer.retry_after.is_none());
}

#[test]
fn a_download_reads_retry_after() {
    let (url, server) = one_request(
        "HTTP/1.1 429 Too Many Requests\r\nretry-after: 30\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let answer = UreqHttp::new().get_bytes(&url, None).expect("download");
    server.join().expect("the server");
    assert_eq!(answer.status, 429);
    assert_eq!(answer.retry_after, Some(30));
}

//! Minimal synchronous HTTP/1.1 GET client with strict timeouts, size caps, and loopback SSRF checks.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    time::{Duration, Instant},
};

use monitor_core::validate_source_url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
    pub latency_ms: u32,
}

/// Performs a synchronous HTTP/1.1 GET request against `url`.
pub fn fetch(url: &str, allow_remote_targets: bool) -> Result<HttpResponse, String> {
    let parsed = validate_source_url(url, allow_remote_targets)?;
    let addrs = resolve_addrs(&parsed.host, parsed.port, allow_remote_targets)?;

    let started = Instant::now();
    let mut last_err = None;
    let mut stream = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(err) => last_err = Some(err),
        }
    }
    let mut stream = stream.ok_or_else(|| match last_err {
        Some(err) => format!("connection failed: {err}"),
        None => "no reachable address".to_owned(),
    })?;

    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: whatever-monitor\r\nAccept: text/plain; version=0.0.4\r\nConnection: close\r\n\r\n",
        parsed.path_and_query, parsed.host_header
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("write failed: {err}"))?;
    let _ = stream.flush();

    let (status, chunked, content_length, mut leftover) = read_headers(&mut stream)?;
    let body_bytes = if chunked {
        read_chunked_body(&mut stream, &mut leftover)?
    } else if let Some(len) = content_length {
        if len > MAX_BODY_BYTES {
            return Err(format!(
                "response body exceeds limit ({len} > {MAX_BODY_BYTES} bytes)"
            ));
        }
        read_exact_body(&mut stream, &mut leftover, len)?
    } else {
        read_to_end_capped(&mut stream, &mut leftover)?
    };

    let body =
        String::from_utf8(body_bytes).map_err(|_| "response body is not valid UTF-8".to_owned())?;
    let latency_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;

    Ok(HttpResponse {
        status,
        body,
        latency_ms,
    })
}

fn resolve_addrs(
    host: &str,
    port: u16,
    allow_remote_targets: bool,
) -> Result<Vec<SocketAddr>, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|err| format!("could not resolve host '{host}': {err}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("host '{host}' did not resolve to any address"));
    }
    if !allow_remote_targets {
        for addr in &addrs {
            if !addr.ip().is_loopback() {
                return Err(format!(
                    "resolved address {} is not loopback (blocked unless --allow-remote-targets is enabled)",
                    addr.ip()
                ));
            }
        }
    }
    Ok(addrs)
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((pos, pos + 4));
    }
    if let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
        return Some((pos, pos + 2));
    }
    None
}

fn read_headers(stream: &mut TcpStream) -> Result<(u16, bool, Option<usize>, Vec<u8>), String> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let (header_end, body_start) = loop {
        if let Some(found) = find_header_end(&buf) {
            break found;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err("HTTP response headers exceed limit".into());
        }
        let n = stream
            .read(&mut tmp)
            .map_err(|err| format!("read failed: {err}"))?;
        if n == 0 {
            return Err("connection closed before response headers".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let header_text = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_text.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| "empty HTTP response".to_owned())?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| format!("malformed HTTP status line: {status_line}"))?;

    let mut chunked = false;
    let mut content_length = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        } else if name == "content-length"
            && let Ok(len) = value.parse::<usize>()
        {
            content_length = Some(len);
        }
    }

    let leftover = buf.split_off(body_start);
    Ok((status, chunked, content_length, leftover))
}

fn read_exact_body(
    stream: &mut TcpStream,
    leftover: &mut Vec<u8>,
    expected: usize,
) -> Result<Vec<u8>, String> {
    let mut body = Vec::with_capacity(expected.min(64 * 1024));
    let take = leftover.len().min(expected);
    body.extend_from_slice(&leftover[..take]);
    leftover.drain(0..take);

    let mut tmp = [0u8; 8192];
    while body.len() < expected {
        let remaining = expected - body.len();
        let want = remaining.min(tmp.len());
        let n = stream
            .read(&mut tmp[..want])
            .map_err(|err| format!("read body failed: {err}"))?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    Ok(body)
}

fn read_to_end_capped(stream: &mut TcpStream, leftover: &mut Vec<u8>) -> Result<Vec<u8>, String> {
    if leftover.len() > MAX_BODY_BYTES {
        return Err(format!(
            "response body exceeds limit ({MAX_BODY_BYTES} bytes)"
        ));
    }
    let mut body = std::mem::take(leftover);
    let mut tmp = [0u8; 8192];
    loop {
        let n = stream
            .read(&mut tmp)
            .map_err(|err| format!("read body failed: {err}"))?;
        if n == 0 {
            break;
        }
        if body.len() + n > MAX_BODY_BYTES {
            return Err(format!(
                "response body exceeds limit ({MAX_BODY_BYTES} bytes)"
            ));
        }
        body.extend_from_slice(&tmp[..n]);
    }
    Ok(body)
}

fn read_line_from_buf(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Result<String, String> {
    let mut tmp = [0u8; 2048];
    loop {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let text = String::from_utf8_lossy(&line);
            return Ok(text.trim_end_matches(['\r', '\n']).to_owned());
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err("chunk header exceeds limit".into());
        }
        let n = stream
            .read(&mut tmp)
            .map_err(|err| format!("read chunk failed: {err}"))?;
        if n == 0 {
            return Err("unexpected EOF in chunked response".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn ensure_buffered(stream: &mut TcpStream, buf: &mut Vec<u8>, needed: usize) -> Result<(), String> {
    let mut tmp = [0u8; 8192];
    while buf.len() < needed {
        let n = stream
            .read(&mut tmp)
            .map_err(|err| format!("read chunk body failed: {err}"))?;
        if n == 0 {
            return Err("unexpected EOF in chunked body".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    Ok(())
}

fn read_chunked_body(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    loop {
        let size_line = read_line_from_buf(stream, buf)?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("invalid chunk size '{size_hex}'"))?;
        if size == 0 {
            break;
        }
        if body.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err(format!(
                "response body exceeds limit ({MAX_BODY_BYTES} bytes)"
            ));
        }
        ensure_buffered(stream, buf, size + 2)?;
        body.extend_from_slice(&buf[..size]);
        buf.drain(0..size);
        if buf.starts_with(b"\r\n") {
            buf.drain(0..2);
        } else if buf.starts_with(b"\n") {
            buf.drain(0..1);
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use std::{net::TcpListener, thread};

    use super::*;

    fn spawn_once(response: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 1024];
                let _ = stream.read(&mut req);
                let _ = stream.write_all(&response);
                let _ = stream.flush();
            }
        });
        format!("http://{addr}/metrics")
    }

    #[test]
    fn fetches_content_length_response() {
        let body = "pg_up 1\n";
        let url = spawn_once(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .into_bytes(),
        );
        let resp = fetch(&url, false).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, body);
    }

    #[test]
    fn fetches_chunked_response() {
        let url = spawn_once(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\npg_up 1\r\n1\r\n\n\r\n0\r\n\r\n"
                .to_vec(),
        );
        let resp = fetch(&url, false).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "pg_up 1\n");
    }

    #[test]
    fn rejects_non_loopback_by_default() {
        let err = fetch("http://169.254.169.254/latest/meta-data/", false).unwrap_err();
        assert!(err.contains("loopback"), "{err}");
    }

    #[test]
    fn rejects_oversized_content_length() {
        let url = spawn_once(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                MAX_BODY_BYTES + 1
            )
            .into_bytes(),
        );
        let err = fetch(&url, false).unwrap_err();
        assert!(err.contains("exceeds limit"), "{err}");
    }
}

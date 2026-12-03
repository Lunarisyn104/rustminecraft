//! A deliberately tiny HTTP/1.1 client: one request per connection
//! (`Connection: close`), JSON or form bodies, `Content-Length` and chunked
//! responses, TLS via rustls with the webpki root set, and `HTTPS_PROXY`
//! (CONNECT) support.
//!
//! Auth traffic is a handful of requests per account per day, so a full HTTP
//! stack (hyper, connection pools, ...) would cost far more in binary size and
//! dependencies than it saves.

use crate::Error;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const USER_AGENT: &str = concat!("rustminecraft/", env!("CARGO_PKG_VERSION"));

pub enum Body<'a> {
    Empty,
    Json(&'a serde_json::Value),
    Form(&'a [(&'a str, &'a str)]),
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Result<serde_json::Value, Error> {
        serde_json::from_slice(&self.body)
            .map_err(|e| Error::Http(format!("bad JSON (HTTP {}): {e}", self.status)))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

struct Url<'a> {
    https: bool,
    host: &'a str,
    port: u16,
    /// Path + query, starting with `/`.
    target: &'a str,
}

fn parse_url(url: &str) -> Result<Url<'_>, Error> {
    let bad = || Error::Http(format!("unsupported URL {url}"));
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(bad());
    };
    let (authority, target) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().map_err(|_| bad())?),
        None => (authority, if https { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err(bad());
    }
    Ok(Url {
        https,
        host,
        port,
        target,
    })
}

/// `application/x-www-form-urlencoded` component encoding.
pub fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut s = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            s.push('&');
        }
        encode_component(&mut s, k);
        s.push('=');
        encode_component(&mut s, v);
    }
    s
}

fn encode_component(out: &mut String, s: &str) {
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Send one request. `headers` are extra headers (e.g. `Authorization`).
pub async fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Body<'_>,
) -> Result<Response, Error> {
    timeout(TIMEOUT, request_inner(method, url, headers, body))
        .await
        .map_err(|_| Error::Http(format!("{method} {url}: timed out")))?
}

async fn request_inner(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Body<'_>,
) -> Result<Response, Error> {
    let u = parse_url(url)?;
    let io_err = |e: std::io::Error| Error::Http(format!("{method} {url}: {e}"));
    let mut stream: Box<dyn Io> = if u.https {
        let tcp = match https_proxy(u.host) {
            Some(proxy) => connect_via_proxy(&proxy, u.host, u.port).await?,
            None => TcpStream::connect((u.host, u.port)).await.map_err(io_err)?,
        };
        let name = rustls::pki_types::ServerName::try_from(u.host.to_owned())
            .map_err(|_| Error::Http(format!("bad host name {}", u.host)))?;
        let tls = tokio_rustls::TlsConnector::from(tls_config()?)
            .connect(name, tcp)
            .await
            .map_err(io_err)?;
        Box::new(tls)
    } else {
        Box::new(TcpStream::connect((u.host, u.port)).await.map_err(io_err)?)
    };

    let (content_type, payload) = match body {
        Body::Empty => (None, Vec::new()),
        Body::Json(v) => (Some("application/json"), v.to_string().into_bytes()),
        Body::Form(f) => (
            Some("application/x-www-form-urlencoded"),
            form_encode(f).into_bytes(),
        ),
    };
    let default_port = if u.https { 443 } else { 80 };
    let mut req = format!("{method} {} HTTP/1.1\r\nHost: {}", u.target, u.host);
    if u.port != default_port {
        req.push_str(&format!(":{}", u.port));
    }
    req.push_str(&format!(
        "\r\nUser-Agent: {USER_AGENT}\r\nAccept: application/json\r\nConnection: close\r\n"
    ));
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(ct) = content_type {
        req.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    if content_type.is_some() || method == "POST" || method == "PUT" {
        req.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    req.push_str("\r\n");
    let mut wire = req.into_bytes();
    wire.extend_from_slice(&payload);
    stream.write_all(&wire).await.map_err(io_err)?;
    stream.flush().await.map_err(io_err)?;
    read_response(&mut stream)
        .await
        .map_err(|e| Error::Http(format!("{method} {url}: {e}")))
}

async fn read_response(stream: &mut Box<dyn Io>) -> Result<Response, String> {
    let mut buf = Vec::with_capacity(4096);
    let mut eof = false;
    // Headers.
    let head_end = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i + 4;
        }
        if eof {
            return Err("connection closed before response headers".into());
        }
        eof = fill(stream, &mut buf).await?;
    };
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| "non-UTF-8 headers")?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("bad status line {status_line:?}"))?;
    let (mut content_length, mut chunked) = (None, false);
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let v = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.parse::<usize>().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding") {
                chunked = v.to_ascii_lowercase().contains("chunked");
            }
        }
    }
    buf.drain(..head_end);

    let body = if chunked {
        let mut body = Vec::new();
        let mut pos = 0;
        loop {
            let Some(line_end) = find(&buf[pos..], b"\r\n") else {
                if eof {
                    return Err("truncated chunked body".into());
                }
                eof = fill(stream, &mut buf).await?;
                continue;
            };
            let size_str =
                std::str::from_utf8(&buf[pos..pos + line_end]).map_err(|_| "bad chunk")?;
            let size = usize::from_str_radix(size_str.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| "bad chunk size")?;
            if size == 0 {
                break body;
            }
            let start = pos + line_end + 2;
            while buf.len() < start + size + 2 {
                if eof {
                    return Err("truncated chunk".into());
                }
                eof = fill(stream, &mut buf).await?;
            }
            body.extend_from_slice(&buf[start..start + size]);
            if body.len() > MAX_RESPONSE {
                return Err("response too large".into());
            }
            pos = start + size + 2;
        }
    } else if let Some(n) = content_length {
        if n > MAX_RESPONSE {
            return Err("response too large".into());
        }
        while buf.len() < n {
            if eof {
                return Err("truncated body".into());
            }
            eof = fill(stream, &mut buf).await?;
        }
        buf.truncate(n);
        buf
    } else if status == 204 || status == 304 || (100..200).contains(&status) {
        Vec::new()
    } else {
        while !eof {
            eof = fill(stream, &mut buf).await?;
        }
        buf
    };
    Ok(Response { status, body })
}

/// Read more bytes; returns true at EOF. A TLS peer that closes without
/// `close_notify` counts as EOF (common for `Connection: close`).
async fn fill(stream: &mut Box<dyn Io>, buf: &mut Vec<u8>) -> Result<bool, String> {
    if buf.len() > MAX_RESPONSE {
        return Err("response too large".into());
    }
    buf.reserve(8192);
    match stream.read_buf(buf).await {
        Ok(0) => Ok(true),
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(true),
        Err(e) => Err(e.to_string()),
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

// ----------------------------------------------------------------- proxies

/// `HTTPS_PROXY` / `https_proxy` (an `http://host:port` URL), unless the host
/// matches `NO_PROXY`.
fn https_proxy(host: &str) -> Option<String> {
    let proxy = std::env::var("HTTPS_PROXY")
        .or_else(|_| std::env::var("https_proxy"))
        .ok()
        .filter(|p| !p.is_empty())?;
    let no_proxy = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    let host = host.to_ascii_lowercase();
    let bypass = host == "localhost"
        || host.starts_with("127.")
        || no_proxy.split(',').map(str::trim).any(|n| {
            let n = n.trim_start_matches('.').to_ascii_lowercase();
            n == "*" || (!n.is_empty() && (host == n || host.ends_with(&format!(".{n}"))))
        });
    (!bypass).then_some(proxy)
}

async fn connect_via_proxy(proxy: &str, host: &str, port: u16) -> Result<TcpStream, Error> {
    let p = parse_url(proxy).map_err(|_| Error::Http(format!("bad HTTPS_PROXY {proxy}")))?;
    let err = |e: String| Error::Http(format!("proxy {}:{}: {e}", p.host, p.port));
    let mut s = TcpStream::connect((p.host, p.port))
        .await
        .map_err(|e| err(e.to_string()))?;
    let req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n");
    s.write_all(req.as_bytes())
        .await
        .map_err(|e| err(e.to_string()))?;
    // Read the reply byte-wise so no TLS bytes are swallowed.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let b = s.read_u8().await.map_err(|e| err(e.to_string()))?;
        head.push(b);
        if head.len() > 8192 {
            return Err(err("reply too long".into()));
        }
    }
    let line = String::from_utf8_lossy(&head);
    let ok = line
        .split_whitespace()
        .nth(1)
        .is_some_and(|c| c.starts_with('2'));
    if !ok {
        return Err(err(format!(
            "CONNECT refused: {}",
            line.lines().next().unwrap_or("")
        )));
    }
    Ok(s)
}

// --------------------------------------------------------------------- TLS

/// One TLS config for the whole process: webpki roots, plus the PEM bundle in
/// `SSL_CERT_FILE` if set (for TLS-intercepting proxies).
fn tls_config() -> Result<Arc<rustls::ClientConfig>, Error> {
    static CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            if let Ok(path) = std::env::var("SSL_CERT_FILE") {
                use rustls::pki_types::{pem::PemObject, CertificateDer};
                let certs = CertificateDer::pem_file_iter(&path)
                    .map_err(|e| format!("SSL_CERT_FILE {path}: {e}"))?;
                for c in certs.flatten() {
                    let _ = roots.add(c);
                }
            }
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let cfg = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|e| e.to_string())?
                .with_root_certificates(roots)
                .with_no_client_auth();
            Ok(Arc::new(cfg))
        })
        .clone()
        .map_err(Error::Http)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let u = parse_url("https://api.minecraftservices.com/minecraft/profile").unwrap();
        assert!(u.https);
        assert_eq!(
            (u.host, u.port, u.target),
            ("api.minecraftservices.com", 443, "/minecraft/profile")
        );
        let u = parse_url("http://127.0.0.1:8080").unwrap();
        assert_eq!((u.host, u.port, u.target), ("127.0.0.1", 8080, "/"));
        assert!(parse_url("ftp://x").is_err());
    }

    #[test]
    fn form() {
        assert_eq!(
            form_encode(&[
                ("scope", "service::user.auth.xboxlive.com::MBI_SSL"),
                ("a b", "c&d")
            ]),
            "scope=service%3A%3Auser.auth.xboxlive.com%3A%3AMBI_SSL&a+b=c%26d"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn plain_http_roundtrip() {
        use tokio::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut req = Vec::new();
            while find(&req, b"\r\n\r\n").is_none() {
                let mut b = [0u8; 512];
                let n = s.read(&mut b).await.unwrap();
                req.extend_from_slice(&b[..n]);
            }
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n")
                .await
                .unwrap();
            String::from_utf8(req).unwrap()
        });
        let r = request(
            "GET",
            &format!("http://{addr}/x?y=1"),
            &[("X-Test", "1")],
            Body::Empty,
        )
        .await
        .unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.json().unwrap()["a"], 1);
        let req = server.await.unwrap();
        assert!(req.starts_with("GET /x?y=1 HTTP/1.1\r\n"));
        assert!(req.contains("X-Test: 1\r\n"));
    }
}

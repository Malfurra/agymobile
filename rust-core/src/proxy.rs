use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine as _};
use sha2::{Digest, Sha256};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{lookup_host, TcpListener, TcpStream},
    sync::watch,
    task::JoinHandle,
    time,
};
use tracing::{debug, warn};

const MAX_HEADER_BYTES: usize = 8 * 1024;
const HANDSHAKE_TIMEOUT_SECS: u64 = 10;
const CONNECT_TIMEOUT_SECS: u64 = 15;
const ALLOWED_PORTS: &[u16] = &[80, 443];

/// Starts a loopback-only HTTP CONNECT proxy authenticated with Basic credentials
/// (`codedroid:<proxy_token>`). Static musl binaries on Android x86_64 cannot read
/// `/etc/resolv.conf`; routing their outbound TLS connections through this local
/// proxy resolves hostnames via Android Bionic DNS (`netd`) without root or a PC.
pub async fn spawn_connect_proxy(
    proxy_token: String,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(u16, JoinHandle<()>)> {
    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let listener = TcpListener::bind(bind_addr)
        .await
        .context("Failed to bind loopback CONNECT proxy listener")?;
    let port = listener.local_addr()?.port();

    let expected_basic = format!("Basic {}", BASE64_STD.encode(format!("codedroid:{proxy_token}")));
    let expected_digest: Arc<[u8; 32]> = Arc::new(Sha256::digest(expected_basic.as_bytes()).into());

    let handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _peer)) => {
                            let digest = Arc::clone(&expected_digest);
                            tokio::spawn(async move {
                                if let Err(err) = handle_client(stream, &digest).await {
                                    debug!("Loopback CONNECT proxy connection closed: {err}");
                                }
                            });
                        }
                        Err(err) => {
                            warn!("Loopback CONNECT proxy accept error: {err}");
                            time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }
    });

    Ok((port, handle))
}

async fn handle_client(mut client: TcpStream, expected_auth_digest: &[u8; 32]) -> Result<()> {
    let _ = client.set_nodelay(true);

    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let header_end = time::timeout(Duration::from_secs(HANDSHAKE_TIMEOUT_SECS), async {
        loop {
            let n = client.read(&mut tmp).await?;
            if n == 0 {
                return Err(anyhow::anyhow!("EOF before request headers completed"));
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = find_header_end(&buf) {
                return Ok(pos);
            }
            if buf.len() > MAX_HEADER_BYTES {
                return Err(anyhow::anyhow!("CONNECT request headers too large"));
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("Proxy handshake timed out"))??;

    let header_text = std::str::from_utf8(&buf[..header_end])
        .map_err(|_| anyhow::anyhow!("Invalid UTF-8 in proxy request headers"))?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| anyhow::anyhow!("Missing proxy request line"))?;

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let authority = parts.next().unwrap_or("");

    let mut authorized = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("proxy-authorization") {
                let candidate_digest: [u8; 32] = Sha256::digest(value.trim().as_bytes()).into();
                if bool::from(expected_auth_digest.ct_eq(&candidate_digest)) {
                    authorized = true;
                }
            }
        }
    }

    if !authorized {
        let _ = client
            .write_all(
                b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"CodeDroid\"\r\nConnection: close\r\n\r\n",
            )
            .await;
        return Ok(());
    }

    if !method.eq_ignore_ascii_case("CONNECT") {
        let _ = client
            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n")
            .await;
        return Ok(());
    }

    let Some((host, port)) = parse_authority(authority) else {
        let _ = client
            .write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n")
            .await;
        return Ok(());
    };

    if !ALLOWED_PORTS.contains(&port) {
        let _ = client
            .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
            .await;
        return Ok(());
    }

    let resolved: Vec<SocketAddr> = match time::timeout(
        Duration::from_secs(CONNECT_TIMEOUT_SECS),
        lookup_host((host.as_str(), port)),
    )
    .await
    {
        Ok(Ok(addrs)) => addrs.collect(),
        _ => {
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
                .await;
            return Ok(());
        }
    };

    let safe_addrs: Vec<SocketAddr> = resolved
        .into_iter()
        .filter(|addr| !is_disallowed_target_ip(addr.ip()))
        .collect();

    if safe_addrs.is_empty() {
        let _ = client
            .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
            .await;
        return Ok(());
    }

    let mut upstream = None;
    for addr in safe_addrs {
        match time::timeout(
            Duration::from_secs(CONNECT_TIMEOUT_SECS),
            TcpStream::connect(addr),
        )
        .await
        {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                upstream = Some(stream);
                break;
            }
            _ => continue,
        }
    }

    let Some(mut upstream) = upstream else {
        let _ = client
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
            .await;
        return Ok(());
    };

    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;

    let leftover = &buf[header_end + 4..];
    if !leftover.is_empty() {
        upstream.write_all(leftover).await?;
    }

    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_authority(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('@') {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, port_part) = rest.split_once("]:")?;
        let port = port_part.parse::<u16>().ok()?;
        if host.is_empty() {
            return None;
        }
        return Some((host.to_string(), port));
    }
    let (host, port_part) = trimmed.rsplit_once(':')?;
    let port = port_part.parse::<u16>().ok()?;
    if host.is_empty() || host.contains(':') {
        return None;
    }
    Some((host.to_string(), port))
}

fn is_disallowed_target_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_disallowed_target_ip(IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_invalid_connect_authorities() {
        assert_eq!(
            parse_authority("oauth2.googleapis.com:443"),
            Some(("oauth2.googleapis.com".to_string(), 443))
        );
        assert_eq!(
            parse_authority("[2607:f8b0:4005:80b::200e]:443"),
            Some(("2607:f8b0:4005:80b::200e".to_string(), 443))
        );
        assert_eq!(parse_authority("no-port"), None);
        assert_eq!(parse_authority("http://evil.com:443"), None);
    }

    #[test]
    fn blocks_loopback_and_link_local_targets() {
        assert!(is_disallowed_target_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(is_disallowed_target_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))));
        assert!(!is_disallowed_target_ip(IpAddr::V4(Ipv4Addr::new(142, 250, 190, 78))));
    }

    #[tokio::test]
    async fn rejects_unauthenticated_connect_requests() {
        let (tx, rx) = watch::channel(false);
        let (port, handle) = spawn_connect_proxy("secret-token".to_string(), rx)
            .await
            .unwrap();
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        stream
            .write_all(b"CONNECT oauth2.googleapis.com:443 HTTP/1.1\r\nHost: oauth2.googleapis.com:443\r\n\r\n")
            .await
            .unwrap();
        let mut resp = [0u8; 256];
        let n = stream.read(&mut resp).await.unwrap();
        let text = String::from_utf8_lossy(&resp[..n]);
        assert!(text.starts_with("HTTP/1.1 407"));
        let _ = tx.send(true);
        let _ = handle.await;
    }
}

//! 物理网卡直绑防污染 DNS 解析器（UDP 53 + HTTPS DoH 443 兜底）与本地环回安全守卫。

use rand::Rng;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsConnector;
use url::Url;

use crate::nic::PhysicalNicManager;
use crate::sni::is_fake_ip;

const MAX_CACHE_ENTRIES: usize = 1024;

struct CachedIp {
    ip: IpAddr,
    expires_at: Instant,
}

pub struct CleanDnsResolver {
    nic_manager: Arc<PhysicalNicManager>,
    cache: Mutex<HashMap<String, CachedIp>>,
    tls_config: Arc<ClientConfig>,
}

impl CleanDnsResolver {
    pub fn new(nic_manager: Arc<PhysicalNicManager>) -> Self {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_config = ClientConfig::builder()
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Self {
            nic_manager,
            cache: Mutex::new(HashMap::new()),
            tls_config: Arc::new(tls_config),
        }
    }

    pub async fn resolve_host(
        &self,
        host: &str,
        dns_server_ip: &str,
        enable_ipv6: bool,
    ) -> io::Result<IpAddr> {
        let clean_host = host.trim().trim_matches(|c| c == '[' || c == ']');
        if let Ok(parsed) = clean_host.parse::<IpAddr>() {
            if parsed.is_ipv6() && !enable_ipv6 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "IPv6 开关已关闭，已阻断 IPv6 连接",
                ));
            }
            return Ok(parsed);
        }

        let cache_key = format!("{}|v{}", clean_host.to_lowercase(), if enable_ipv6 { 6 } else { 4 });
        if let Ok(guard) = self.cache.lock() {
            if let Some(entry) = guard.get(&cache_key) {
                if entry.expires_at > Instant::now() {
                    return Ok(entry.ip);
                }
            }
        }

        if let Ok(dns_ip) = dns_server_ip.trim().parse::<IpAddr>() {
            if dns_ip.is_ipv4() || enable_ipv6 {
                // 1. 优先尝试物理网卡直连 UDP 53 查询（极低延迟）
                if let Ok(Some(resolved)) = self.query_udp_with_v6(clean_host, dns_ip, enable_ipv6).await {
                    if !is_fake_ip_addr(resolved) {
                        self.put_cache(cache_key, resolved, Duration::from_secs(300));
                        return Ok(resolved);
                    }
                }

                // 2. 物理网卡直连 HTTPS DoH (RFC 8484 TCP 443) 兜底
                match self.query_doh_with_v6(clean_host, dns_ip, enable_ipv6).await {
                    Ok(Some(resolved)) if !is_fake_ip_addr(resolved) => {
                        self.put_cache(cache_key, resolved, Duration::from_secs(300));
                        return Ok(resolved);
                    }
                    _ => {
                        // 物理网卡直连 UDP 与 DoH 均失败：严禁静默回退系统 DNS 导致 DNS 泄漏
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            format!("物理网卡直连 DNS（UDP 53 / DoH 443）均无法解析主机名，已阻断系统 DNS 回退以防泄漏: {clean_host}"),
                        ));
                    }
                }
            }
        }

        // 仅当用户未配置有效直连 DNS IP 时才走系统解析并过滤 Fake-IP
        let addrs = tokio::net::lookup_host((clean_host, 0)).await?;
        let mut v4_hit = None;
        let mut v6_hit = None;
        for sa in addrs {
            let ip = sa.ip();
            if is_fake_ip_addr(ip) {
                continue;
            }
            if ip.is_ipv4() && v4_hit.is_none() {
                v4_hit = Some(ip);
            } else if ip.is_ipv6() && enable_ipv6 && v6_hit.is_none() {
                v6_hit = Some(ip);
            }
        }

        let fallback = v4_hit.or(v6_hit).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("无法解析干净主机地址（或结果被 Fake-IP 污染）: {clean_host}"),
            )
        })?;
        self.put_cache(cache_key, fallback, Duration::from_secs(120));
        Ok(fallback)
    }

    async fn query_udp_with_v6(
        &self,
        domain: &str,
        dns_ip: IpAddr,
        enable_ipv6: bool,
    ) -> io::Result<Option<IpAddr>> {
        if let Some(ip) = self.query_dns_udp_direct(domain, dns_ip, 1).await? {
            return Ok(Some(ip));
        }
        if enable_ipv6 {
            return self.query_dns_udp_direct(domain, dns_ip, 28).await;
        }
        Ok(None)
    }

    async fn query_doh_with_v6(
        &self,
        domain: &str,
        dns_ip: IpAddr,
        enable_ipv6: bool,
    ) -> io::Result<Option<IpAddr>> {
        if let Some(ip) = self.query_dns_doh_direct(domain, dns_ip, 1).await? {
            return Ok(Some(ip));
        }
        if enable_ipv6 {
            return self.query_dns_doh_direct(domain, dns_ip, 28).await;
        }
        Ok(None)
    }

    async fn query_dns_udp_direct(
        &self,
        domain: &str,
        dns_ip: IpAddr,
        qtype: u16,
    ) -> io::Result<Option<IpAddr>> {
        let (query, tx_id) = build_dns_query(domain, qtype)?;
        let udp = self.nic_manager.create_bound_udp_socket(dns_ip.is_ipv6())?;
        let remote = SocketAddr::new(dns_ip, 53);

        tokio::time::timeout(Duration::from_millis(1800), async {
            udp.send_to(&query, remote).await?;
            let mut buf = [0u8; 512];
            for _ in 0..3 {
                let (n, sender) = udp.recv_from(&mut buf).await?;
                if sender.ip() == dns_ip && sender.port() == 53 {
                    return Ok(parse_dns_response(&buf[..n], tx_id, qtype));
                }
            }
            Ok(None)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "UDP DNS 查询超时"))?
    }

    async fn query_dns_doh_direct(
        &self,
        domain: &str,
        dns_ip: IpAddr,
        qtype: u16,
    ) -> io::Result<Option<IpAddr>> {
        let (wire_query, tx_id) = build_dns_query(domain, qtype)?;
        let remote = SocketAddr::new(dns_ip, 443);

        tokio::time::timeout(Duration::from_secs(4), async {
            let tcp = self.nic_manager.connect_bound_tcp(remote).await?;
            let server_name = ServerName::IpAddress(dns_ip.into());
            let connector = TlsConnector::from(Arc::clone(&self.tls_config));
            let mut tls = connector
                .connect(server_name, tcp)
                .await
                .map_err(|e| io::Error::other(format!("DoH TLS 握手失败: {e}")))?;

            let host_header = match dns_ip {
                IpAddr::V4(v4) => v4.to_string(),
                IpAddr::V6(v6) => format!("[{v6}]"),
            };
            let http_req = format!(
                "POST /dns-query HTTP/1.1\r\n\
                 Host: {host_header}\r\n\
                 Content-Type: application/dns-message\r\n\
                 Accept: application/dns-message\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                wire_query.len()
            );
            tls.write_all(http_req.as_bytes()).await?;
            tls.write_all(&wire_query).await?;
            tls.flush().await?;

            let mut resp_bytes = Vec::with_capacity(1024);
            let mut chunk = [0u8; 2048];
            while resp_bytes.len() < 16384 {
                let n = tls.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                resp_bytes.extend_from_slice(&chunk[..n]);
            }

            let Some(sep) = resp_bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
                return Ok(None);
            };
            let header_str = std::str::from_utf8(&resp_bytes[..sep]).unwrap_or("");
            let status_ok = header_str
                .lines()
                .next()
                .is_some_and(|l| l.contains(" 200 "));
            if !status_ok {
                return Ok(None);
            }
            let body = &resp_bytes[sep + 4..];
            let decoded_body = if header_str
                .to_lowercase()
                .contains("transfer-encoding: chunked")
            {
                decode_chunked_body(body)
            } else {
                body.to_vec()
            };
            Ok(parse_dns_response(&decoded_body, tx_id, qtype))
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "DoH DNS 查询超时"))?
    }

    fn put_cache(&self, key: String, ip: IpAddr, ttl: Duration) {
        let Ok(mut guard) = self.cache.lock() else {
            return;
        };
        if guard.len() >= MAX_CACHE_ENTRIES {
            let now = Instant::now();
            guard.retain(|_, v| v.expires_at > now);
            if guard.len() >= MAX_CACHE_ENTRIES {
                let remove_keys: Vec<String> = guard
                    .keys()
                    .take(guard.len().saturating_sub(MAX_CACHE_ENTRIES) + 64)
                    .cloned()
                    .collect();
                for k in remove_keys {
                    guard.remove(&k);
                }
            }
        }
        guard.insert(
            key,
            CachedIp {
                ip,
                expires_at: Instant::now() + ttl,
            },
        );
    }
}

fn is_fake_ip_addr(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if is_fake_ip(&v4.to_string()))
}

fn decode_chunked_body(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(crlf) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_hex = std::str::from_utf8(&raw[pos..pos + crlf])
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        pos += crlf + 2;
        if chunk_len == 0 || pos + chunk_len > raw.len() {
            break;
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len + 2;
    }
    out
}

pub fn build_dns_query(domain: &str, qtype: u16) -> io::Result<(Vec<u8>, u16)> {
    let trimmed = domain.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("非法 DNS 域名长度: {domain}"),
        ));
    }

    let tx_id: u16 = rand::thread_rng().gen_range(1..=65534);
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&tx_id.to_be_bytes());
    buf.extend_from_slice(&0x0100u16.to_be_bytes()); // RD=1
    buf.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    buf.extend_from_slice(&[0u8; 6]);

    for label in trimmed.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 || !bytes.iter().all(|b| b.is_ascii()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("非法 DNS 域名标签长度（{}）: {domain}", bytes.len()),
            ));
        }
        buf.push(bytes.len() as u8);
        buf.extend_from_slice(bytes);
    }
    buf.push(0);
    buf.extend_from_slice(&qtype.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes()); // CLASS IN
    Ok((buf, tx_id))
}

pub fn parse_dns_response(resp: &[u8], expected_tx_id: u16, expected_type: u16) -> Option<IpAddr> {
    if resp.len() < 12 {
        return None;
    }
    if u16::from_be_bytes([resp[0], resp[1]]) != expected_tx_id {
        return None;
    }

    let qd_count = u16::from_be_bytes([resp[4], resp[5]]) as usize;
    let an_count = u16::from_be_bytes([resp[6], resp[7]]) as usize;
    let mut pos = 12usize;

    for _ in 0..qd_count {
        if pos >= resp.len() {
            break;
        }
        pos = skip_dns_name(resp, pos);
        pos = pos.saturating_add(4);
    }

    for _ in 0..an_count {
        if pos + 12 > resp.len() {
            break;
        }
        pos = skip_dns_name(resp, pos);
        if pos + 10 > resp.len() {
            break;
        }
        let rtype = u16::from_be_bytes([resp[pos], resp[pos + 1]]);
        let rd_len = u16::from_be_bytes([resp[pos + 8], resp[pos + 9]]) as usize;
        pos += 10;
        if pos + rd_len > resp.len() {
            break;
        }
        if rtype == expected_type {
            if expected_type == 1 && rd_len == 4 {
                return Some(IpAddr::V4(Ipv4Addr::new(
                    resp[pos],
                    resp[pos + 1],
                    resp[pos + 2],
                    resp[pos + 3],
                )));
            }
            if expected_type == 28 && rd_len == 16 {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(&resp[pos..pos + 16]);
                return Some(IpAddr::V6(Ipv6Addr::from(octets)));
            }
        }
        pos += rd_len;
    }

    None
}

fn skip_dns_name(buf: &[u8], mut pos: usize) -> usize {
    while pos < buf.len() {
        let len = buf[pos];
        if len == 0 {
            return pos + 1;
        }
        if (len & 0xC0) == 0xC0 {
            return pos + 2;
        }
        pos += 1 + len as usize;
    }
    pos
}

/// 本地管理 API 环回安全守卫：拦截 DNS Rebinding 非法 Host 头及外部网页跨站读写与 WebSocket 劫持 (CSRF / CSWSH)
pub struct LoopbackSecurityGuard;

impl LoopbackSecurityGuard {
    pub fn is_allowed_request(
        host_header: Option<&str>,
        _method: &str,
        origin_header: Option<&str>,
        is_api_route: bool,
    ) -> bool {
        let Some(host_raw) = host_header.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let host_only = extract_host_without_port(host_raw);
        if !is_loopback_host(host_only) {
            return false;
        }

        if is_api_route {
            if let Some(origin_raw) = origin_header.map(str::trim).filter(|s| !s.is_empty()) {
                if origin_raw.eq_ignore_ascii_case("null") {
                    return false;
                }
                let Ok(origin_uri) = Url::parse(origin_raw) else {
                    return false;
                };
                // 允许 Tauri 本地安全原点（tauri://localhost / https://tauri.localhost / http://tauri.localhost）及标准环回 http/https
                let scheme = origin_uri.scheme();
                let host = origin_uri.host_str().unwrap_or("");
                let is_tauri_origin = (scheme == "tauri" && host.eq_ignore_ascii_case("localhost"))
                    || ((scheme == "http" || scheme == "https")
                        && host.eq_ignore_ascii_case("tauri.localhost"));
                if is_tauri_origin {
                    return true;
                }
                let valid_scheme = scheme == "http" || scheme == "https";
                if !valid_scheme || !is_loopback_host(host) {
                    return false;
                }
            }
        }

        true
    }
}

fn extract_host_without_port(raw_host: &str) -> &str {
    if let Some(rest) = raw_host.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return "";
        };
        let inner = &rest[..end];
        let after = &rest[end + 1..];
        if after.is_empty() {
            return inner;
        }
        if let Some(port_str) = after.strip_prefix(':') {
            if port_str.parse::<u16>().is_ok_and(|p| p >= 1) {
                return inner;
            }
        }
        return "";
    }

    match raw_host.find(':') {
        None => raw_host,
        Some(colon) => {
            let port_part = &raw_host[colon + 1..];
            if port_part.parse::<u16>().is_ok_and(|p| p >= 1) {
                &raw_host[..colon]
            } else {
                ""
            }
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("127.0.0.1")
        || host.eq_ignore_ascii_case("localhost")
        || host == "::1"
        || host == "[::1]"
}

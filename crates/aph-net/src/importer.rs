//! 全协议代理线路智能批量解析与订阅拉取引擎：
//! - L1 原生协议：SOCKS5/5h、SOCKS4/4a、HTTP、HTTPS、Trojan、Shadowsocks (AEAD)
//! - L2 现代扩展协议 (sing-box)：VLESS (Reality/WS/gRPC/HTTPUpgrade)、Hysteria2 (hy2)、TUIC、WireGuard (wg)
//! - 兼容 Clash / Mihomo YAML（单行 `{...}`、多行缩进、嵌套子块、多行列表 `alpn`）、折叠 Base64、CSV 及经典四段/二段格式

use aph_core::{BatchParseItem, BatchParseResult, ProjectMetadata, ProxyNode, ProxyProtocol};
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE as B64_URL};
use base64::Engine;
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::header::USER_AGENT;
use reqwest::{Client, Proxy};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use url::Url;

use crate::traffic_parser::{ParsedTrafficHint, SubscriptionTrafficParser};

static CLASSIC_URL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^(socks5h?|socks4a?|https?)://(?:([^:@\s]+):([^@\s]+)@)?(\[[a-fA-F0-9:%.]+\]|[a-zA-Z0-9.-]+):(\d{1,5})/?(?:\?([^#\s]*))?(?:#(.+))?$").unwrap()
});
static USER_PASS_AT_HOST_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^([^:@\s]+):([^@\s]+)@(\[[a-fA-F0-9:%.]+\]|[a-zA-Z0-9.-]+):(\d{1,5})(?:#(.+))?$").unwrap()
});
static HOST_PORT_AT_USER_PASS_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(\[[a-fA-F0-9:%.]+\]|[a-zA-Z0-9.-]+):(\d{1,5})@([^:@\s#]+):([^#\s]+)(?:#(.+))?$").unwrap()
});
static FOUR_COLON_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(\[[a-fA-F0-9:%.]+\]|[a-zA-Z0-9.-]+):(\d{1,5}):([^:\s#]+):([^#\s]+)(?:#(.+))?$").unwrap()
});
static HOST_PORT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(\[[a-fA-F0-9:%.]+\]|[a-zA-Z0-9.-]+):(\d{1,5})(?:#(.+))?$").unwrap()
});
static CLASH_PROXIES_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?m)^\s*proxies\s*:\s*$").unwrap());
static UTF8_FILENAME_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)filename\*\s*=\s*UTF-8''([^;\r\n]+)").unwrap());
static PLAIN_FILENAME_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)filename\s*=\s*"?([^";\r\n]+)"?"#).unwrap());

#[derive(Debug, Clone)]
pub struct SubscriptionFetchResult {
    pub raw_content: String,
    pub suggested_name: String,
    pub header_traffic: ParsedTrafficHint,
}

pub struct ProxyNodeImporter;

impl ProxyNodeImporter {
    pub fn parse(
        raw_text: &str,
        default_protocol: ProxyProtocol,
        default_group: &str,
        existing_nodes: Option<&[ProxyNode]>,
    ) -> BatchParseResult {
        let normalized = try_decode_base64_block(raw_text);
        let existing_fps: HashSet<String> = existing_nodes
            .map(|list| list.iter().map(|n| n.fingerprint()).collect())
            .unwrap_or_default();

        if looks_like_clash_yaml(&normalized) {
            return parse_clash_yaml(&normalized, default_group, &existing_fps);
        }

        let raw_lines: Vec<&str> = normalized
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("//"))
            .collect();

        let mut seen = HashSet::new();
        let mut result = BatchParseResult {
            total_lines: raw_lines.len() as i32,
            ..BatchParseResult::default()
        };

        for (idx, line) in raw_lines.iter().enumerate() {
            let line_no = (idx + 1) as i32;
            match parse_single_line(line, default_protocol, default_group) {
                Ok(mut node) => {
                    if node.allow_insecure {
                        node.insecure_approved = false;
                    }
                    let fp = node.fingerprint();
                    let is_dup = existing_fps.contains(&fp) || !seen.insert(fp);
                    if is_dup {
                        result.duplicate_count += 1;
                    } else {
                        result.valid_count += 1;
                    }
                    result.items.push(BatchParseItem {
                        line_number: line_no,
                        raw_line: (*line).to_string(),
                        valid: !is_dup,
                        is_duplicate: is_dup,
                        error_reason: if is_dup {
                            Some("与已有或同批节点重复，已自动跳过".to_string())
                        } else {
                            None
                        },
                        node: Some(node),
                    });
                }
                Err(err) => {
                    result.error_count += 1;
                    result.items.push(BatchParseItem {
                        line_number: line_no,
                        raw_line: (*line).to_string(),
                        valid: false,
                        is_duplicate: false,
                        error_reason: Some(err),
                        node: None,
                    });
                }
            }
        }

        result
    }

    /// 远程拉取订阅内容（提取 `Subscription-Userinfo` 与建议名称；含重定向 SSRF 防护与 16MB 流式上限）
    pub async fn fetch_subscription_with_meta(
        subscription_url: &str,
        proxy_url: Option<&str>,
    ) -> Result<SubscriptionFetchResult, String> {
        Self::fetch_subscription_with_meta_checked(subscription_url, proxy_url, false).await
    }

    #[doc(hidden)]
    pub async fn fetch_subscription_with_meta_checked(
        subscription_url: &str,
        proxy_url: Option<&str>,
        allow_loopback_for_test: bool,
    ) -> Result<SubscriptionFetchResult, String> {
        const MAX_SUBSCRIPTION_BYTES: usize = 16 * 1024 * 1024;
        const MAX_REDIRECT_HOPS: usize = 5;

        let mut current = Url::parse(subscription_url.trim())
            .map_err(|_| "订阅地址必须是合法的 http:// 或 https:// URL".to_string())?;
        if current.scheme() != "http" && current.scheme() != "https" {
            return Err("订阅地址必须是合法的 http:// 或 https:// URL".to_string());
        }

        let clean_proxy = proxy_url.map(str::trim).filter(|s| !s.is_empty());
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(25));
        if let Some(p) = clean_proxy {
            let proxy = Proxy::all(p).map_err(|e| format!("订阅拉取代理无效: {e}"))?;
            builder = builder.proxy(proxy);
        } else {
            builder = builder.no_proxy();
        }
        let client = builder.build().map_err(|e| e.to_string())?;

        let mut resp_opt = None;
        for hop in 0..=MAX_REDIRECT_HOPS {
            if current.scheme() != "http" && current.scheme() != "https" {
                return Err("安全拦截：订阅重定向目标必须是 http:// 或 https:// URL".to_string());
            }
            if clean_proxy.is_none() && !allow_loopback_for_test {
                validate_subscription_target_not_internal(&current).await?;
            }
            let resp = client
                .get(current.clone())
                .header(
                    USER_AGENT,
                    format!("ClashMeta/1.18 AgentProxyHub/{}", ProjectMetadata::VERSION),
                )
                .send()
                .await
                .map_err(|e| format!("拉取订阅失败: {e}"))?;

            let code = resp.status().as_u16();
            if matches!(code, 301 | 302 | 303 | 307 | 308) {
                if hop == MAX_REDIRECT_HOPS {
                    return Err("拉取订阅失败：重定向次数过多".to_string());
                }
                let loc = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| "订阅重定向响应缺少 Location 头".to_string())?;
                current = current
                    .join(loc)
                    .map_err(|e| format!("解析订阅重定向地址失败: {e}"))?;
                continue;
            }
            resp_opt = Some(resp);
            break;
        }
        let mut resp = resp_opt.ok_or_else(|| "拉取订阅失败：未收到有效响应".to_string())?;

        if !resp.status().is_success() {
            return Err(format!("订阅服务端返回 HTTP {}", resp.status().as_u16()));
        }

        let userinfo_raw = resp
            .headers()
            .get("subscription-userinfo")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let header_traffic =
            SubscriptionTrafficParser::parse_subscription_userinfo_header(userinfo_raw.as_deref());

        let content_disp = resp
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let suggested_name = extract_subscription_name(content_disp.as_deref(), &current);

        if let Some(len) = resp.content_length() {
            if len as usize > MAX_SUBSCRIPTION_BYTES {
                return Err("订阅响应体积超过 16MB 安全上限，已中止下载".to_string());
            }
        }
        let mut raw_bytes = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("读取订阅响应体失败: {e}"))?
        {
            if raw_bytes.len().saturating_add(chunk.len()) > MAX_SUBSCRIPTION_BYTES {
                return Err("订阅响应体积超过 16MB 安全上限，已中止下载".to_string());
            }
            raw_bytes.extend_from_slice(&chunk);
        }
        let raw_content = String::from_utf8_lossy(&raw_bytes).into_owned();
        if raw_content.trim().is_empty() {
            return Err("订阅返回空内容".to_string());
        }

        Ok(SubscriptionFetchResult {
            raw_content,
            suggested_name,
            header_traffic,
        })
    }
}

fn is_forbidden_subscription_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.octets()[0] == 0
                || v4.is_broadcast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_forbidden_subscription_ip(std::net::IpAddr::V4(mapped));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

async fn validate_subscription_target_not_internal(url: &Url) -> Result<(), String> {
    let Some(host) = url.host_str() else {
        return Err("订阅地址缺少合法主机名".to_string());
    };
    let clean = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if clean.is_empty()
        || clean == "localhost"
        || clean.ends_with(".localhost")
        || clean.ends_with(".local")
    {
        return Err(format!("安全拦截：禁止直连拉取本机或局域网订阅地址 ({clean})"));
    }
    if let Ok(ip) = clean.parse::<std::net::IpAddr>() {
        if is_forbidden_subscription_ip(ip) {
            return Err(format!("安全拦截：禁止直连拉取环回/私网/元数据地址 ({ip})"));
        }
        return Ok(());
    }
    let port = url.port_or_known_default().unwrap_or(443);
    if let Ok(addrs) = tokio::net::lookup_host((clean.as_str(), port)).await {
        for sa in addrs {
            if is_forbidden_subscription_ip(sa.ip()) {
                return Err(format!(
                    "安全拦截：订阅域名 {clean} 解析到禁止访问的内网或环回地址 ({})",
                    sa.ip()
                ));
            }
        }
    }
    Ok(())
}

fn extract_subscription_name(content_disposition: Option<&str>, sub_uri: &Url) -> String {
    if let Some(cd) = content_disposition {
        if let Some(c) = UTF8_FILENAME_RE.captures(cd) {
            if let Some(m) = c.get(1) {
                let candidate = strip_file_extension(&safe_unescape(m.as_str().trim()));
                if !candidate.is_empty() {
                    return candidate;
                }
            }
        }
        if let Some(c) = PLAIN_FILENAME_RE.captures(cd) {
            if let Some(m) = c.get(1) {
                let candidate = strip_file_extension(&safe_unescape(m.as_str().trim()));
                if !candidate.is_empty() {
                    return candidate;
                }
            }
        }
    }
    sub_uri.host_str().unwrap_or("订阅导入池").to_string()
}

fn strip_file_extension(name: &str) -> String {
    let base = std::path::Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    base.trim().to_string()
}

pub fn looks_like_clash_yaml(text: &str) -> bool {
    !text.trim().is_empty() && CLASH_PROXIES_RE.is_match(text)
}

fn parse_single_line(
    line: &str,
    default_protocol: ProxyProtocol,
    default_group: &str,
) -> Result<ProxyNode, String> {
    let lower = line.to_lowercase();
    if lower.starts_with("trojan://") {
        return parse_trojan(line, default_group);
    }
    if lower.starts_with("ss://") {
        return parse_shadowsocks(line, default_group);
    }
    if lower.starts_with("vless://") {
        return parse_vless(line, default_group);
    }
    if lower.starts_with("hysteria2://") || lower.starts_with("hy2://") {
        return parse_hysteria2(line, default_group);
    }
    if lower.starts_with("tuic://") {
        return parse_tuic(line, default_group);
    }
    if lower.starts_with("wireguard://") || lower.starts_with("wg://") {
        return parse_wireguard(line, default_group);
    }

    if let Some(c) = CLASSIC_URL_RE.captures(line) {
        let scheme = c[1].to_uppercase();
        let proto = match scheme.as_str() {
            "SOCKS5" | "SOCKS5H" => ProxyProtocol::SOCKS5,
            "SOCKS4" | "SOCKS4A" => ProxyProtocol::SOCKS4,
            "HTTPS" => ProxyProtocol::HTTPS,
            _ => ProxyProtocol::HTTP,
        };
        let port = parse_valid_port(&c[5]).ok_or("端口号超出 1~65535 有效范围")?;
        let host = c[4].trim_matches(|ch| ch == '[' || ch == ']');
        let user = c.get(2).map(|m| safe_unescape(m.as_str())).filter(|s| !s.is_empty());
        let pass = c.get(3).map(|m| safe_unescape(m.as_str())).filter(|s| !s.is_empty());
        let qs = c
            .get(6)
            .map(|m| parse_query_string(m.as_str()))
            .unwrap_or_default();
        let remark = c.get(7).map(|m| safe_unescape(m.as_str())).filter(|s| !s.is_empty());
        let mut node = build_node(
            proto,
            host,
            port,
            user.as_deref(),
            pass.as_deref(),
            remark.as_deref(),
            default_group,
        );
        if let Some(sni) = get_ci(&qs, "sni") {
            node.sni = Some(sni.to_string());
        }
        if is_truthy(&qs, "allowInsecure") || is_truthy(&qs, "insecure") {
            node.allow_insecure = true;
        }
        return Ok(node);
    }

    if line.contains(',') {
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        if cols.len() >= 2 {
            if let Some(p2) = parse_valid_port(cols[1]) {
                return Ok(build_node(
                    default_protocol,
                    cols[0],
                    p2,
                    cols.get(2).copied(),
                    cols.get(3).copied(),
                    cols.get(4).copied(),
                    default_group,
                ));
            }
        }
        if cols.len() >= 3 {
            if let (Some(proto), Some(p3)) = (parse_protocol_str(cols[0]), parse_valid_port(cols[2])) {
                return Ok(build_node(
                    proto,
                    cols[1],
                    p3,
                    cols.get(3).copied(),
                    cols.get(4).copied(),
                    cols.get(5).copied(),
                    default_group,
                ));
            }
        }
    }

    if let Some(c) = USER_PASS_AT_HOST_RE.captures(line) {
        if let Some(port) = parse_valid_port(&c[4]) {
            let remark = c.get(5).map(|m| safe_unescape(m.as_str())).filter(|s| !s.is_empty());
            return Ok(build_node(
                default_protocol,
                &c[3],
                port,
                Some(&c[1]),
                Some(&c[2]),
                remark.as_deref(),
                default_group,
            ));
        }
    }

    if let Some(c) = HOST_PORT_AT_USER_PASS_RE.captures(line) {
        if let Some(port) = parse_valid_port(&c[2]) {
            let remark = c.get(5).map(|m| safe_unescape(m.as_str())).filter(|s| !s.is_empty());
            return Ok(build_node(
                default_protocol,
                &c[1],
                port,
                Some(&c[3]),
                Some(&c[4]),
                remark.as_deref(),
                default_group,
            ));
        }
    }

    if let Some(c) = FOUR_COLON_RE.captures(line) {
        if let Some(port) = parse_valid_port(&c[2]) {
            let remark = c.get(5).map(|m| safe_unescape(m.as_str())).filter(|s| !s.is_empty());
            return Ok(build_node(
                default_protocol,
                &c[1],
                port,
                Some(&c[3]),
                Some(&c[4]),
                remark.as_deref(),
                default_group,
            ));
        }
    }

    if let Some(c) = HOST_PORT_RE.captures(line) {
        if let Some(port) = parse_valid_port(&c[2]) {
            let remark = c.get(3).map(|m| safe_unescape(m.as_str())).filter(|s| !s.is_empty());
            return Ok(build_node(
                default_protocol,
                &c[1],
                port,
                None,
                None,
                remark.as_deref(),
                default_group,
            ));
        }
    }

    Err("缺少有效协议前缀或合法端口号 (1-65535)".to_string())
}

fn parse_trojan(line: &str, group: &str) -> Result<ProxyNode, String> {
    let (_, user_info, host, port, qs, remark) = split_generic_uri(line)?;
    let password = safe_unescape(&user_info);
    if password.trim().is_empty() {
        return Err("Trojan 链接缺少密码".to_string());
    }
    let mut node = build_node(
        ProxyProtocol::TROJAN,
        &host,
        port,
        None,
        Some(&password),
        remark.as_deref(),
        group,
    );
    let sni = get_first_ci(&qs, &["sni", "peer"])
        .map(str::to_string)
        .unwrap_or_else(|| host.clone());
    node.sni = Some(sni.clone());
    node.allow_insecure = is_truthy(&qs, "allowInsecure") || is_truthy(&qs, "insecure");
    if !qs.is_empty() {
        node.extra = Some(qs);
    }
    node.isp_summary = format!("Trojan TLS · SNI {sni}");
    Ok(node)
}

fn parse_shadowsocks(line: &str, group: &str) -> Result<ProxyNode, String> {
    let mut body = &line[5..];
    let mut remark = None;
    if let Some(idx) = body.find('#') {
        let r = safe_unescape(&body[idx + 1..]);
        if !r.trim().is_empty() {
            remark = Some(r);
        }
        body = &body[..idx];
    }
    let mut qs = HashMap::new();
    if let Some(idx) = body.find('?') {
        qs = parse_query_string(&body[idx + 1..]);
        body = &body[..idx];
    }

    let (method, password, host, port) = if let Some(at_idx) = body.rfind('@') {
        let cred_raw = &body[..at_idx];
        let hp_raw = body[at_idx + 1..].trim_end_matches('/');
        let (h, p) = split_host_port(hp_raw).ok_or("Shadowsocks 服务器地址或端口格式无效")?;
        let decoded_cred = if cred_raw.contains(':') {
            safe_unescape(cred_raw)
        } else {
            try_decode_base64_str(cred_raw).unwrap_or_else(|| safe_unescape(cred_raw))
        };
        let (m, pw) = decoded_cred
            .split_once(':')
            .ok_or("Shadowsocks 加密方式与密码格式无效")?;
        if m.trim().is_empty() {
            return Err("Shadowsocks 加密方式为空".to_string());
        }
        (m.trim().to_string(), pw.to_string(), h, p)
    } else {
        let decoded = try_decode_base64_str(body).ok_or("Shadowsocks Base64 链接解码失败")?;
        let at_idx = decoded
            .rfind('@')
            .ok_or("Shadowsocks 解码后缺少有效主机与端口")?;
        let (h, p) = split_host_port(decoded[at_idx + 1..].trim_end_matches('/'))
            .ok_or("Shadowsocks 解码后缺少有效主机与端口")?;
        let cred = &decoded[..at_idx];
        let (m, pw) = cred
            .split_once(':')
            .ok_or("Shadowsocks 解码后缺少加密方法与密码")?;
        (m.trim().to_string(), pw.to_string(), h, p)
    };

    let mut node = build_node(
        ProxyProtocol::SHADOWSOCKS,
        &host,
        port,
        None,
        Some(&password),
        remark.as_deref(),
        group,
    );
    let m_lower = method.to_lowercase();
    node.method = Some(m_lower.clone());
    if !qs.is_empty() {
        node.extra = Some(qs);
    }
    node.isp_summary = format!("Shadowsocks · {m_lower}");
    Ok(node)
}

fn parse_vless(line: &str, group: &str) -> Result<ProxyNode, String> {
    let (_, uuid, host, port, qs, remark) = split_generic_uri(line)?;
    if uuid.trim().is_empty() {
        return Err("VLESS 链接缺少 UUID".to_string());
    }
    let clean_uuid = safe_unescape(&uuid);
    let mut node = build_node(
        ProxyProtocol::VLESS,
        &host,
        port,
        Some(&clean_uuid),
        None,
        remark.as_deref(),
        group,
    );
    node.sni = Some(
        get_first_ci(&qs, &["sni", "servername"])
            .map(str::to_string)
            .unwrap_or_else(|| host.clone()),
    );
    node.allow_insecure = is_truthy(&qs, "allowInsecure") || is_truthy(&qs, "insecure");
    let sec = get_ci(&qs, "security").unwrap_or("none").to_string();
    let net = get_ci(&qs, "type").unwrap_or("tcp").to_string();
    node.extra = Some(qs);
    node.isp_summary = format!("VLESS ({sec}/{net}) · sing-box 扩展");
    Ok(node)
}

fn parse_hysteria2(line: &str, group: &str) -> Result<ProxyNode, String> {
    let (_, auth, host, port, qs, remark) = split_generic_uri(line)?;
    if auth.trim().is_empty() {
        return Err("Hysteria2 链接缺少密码".to_string());
    }
    let clean_auth = safe_unescape(&auth);
    let mut node = build_node(
        ProxyProtocol::HYSTERIA2,
        &host,
        port,
        None,
        Some(&clean_auth),
        remark.as_deref(),
        group,
    );
    let sni = get_first_ci(&qs, &["sni", "peer"])
        .map(str::to_string)
        .unwrap_or_else(|| host.clone());
    node.sni = Some(sni.clone());
    node.allow_insecure = is_truthy(&qs, "insecure") || is_truthy(&qs, "allowInsecure");
    node.extra = Some(qs);
    node.isp_summary = format!("Hysteria2 QUIC · SNI {sni} · sing-box");
    Ok(node)
}

fn parse_tuic(line: &str, group: &str) -> Result<ProxyNode, String> {
    let (_, user_info, host, port, qs, remark) = split_generic_uri(line)?;
    let (uuid, pass) = match user_info.split_once(':') {
        Some((u, p)) => (safe_unescape(u), Some(safe_unescape(p))),
        None => (safe_unescape(&user_info), None),
    };
    if uuid.trim().is_empty() {
        return Err("TUIC 链接缺少 UUID".to_string());
    }
    let pass_opt = pass.filter(|s| !s.is_empty());
    let mut node = build_node(
        ProxyProtocol::TUIC,
        &host,
        port,
        Some(&uuid),
        pass_opt.as_deref(),
        remark.as_deref(),
        group,
    );
    let sni = get_ci(&qs, "sni")
        .map(str::to_string)
        .unwrap_or_else(|| host.clone());
    node.sni = Some(sni.clone());
    node.allow_insecure = is_truthy(&qs, "allow_insecure") || is_truthy(&qs, "insecure");
    node.extra = Some(qs);
    node.isp_summary = format!("TUIC v5 · SNI {sni} · sing-box");
    Ok(node)
}

fn parse_wireguard(line: &str, group: &str) -> Result<ProxyNode, String> {
    let (_, priv_key, host, port, qs, remark) = split_generic_uri(line)?;
    if priv_key.trim().is_empty() {
        return Err("WireGuard 链接缺少 PrivateKey".to_string());
    }
    let clean_key = safe_unescape(&priv_key);
    let mut node = build_node(
        ProxyProtocol::WIREGUARD,
        &host,
        port,
        None,
        Some(&clean_key),
        remark.as_deref(),
        group,
    );
    node.extra = Some(qs);
    node.isp_summary = "WireGuard UDP · sing-box 扩展".to_string();
    Ok(node)
}

#[allow(clippy::type_complexity)]
fn split_generic_uri(
    line: &str,
) -> Result<(String, String, String, i32, HashMap<String, String>, Option<String>), String> {
    let (scheme, rest) = line.split_once("://").ok_or("无效协议 URI")?;
    let mut body = rest;
    let mut remark = None;
    if let Some(hash_idx) = body.find('#') {
        let r = safe_unescape(&body[hash_idx + 1..]);
        if !r.trim().is_empty() {
            remark = Some(r);
        }
        body = &body[..hash_idx];
    }
    let mut qs = HashMap::new();
    if let Some(q_idx) = body.find('?') {
        qs = parse_query_string(&body[q_idx + 1..]);
        body = &body[..q_idx];
    }
    let at_idx = body.rfind('@').ok_or("缺少凭据与主机分隔符 @")?;
    let user_info = body[..at_idx].to_string();
    let hp_raw = body[at_idx + 1..].trim_end_matches('/');
    let (host, port) = split_host_port(hp_raw).ok_or("服务器地址或端口无效")?;
    Ok((scheme.to_lowercase(), user_info, host, port, qs, remark))
}

fn split_host_port(raw: &str) -> Option<(String, i32)> {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = rest[..end].to_string();
        let port_str = rest[end + 1..].strip_prefix(':')?;
        let port = parse_valid_port(port_str)?;
        return Some((host, port));
    }
    let (host, port_str) = s.rsplit_once(':')?;
    let host_clean = host.trim();
    if host_clean.is_empty() {
        return None;
    }
    let port = parse_valid_port(port_str)?;
    Some((host_clean.to_string(), port))
}

fn parse_valid_port(s: &str) -> Option<i32> {
    let p = s.trim().parse::<i32>().ok()?;
    (1..=65535).contains(&p).then_some(p)
}

fn parse_protocol_str(s: &str) -> Option<ProxyProtocol> {
    match s.trim().to_uppercase().as_str() {
        "SOCKS5" | "SOCKS5H" => Some(ProxyProtocol::SOCKS5),
        "SOCKS4" | "SOCKS4A" => Some(ProxyProtocol::SOCKS4),
        "HTTP" => Some(ProxyProtocol::HTTP),
        "HTTPS" => Some(ProxyProtocol::HTTPS),
        "TROJAN" => Some(ProxyProtocol::TROJAN),
        "SHADOWSOCKS" | "SS" => Some(ProxyProtocol::SHADOWSOCKS),
        "VLESS" => Some(ProxyProtocol::VLESS),
        "HYSTERIA2" | "HY2" => Some(ProxyProtocol::HYSTERIA2),
        "TUIC" => Some(ProxyProtocol::TUIC),
        "WIREGUARD" | "WG" => Some(ProxyProtocol::WIREGUARD),
        _ => None,
    }
}

fn build_node(
    protocol: ProxyProtocol,
    host: &str,
    port: i32,
    username: Option<&str>,
    password: Option<&str>,
    remark: Option<&str>,
    group: &str,
) -> ProxyNode {
    let clean_host = host.trim().trim_matches(|c| c == '[' || c == ']');
    let clean_user = username.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let clean_pass = password.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let clean_remark = remark.map(str::trim).filter(|s| !s.is_empty());
    let name = clean_remark
        .map(str::to_string)
        .unwrap_or_else(|| format!("{protocol} {clean_host}:{port}"));

    ProxyNode {
        name,
        group: if group.trim().is_empty() {
            "批量导入池".to_string()
        } else {
            group.trim().to_string()
        },
        protocol,
        host: clean_host.to_string(),
        port,
        has_credential: clean_pass.is_some()
            || (matches!(protocol, ProxyProtocol::VLESS | ProxyProtocol::TUIC)
                && clean_user.is_some()),
        username: clean_user,
        password: clean_pass,
        ..ProxyNode::default()
    }
}

fn parse_query_string(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (safe_unescape(k), safe_unescape(v)),
            None => (safe_unescape(pair), String::new()),
        };
        if !k.trim().is_empty() {
            map.insert(k.trim().to_string(), v);
        }
    }
    map
}

fn get_ci<'a>(map: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    if let Some(v) = map.get(key) {
        if !v.trim().is_empty() {
            return Some(v.as_str());
        }
    }
    map.iter()
        .find(|(k, v)| k.eq_ignore_ascii_case(key) && !v.trim().is_empty())
        .map(|(_, v)| v.as_str())
}

fn get_first_ci<'a>(map: &'a HashMap<String, String>, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(v) = get_ci(map, k) {
            return Some(v);
        }
    }
    None
}

fn is_truthy(map: &HashMap<String, String>, key: &str) -> bool {
    get_ci(map, key).is_some_and(|v| {
        let l = v.trim().to_lowercase();
        l == "1" || l == "true" || l == "yes"
    })
}

fn safe_unescape(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn try_decode_base64_str(raw: &str) -> Option<String> {
    let clean: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.len() < 4 {
        return None;
    }
    let mut padded = clean.clone();
    while padded.len() % 4 != 0 {
        padded.push('=');
    }
    let decoded = B64_STD
        .decode(&padded)
        .or_else(|_| B64_URL.decode(&padded))
        .ok()?;
    String::from_utf8(decoded).ok()
}

fn try_decode_base64_block(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || looks_like_clash_yaml(trimmed)
        || trimmed.contains(',')
    {
        return raw.to_string();
    }
    // 支持折叠多行 Base64（每行 76 字符换行）
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() >= 16
        && compact
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_' | b'='))
    {
        if let Some(decoded) = try_decode_base64_str(&compact) {
            if decoded.contains("://") || looks_like_clash_yaml(&decoded) {
                return decoded;
            }
        }
    }
    raw.to_string()
}

// ── Clash / Mihomo YAML 订阅解析器（兼容单行流式、多行缩进、嵌套子块、多行列表 alpn） ──

fn parse_clash_yaml(
    yaml: &str,
    default_group: &str,
    existing_fps: &HashSet<String>,
) -> BatchParseResult {
    let entries = extract_clash_proxy_maps(yaml);
    let mut seen = HashSet::new();
    let mut result = BatchParseResult {
        total_lines: entries.len() as i32,
        ..BatchParseResult::default()
    };

    for (idx, (summary, map)) in entries.into_iter().enumerate() {
        let line_no = (idx + 1) as i32;
        match build_node_from_clash_map(&map, default_group) {
            Ok(mut node) => {
                if node.allow_insecure {
                    node.insecure_approved = false;
                }
                let fp = node.fingerprint();
                let is_dup = existing_fps.contains(&fp) || !seen.insert(fp);
                if is_dup {
                    result.duplicate_count += 1;
                } else {
                    result.valid_count += 1;
                }
                result.items.push(BatchParseItem {
                    line_number: line_no,
                    raw_line: summary,
                    valid: !is_dup,
                    is_duplicate: is_dup,
                    error_reason: if is_dup {
                        Some("与已有或同批节点重复，已自动跳过".to_string())
                    } else {
                        None
                    },
                    node: Some(node),
                });
            }
            Err(err) => {
                result.error_count += 1;
                result.items.push(BatchParseItem {
                    line_number: line_no,
                    raw_line: summary,
                    valid: false,
                    is_duplicate: false,
                    error_reason: Some(err),
                    node: None,
                });
            }
        }
    }

    result
}

fn extract_clash_proxy_maps(yaml: &str) -> Vec<(String, HashMap<String, String>)> {
    let mut list: Vec<(String, HashMap<String, String>)> = Vec::new();
    let mut in_proxies = false;
    let mut proxies_indent: i32 = -1;

    let mut current: Option<HashMap<String, String>> = None;
    let mut current_item_indent: i32 = -1;
    let mut parent_stack: Vec<(i32, String)> = Vec::new();

    let flush = |cur: &mut Option<HashMap<String, String>>,
                 stack: &mut Vec<(i32, String)>,
                 out: &mut Vec<(String, HashMap<String, String>)>| {
        if let Some(map) = cur.take() {
            if !map.is_empty() {
                let summary = get_ci(&map, "name")
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        format!(
                            "{}://{}:{}",
                            get_ci(&map, "type").unwrap_or("proxy"),
                            get_ci(&map, "server").unwrap_or("?"),
                            get_ci(&map, "port").unwrap_or("?")
                        )
                    });
                out.push((summary, map));
            }
        }
        stack.clear();
    };

    for raw_line in yaml.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw_line.bytes().take_while(|&b| b == b' ').count() as i32;

        if !in_proxies {
            if trimmed == "proxies:" {
                in_proxies = true;
                proxies_indent = indent;
            }
            continue;
        }

        if indent <= proxies_indent && !trimmed.starts_with('-') {
            flush(&mut current, &mut parent_stack, &mut list);
            break;
        }

        if trimmed.starts_with("- {") || trimmed.starts_with("-{") {
            flush(&mut current, &mut parent_stack, &mut list);
            if let (Some(s), Some(e)) = (trimmed.find('{'), trimmed.rfind('}')) {
                if e > s {
                    let map = parse_yaml_inline_map(&trimmed[s + 1..e]);
                    if !map.is_empty() {
                        let summary = get_ci(&map, "name")
                            .map(str::to_string)
                            .unwrap_or_else(|| trimmed.to_string());
                        list.push((summary, map));
                    }
                }
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("- ") {
            if current.is_some() && indent > current_item_indent && !parent_stack.is_empty() {
                while let Some(&(pi, _)) = parent_stack.last() {
                    if indent < pi {
                        parent_stack.pop();
                    } else {
                        break;
                    }
                }
                if !parent_stack.is_empty() {
                    let list_key = parent_stack
                        .iter()
                        .map(|(_, k)| k.as_str())
                        .collect::<Vec<_>>()
                        .join(".");
                    let item_val = unquote_yaml(strip_yaml_inline_comment(rest).trim());
                    if !item_val.is_empty() {
                        if let Some(ref mut cur) = current {
                            let merged = match cur.get(&list_key) {
                                Some(ex) if !ex.is_empty() => format!("{ex},{item_val}"),
                                _ => item_val,
                            };
                            cur.insert(list_key, merged);
                        }
                    }
                    continue;
                }
            }

            flush(&mut current, &mut parent_stack, &mut list);
            let mut map = HashMap::new();
            current_item_indent = indent;
            parent_stack.clear();
            parse_yaml_kv_into(rest.trim(), None, &mut map);
            current = Some(map);
            continue;
        }

        if let Some(ref mut cur) = current {
            while let Some(&(pi, _)) = parent_stack.last() {
                if indent <= pi {
                    parent_stack.pop();
                } else {
                    break;
                }
            }

            let prefix = if parent_stack.is_empty() {
                None
            } else {
                Some(
                    parent_stack
                        .iter()
                        .map(|(_, k)| k.as_str())
                        .collect::<Vec<_>>()
                        .join("."),
                )
            };

            if let Some(colon) = find_unquoted_colon(trimmed) {
                let key = unquote_yaml(trimmed[..colon].trim());
                let val = strip_yaml_inline_comment(trimmed[colon + 1..].trim()).trim();
                let full_key = match prefix.as_deref() {
                    Some(p) => format!("{p}.{key}"),
                    None => key.clone(),
                };
                if val.is_empty() {
                    if indent > current_item_indent {
                        parent_stack.push((indent, key));
                    }
                } else if val.starts_with('{') && val.ends_with('}') {
                    let nested = parse_yaml_inline_map(&val[1..val.len() - 1]);
                    for (nk, nv) in nested {
                        cur.insert(format!("{full_key}.{nk}"), nv);
                    }
                } else if val.starts_with('[') && val.ends_with(']') {
                    let cleaned = split_top_level(&val[1..val.len() - 1], ',')
                        .into_iter()
                        .map(|x| unquote_yaml(x.trim()))
                        .filter(|x| !x.is_empty())
                        .collect::<Vec<_>>()
                        .join(",");
                    cur.insert(full_key, cleaned);
                } else {
                    cur.insert(full_key, unquote_yaml(val));
                }
            }
        }
    }

    flush(&mut current, &mut parent_stack, &mut list);
    list
}

fn parse_yaml_inline_map(body: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for tok in split_top_level(body, ',') {
        if let Some(colon) = find_unquoted_colon(&tok) {
            let key = unquote_yaml(tok[..colon].trim());
            let val = tok[colon + 1..].trim();
            if val.starts_with('{') && val.ends_with('}') {
                for (nk, nv) in parse_yaml_inline_map(&val[1..val.len() - 1]) {
                    map.insert(format!("{key}.{nk}"), nv);
                }
            } else if val.starts_with('[') && val.ends_with(']') {
                let cleaned = split_top_level(&val[1..val.len() - 1], ',')
                    .into_iter()
                    .map(|x| unquote_yaml(x.trim()))
                    .filter(|x| !x.is_empty())
                    .collect::<Vec<_>>()
                    .join(",");
                map.insert(key, cleaned);
            } else {
                map.insert(key, unquote_yaml(val));
            }
        }
    }
    map
}

fn parse_yaml_kv_into(line: &str, parent_key: Option<&str>, map: &mut HashMap<String, String>) {
    let Some(colon) = find_unquoted_colon(line) else {
        return;
    };
    let key = unquote_yaml(line[..colon].trim());
    let val = strip_yaml_inline_comment(line[colon + 1..].trim()).trim();
    let full_key = match parent_key {
        Some(p) => format!("{p}.{key}"),
        None => key,
    };
    if val.starts_with('{') && val.ends_with('}') {
        for (nk, nv) in parse_yaml_inline_map(&val[1..val.len() - 1]) {
            map.insert(format!("{full_key}.{nk}"), nv);
        }
    } else if val.starts_with('[') && val.ends_with(']') {
        let cleaned = split_top_level(&val[1..val.len() - 1], ',')
            .into_iter()
            .map(|x| unquote_yaml(x.trim()))
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(",");
        map.insert(full_key, cleaned);
    } else {
        map.insert(full_key, unquote_yaml(val));
    }
}

fn split_top_level(input: &str, sep: char) -> Vec<String> {
    let mut res = Vec::new();
    let mut cur = String::new();
    let mut brace = 0usize;
    let mut bracket = 0usize;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            cur.push(c);
            if c == '\\' {
                if let Some(next_c) = chars.next() {
                    cur.push(next_c);
                }
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '{' => {
                brace += 1;
                cur.push(c);
            }
            '}' => {
                brace = brace.saturating_sub(1);
                cur.push(c);
            }
            '[' => {
                bracket += 1;
                cur.push(c);
            }
            ']' => {
                bracket = bracket.saturating_sub(1);
                cur.push(c);
            }
            ch if ch == sep && brace == 0 && bracket == 0 => {
                res.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        res.push(cur);
    }
    res
}

fn find_unquoted_colon(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, c) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == ':' {
            return Some(idx);
        }
    }
    None
}

fn strip_yaml_inline_comment(raw: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut prev_ws = true;
    for (idx, c) in raw.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            prev_ws = false;
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            prev_ws = false;
        } else if c == '#' && prev_ws {
            return &raw[..idx];
        } else {
            prev_ws = c.is_whitespace();
        }
    }
    raw
}

fn unquote_yaml(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        return t[1..t.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\");
    }
    t.to_string()
}

fn build_node_from_clash_map(
    m: &HashMap<String, String>,
    group: &str,
) -> Result<ProxyNode, String> {
    let ptype = get_ci(m, "type").unwrap_or("").trim().to_lowercase();
    let server = get_ci(m, "server").unwrap_or("").trim();
    let port_str = get_ci(m, "port").unwrap_or("");
    let name = get_ci(m, "name").unwrap_or("").trim();

    let Some(port) = parse_valid_port(port_str) else {
        return Err(format!("节点 {name} 缺少有效 server 或 port"));
    };
    if server.is_empty() {
        return Err(format!("节点 {name} 缺少有效 server 或 port"));
    }

    let insecure = is_truthy(m, "skip-cert-verify") || is_truthy(m, "allowInsecure");
    let sni = get_first_ci(m, &["sni", "servername"]).map(str::to_string);
    let name_opt = (!name.is_empty()).then_some(name);

    match ptype.as_str() {
        "trojan" => {
            let pass = get_ci(m, "password").ok_or_else(|| format!("Trojan 节点 {name} 缺少 password"))?;
            let mut node = build_node(ProxyProtocol::TROJAN, server, port, None, Some(pass), name_opt, group);
            let sni_val = sni.unwrap_or_else(|| server.to_string());
            node.sni = Some(sni_val.clone());
            node.allow_insecure = insecure;
            node.isp_summary = format!("Trojan TLS · SNI {sni_val}");
            Ok(node)
        }
        "ss" | "shadowsocks" => {
            let cipher = get_ci(m, "cipher").ok_or_else(|| format!("SS 节点 {name} 缺少 cipher"))?;
            let pass = get_ci(m, "password").ok_or_else(|| format!("SS 节点 {name} 缺少 password"))?;
            let mut node = build_node(ProxyProtocol::SHADOWSOCKS, server, port, None, Some(pass), name_opt, group);
            let c_lower = cipher.to_lowercase();
            node.method = Some(c_lower.clone());
            let mut extra = HashMap::new();
            if let Some(plugin) = get_ci(m, "plugin") {
                extra.insert("plugin".to_string(), plugin.to_string());
            }
            if get_ci(m, "smux.enabled").is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1") {
                extra.insert("multiplex".to_string(), "true".to_string());
                if let Some(proto) = get_ci(m, "smux.protocol") {
                    extra.insert("mux_protocol".to_string(), proto.to_string());
                }
                if let Some(pad) = get_ci(m, "smux.padding") {
                    extra.insert("mux_padding".to_string(), pad.to_string());
                }
            }
            if !extra.is_empty() {
                node.extra = Some(extra);
            }
            node.isp_summary = format!("Shadowsocks · {c_lower}");
            Ok(node)
        }
        "vless" => {
            let uuid = get_ci(m, "uuid").ok_or_else(|| format!("VLESS 节点 {name} 缺少 uuid"))?;
            let mut node = build_node(ProxyProtocol::VLESS, server, port, Some(uuid), None, name_opt, group);
            node.sni = Some(sni.unwrap_or_else(|| server.to_string()));
            node.allow_insecure = insecure;
            let mut extra = HashMap::new();
            if let Some(pbk) = get_ci(m, "reality-opts.public-key") {
                extra.insert("security".to_string(), "reality".to_string());
                extra.insert("pbk".to_string(), pbk.to_string());
                if let Some(sid) = get_ci(m, "reality-opts.short-id") {
                    extra.insert("sid".to_string(), sid.to_string());
                }
            } else if is_truthy(m, "tls") {
                extra.insert("security".to_string(), "tls".to_string());
            }
            for (src_k, dst_k) in [
                ("flow", "flow"),
                ("packet-encoding", "packetEncoding"),
                ("client-fingerprint", "fp"),
                ("alpn", "alpn"),
                ("network", "type"),
                ("ws-opts.path", "path"),
                ("ws-opts.headers.Host", "host"),
                ("ws-opts.max-early-data", "max-early-data"),
                ("ws-opts.early-data-header-name", "early-data-header-name"),
                ("h2-opts.path", "path"),
                ("h2-opts.host", "host"),
                ("grpc-opts.grpc-service-name", "serviceName"),
            ] {
                if let Some(v) = get_ci(m, src_k) {
                    extra.insert(dst_k.to_string(), v.to_string());
                }
            }
            if is_truthy(m, "ws-opts.v2ray-http-upgrade") || is_truthy(m, "v2ray-http-upgrade") {
                extra.insert("type".to_string(), "httpupgrade".to_string());
            }
            let sec = extra.get("security").cloned().unwrap_or_else(|| "tls".to_string());
            if !extra.is_empty() {
                node.extra = Some(extra);
            }
            node.isp_summary = format!("VLESS ({sec}) · sing-box");
            Ok(node)
        }
        "hysteria2" | "hy2" => {
            let pass = get_ci(m, "password").ok_or_else(|| format!("Hysteria2 节点 {name} 缺少 password"))?;
            let mut node = build_node(ProxyProtocol::HYSTERIA2, server, port, None, Some(pass), name_opt, group);
            node.sni = Some(sni.unwrap_or_else(|| server.to_string()));
            node.allow_insecure = insecure;
            let mut extra = HashMap::new();
            for k in ["obfs", "obfs-password", "alpn"] {
                if let Some(v) = get_ci(m, k) {
                    extra.insert(k.to_string(), v.to_string());
                }
            }
            if !extra.is_empty() {
                node.extra = Some(extra);
            }
            node.isp_summary = "Hysteria2 QUIC · sing-box".to_string();
            Ok(node)
        }
        "tuic" => {
            let uuid = get_ci(m, "uuid").ok_or_else(|| format!("TUIC 节点 {name} 缺少 uuid"))?;
            let pass = get_ci(m, "password");
            let mut node = build_node(ProxyProtocol::TUIC, server, port, Some(uuid), pass, name_opt, group);
            node.sni = Some(sni.unwrap_or_else(|| server.to_string()));
            node.allow_insecure = insecure;
            let mut extra = HashMap::new();
            if let Some(cc) = get_ci(m, "congestion-controller") {
                extra.insert("congestion_control".to_string(), cc.to_string());
            }
            if let Some(alpn) = get_ci(m, "alpn") {
                extra.insert("alpn".to_string(), alpn.to_string());
            }
            if !extra.is_empty() {
                node.extra = Some(extra);
            }
            node.isp_summary = "TUIC v5 · sing-box".to_string();
            Ok(node)
        }
        "wireguard" | "wg" => {
            let priv_k = get_ci(m, "private-key")
                .ok_or_else(|| format!("WireGuard 节点 {name} 缺少 private-key"))?;
            let mut node = build_node(ProxyProtocol::WIREGUARD, server, port, None, Some(priv_k), name_opt, group);
            let mut extra = HashMap::new();
            if let Some(pub_k) = get_ci(m, "public-key") {
                extra.insert("publickey".to_string(), pub_k.to_string());
            }
            if let Some(ip) = get_ci(m, "ip") {
                extra.insert("address".to_string(), ip.to_string());
            }
            if let Some(mtu) = get_ci(m, "mtu") {
                extra.insert("mtu".to_string(), mtu.to_string());
            }
            if !extra.is_empty() {
                node.extra = Some(extra);
            }
            node.isp_summary = "WireGuard · sing-box".to_string();
            Ok(node)
        }
        "socks5" => Ok(build_node(
            ProxyProtocol::SOCKS5,
            server,
            port,
            get_ci(m, "username"),
            get_ci(m, "password"),
            name_opt,
            group,
        )),
        "http" => {
            let use_tls = is_truthy(m, "tls");
            let mut node = build_node(
                if use_tls { ProxyProtocol::HTTPS } else { ProxyProtocol::HTTP },
                server,
                port,
                get_ci(m, "username"),
                get_ci(m, "password"),
                name_opt,
                group,
            );
            if use_tls {
                node.sni = Some(sni.unwrap_or_else(|| server.to_string()));
                node.allow_insecure = insecure;
            }
            Ok(node)
        }
        other => Err(format!(
            "协议 type={other} 暂不支持（支持 trojan/ss/vless/hysteria2/tuic/wireguard/socks5/http）"
        )),
    }
}

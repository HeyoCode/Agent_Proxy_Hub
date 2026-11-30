//! 物理网卡直绑上游拨号器：
//! 支持 SOCKS5/5h、SOCKS4/4a、HTTP CONNECT、HTTPS TLS、Trojan TLS、Shadowsocks AEAD、L2 sing-box 桥接及双跳链式代理。

use aph_core::{IsolationSettings, ProxyNode, ProxyProtocol};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::crypto::{build_trojan_connect_header, encode_socks_address, ShadowsocksAeadStream};
use crate::dns::CleanDnsResolver;
use crate::nic::PhysicalNicManager;
use crate::sidecar::SingBoxSidecarManager;
use crate::sni::is_valid_hostname;

pub trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncStream for T {}

pub type BoxedStream = Box<dyn AsyncStream>;

pub struct UpstreamConnector {
    nic_manager: Arc<PhysicalNicManager>,
    dns_resolver: Arc<CleanDnsResolver>,
    sidecar: Option<Arc<SingBoxSidecarManager>>,
    strict_tls: Arc<ClientConfig>,
    insecure_tls: Arc<ClientConfig>,
}

impl UpstreamConnector {
    pub fn new(
        nic_manager: Arc<PhysicalNicManager>,
        dns_resolver: Arc<CleanDnsResolver>,
        sidecar: Option<Arc<SingBoxSidecarManager>>,
    ) -> Self {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

        let strict_tls = ClientConfig::builder()
            .with_root_certificates(root_store)
            .with_no_client_auth();

        let insecure_tls = ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoCertificateVerification))
            .with_no_client_auth();

        Self {
            nic_manager,
            dns_resolver,
            sidecar,
            strict_tls: Arc::new(strict_tls),
            insecure_tls: Arc::new(insecure_tls),
        }
    }

    pub fn nic_manager(&self) -> &Arc<PhysicalNicManager> {
        &self.nic_manager
    }

    pub fn dns_resolver(&self) -> &Arc<CleanDnsResolver> {
        &self.dns_resolver
    }

    pub fn sidecar(&self) -> Option<&Arc<SingBoxSidecarManager>> {
        self.sidecar.as_ref()
    }

    pub fn is_ipv6_literal(host: &str) -> bool {
        let clean = host.trim().trim_matches(|c| c == '[' || c == ']');
        matches!(clean.parse::<IpAddr>(), Ok(IpAddr::V6(_)))
    }

    /// 双跳链式代理拨号：前置加速中转节点 (L1/L2) -> 落地干净代理节点 (L1) -> 目标 AI 服务器
    pub async fn connect_chain(
        &self,
        relay_node: Option<&ProxyNode>,
        landing_node: &ProxyNode,
        target_host: &str,
        target_port: u16,
        settings: &IsolationSettings,
    ) -> io::Result<BoxedStream> {
        let Some(relay) = relay_node else {
            return self
                .connect_via_node(landing_node, target_host, target_port, settings)
                .await;
        };
        if relay.id == landing_node.id
            || relay.protocol == ProxyProtocol::DIRECT_PHYSICAL
            || landing_node.protocol == ProxyProtocol::DIRECT_PHYSICAL
        {
            return self
                .connect_via_node(landing_node, target_host, target_port, settings)
                .await;
        }
        if landing_node.requires_sidecar_engine() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "VLESS / Hysteria2 / TUIC / WireGuard 请作为「前置中转」或直连出口使用，二级落地请搭配 SOCKS5 / HTTP / Trojan / Shadowsocks",
            ));
        }

        let relay_stream = self
            .connect_via_node(relay, &landing_node.host, landing_node.port as u16, settings)
            .await?;

        tokio::time::timeout(
            Duration::from_secs(10),
            self.handshake_over_transport(relay_stream, landing_node, target_host, target_port),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "链式代理二级落地握手超时"))?
    }

    /// 通过物理网卡连接指定代理节点，并让该节点代为连向 target_host:target_port
    pub async fn connect_via_node(
        &self,
        node: &ProxyNode,
        target_host: &str,
        target_port: u16,
        settings: &IsolationSettings,
    ) -> io::Result<BoxedStream> {
        if !settings.enable_ipv6 && Self::is_ipv6_literal(target_host) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "IPv6 开关已关闭，已阻断 IPv6 目标连接",
            ));
        }

        if node.allow_insecure && !node.insecure_approved {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("节点「{}」开启了跳过 TLS 证书校验且尚未人工批准，已拒绝连接", node.name),
            ));
        }

        if node.protocol == ProxyProtocol::DIRECT_PHYSICAL {
            return self
                .connect_direct_physical(target_host, target_port, settings)
                .await;
        }

        if node.requires_sidecar_engine() {
            return self
                .connect_via_sidecar_bridge(node, target_host, target_port, settings)
                .await;
        }

        let clean_proxy_host = node.host.trim().trim_matches(|c| c == '[' || c == ']');
        let proxy_ip: IpAddr = if let Ok(ip) = clean_proxy_host.parse::<IpAddr>() {
            if ip.is_ipv6() && !settings.enable_ipv6 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "IPv6 开关已关闭，无法连接 IPv6 代理节点",
                ));
            }
            ip
        } else if settings.direct_physical_doh_enabled {
            self.dns_resolver
                .resolve_host(clean_proxy_host, &settings.doh_server_ip, settings.enable_ipv6)
                .await?
        } else {
            resolve_system_ip(clean_proxy_host, settings.enable_ipv6).await?
        };

        let remote = SocketAddr::new(proxy_ip, node.port as u16);
        tokio::time::timeout(Duration::from_secs(10), async {
            let tcp = self.nic_manager.connect_bound_tcp(remote).await?;
            let _ = tcp.set_nodelay(true);
            self.handshake_over_transport(Box::new(tcp), node, target_host, target_port)
                .await
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "连接上游代理节点超时"))?
    }

    async fn connect_via_sidecar_bridge(
        &self,
        node: &ProxyNode,
        target_host: &str,
        target_port: u16,
        settings: &IsolationSettings,
    ) -> io::Result<BoxedStream> {
        let Some(sidecar) = self.sidecar.as_ref() else {
            return Err(io::Error::other("sing-box 扩展引擎未初始化"));
        };

        let bridge_port = match sidecar.get_bridge_port(&node.id) {
            Some(p) => p,
            None => {
                let bound_nic = self.nic_manager.get_locked_adapter().map(|a| a.name);
                sidecar
                    .ensure_ephemeral_nodes_ready(
                        std::slice::from_ref(node),
                        bound_nic.as_deref(),
                        settings,
                        None,
                    )
                    .map_err(io::Error::other)?;
                sidecar
                    .get_bridge_port(&node.id)
                    .ok_or_else(|| io::Error::other("sing-box 本地桥接端口尚未就绪"))?
            }
        };

        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, bridge_port as u16));
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut tcp = TcpStream::connect(addr).await?;
            let _ = tcp.set_nodelay(true);
            let bridge_node = ProxyNode {
                protocol: ProxyProtocol::SOCKS5,
                host: "127.0.0.1".to_string(),
                port: bridge_port,
                ..ProxyNode::default()
            };
            handshake_socks5(&mut tcp, &bridge_node, target_host, target_port).await?;
            Ok(Box::new(tcp) as BoxedStream)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "sing-box 本地桥接握手超时"))?
    }

    async fn handshake_over_transport(
        &self,
        mut transport: BoxedStream,
        node: &ProxyNode,
        target_host: &str,
        target_port: u16,
    ) -> io::Result<BoxedStream> {
        match node.protocol {
            ProxyProtocol::DIRECT_PHYSICAL => Ok(transport),
            ProxyProtocol::SOCKS5 => {
                handshake_socks5(&mut transport, node, target_host, target_port).await?;
                Ok(transport)
            }
            ProxyProtocol::SOCKS4 => {
                handshake_socks4(&mut transport, target_host, target_port).await?;
                Ok(transport)
            }
            ProxyProtocol::HTTP => {
                handshake_http_connect(&mut transport, node, target_host, target_port).await?;
                Ok(transport)
            }
            ProxyProtocol::HTTPS => {
                let mut tls = self.upgrade_tls(transport, node).await?;
                handshake_http_connect(&mut tls, node, target_host, target_port).await?;
                Ok(Box::new(tls))
            }
            ProxyProtocol::TROJAN => {
                let mut tls = self.upgrade_tls(transport, node).await?;
                let header = build_trojan_connect_header(
                    node.password.as_deref().unwrap_or(""),
                    target_host,
                    target_port,
                )?;
                tls.write_all(&header).await?;
                tls.flush().await?;
                Ok(Box::new(tls))
            }
            ProxyProtocol::SHADOWSOCKS => {
                let method = node
                    .method
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("aes-256-gcm");
                let mut ss = ShadowsocksAeadStream::new(
                    transport,
                    method,
                    node.password.as_deref().unwrap_or(""),
                )?;
                let addr_hdr = encode_socks_address(target_host, target_port)?;
                ss.write_all(&addr_hdr).await?;
                ss.flush().await?;
                Ok(Box::new(ss))
            }
            other => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("不支持的代理协议: {other}"),
            )),
        }
    }

    async fn upgrade_tls(
        &self,
        transport: BoxedStream,
        node: &ProxyNode,
    ) -> io::Result<tokio_rustls::client::TlsStream<BoxedStream>> {
        let sni_raw = node
            .sni
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&node.host);
        let server_name = ServerName::try_from(sni_raw.to_string())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("无效 TLS SNI: {sni_raw}")))?;
        let cfg = if node.allow_insecure && node.insecure_approved {
            Arc::clone(&self.insecure_tls)
        } else {
            Arc::clone(&self.strict_tls)
        };
        let connector = TlsConnector::from(cfg);
        connector
            .connect(server_name, transport)
            .await
            .map_err(|e| io::Error::other(format!("上游 TLS 握手失败: {e}")))
    }

    /// 物理网卡直接连接远端目标
    pub async fn connect_direct_physical(
        &self,
        host: &str,
        port: u16,
        settings: &IsolationSettings,
    ) -> io::Result<BoxedStream> {
        let clean = host.trim().trim_matches(|c| c == '[' || c == ']');
        if !settings.enable_ipv6 && Self::is_ipv6_literal(clean) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "IPv6 开关已关闭，已阻断 IPv6 直连",
            ));
        }

        let ip = if let Ok(parsed) = clean.parse::<IpAddr>() {
            parsed
        } else {
            self.dns_resolver
                .resolve_host(clean, &settings.doh_server_ip, settings.enable_ipv6)
                .await?
        };

        let remote = SocketAddr::new(ip, port);
        tokio::time::timeout(Duration::from_secs(10), async {
            let tcp = self.nic_manager.connect_bound_tcp(remote).await?;
            let _ = tcp.set_nodelay(true);
            Ok(Box::new(tcp) as BoxedStream)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "物理网卡直连目标超时"))?
    }
}

async fn resolve_system_ip(host: &str, enable_ipv6: bool) -> io::Result<IpAddr> {
    let addrs = tokio::net::lookup_host((host, 0)).await?;
    let mut v6 = None;
    for sa in addrs {
        if sa.is_ipv4() {
            return Ok(sa.ip());
        }
        if enable_ipv6 && v6.is_none() {
            v6 = Some(sa.ip());
        }
    }
    v6.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("无法解析代理节点域名: {host}")))
}

async fn handshake_socks5<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    node: &ProxyNode,
    target_host: &str,
    target_port: u16,
) -> io::Result<()> {
    let has_auth = node.username.as_deref().is_some_and(|u| !u.is_empty());
    let greeting: &[u8] = if has_auth {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    stream.write_all(greeting).await?;
    stream.flush().await?;

    let mut method_resp = [0u8; 2];
    stream.read_exact(&mut method_resp).await?;
    if method_resp[0] != 0x05 || method_resp[1] == 0xFF {
        return Err(io::Error::other("上游 SOCKS5 代理拒绝认证协商"));
    }

    if method_resp[1] == 0x02 {
        let u_bytes = node.username.as_deref().unwrap_or("").as_bytes();
        let p_bytes = node.password.as_deref().unwrap_or("").as_bytes();
        if u_bytes.len() > 255 || p_bytes.len() > 255 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "上游 SOCKS5 用户名或密码超过 RFC1929 255 字节上限",
            ));
        }
        let mut auth_req = Vec::with_capacity(3 + u_bytes.len() + p_bytes.len());
        auth_req.push(0x01);
        auth_req.push(u_bytes.len() as u8);
        auth_req.extend_from_slice(u_bytes);
        auth_req.push(p_bytes.len() as u8);
        auth_req.extend_from_slice(p_bytes);
        stream.write_all(&auth_req).await?;
        stream.flush().await?;

        let mut auth_resp = [0u8; 2];
        stream.read_exact(&mut auth_resp).await?;
        if auth_resp[1] != 0x00 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "上游 SOCKS5 用户名或密码认证失败",
            ));
        }
    }

    let addr_bytes = encode_socks_address(target_host, target_port)?;
    let mut req = Vec::with_capacity(3 + addr_bytes.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    req.extend_from_slice(&addr_bytes);
    stream.write_all(&req).await?;
    stream.flush().await?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).await?;
    if hdr[1] != 0x00 {
        return Err(io::Error::other(format!(
            "上游 SOCKS5 连接目标失败，返回码: 0x{:02X}",
            hdr[1]
        )));
    }

    let skip_len = match hdr[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut len_b = [0u8; 1];
            stream.read_exact(&mut len_b).await?;
            len_b[0] as usize + 2
        }
        _ => return Err(io::Error::other("上游 SOCKS5 返回未知地址类型")),
    };
    let mut discard = vec![0u8; skip_len];
    stream.read_exact(&mut discard).await?;
    Ok(())
}

async fn handshake_socks4<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    target_host: &str,
    target_port: u16,
) -> io::Result<()> {
    let mut req = Vec::with_capacity(64);
    req.push(0x04);
    req.push(0x01);
    req.extend_from_slice(&target_port.to_be_bytes());
    if let Ok(IpAddr::V4(v4)) = target_host.parse::<IpAddr>() {
        req.extend_from_slice(&v4.octets());
        req.push(0x00);
    } else {
        req.extend_from_slice(&[0, 0, 0, 1, 0]);
        req.extend_from_slice(target_host.as_bytes());
        req.push(0x00);
    }
    stream.write_all(&req).await?;
    stream.flush().await?;

    let mut resp = [0u8; 8];
    stream.read_exact(&mut resp).await?;
    if resp[1] != 0x5A {
        return Err(io::Error::other(format!(
            "上游 SOCKS4 连接失败，状态码: 0x{:02X}",
            resp[1]
        )));
    }
    Ok(())
}

async fn handshake_http_connect<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    node: &ProxyNode,
    target_host: &str,
    target_port: u16,
) -> io::Result<()> {
    let clean = target_host.trim().trim_matches(|c| c == '[' || c == ']');
    let is_valid_ip = clean.parse::<IpAddr>().is_ok();
    if !is_valid_ip && !is_valid_hostname(clean) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("拒绝非法的上游 CONNECT 目标主机名: {target_host}"),
        ));
    }
    if target_port == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "目标端口超出合法范围",
        ));
    }

    let formatted_host = if UpstreamConnector::is_ipv6_literal(clean) {
        format!("[{clean}]")
    } else {
        clean.to_string()
    };

    let mut req = format!(
        "CONNECT {formatted_host}:{target_port} HTTP/1.1\r\nHost: {formatted_host}:{target_port}\r\nProxy-Connection: Keep-Alive\r\n"
    );
    if let Some(user) = node.username.as_deref().filter(|u| !u.is_empty()) {
        let token = BASE64.encode(format!("{user}:{}", node.password.as_deref().unwrap_or("")));
        req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    req.push_str("\r\n");

    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    let header_text = read_http_header(stream).await?;
    let status_line = header_text.lines().next().unwrap_or("").trim();
    let parts: Vec<&str> = status_line.split_whitespace().collect();
    let is_200 = parts.len() >= 2
        && parts[0].to_ascii_uppercase().starts_with("HTTP/")
        && parts[1] == "200";
    if !is_200 {
        return Err(io::Error::other(format!(
            "上游 HTTP CONNECT 代理拒绝请求: {status_line}"
        )));
    }
    Ok(())
}

async fn read_http_header<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<String> {
    let mut out = Vec::with_capacity(512);
    let mut b = [0u8; 1];
    let mut match_state = 0u8;
    while out.len() < 16384 {
        let n = stream.read(&mut b).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "上游代理响应中断",
            ));
        }
        out.push(b[0]);
        match_state = match (match_state, b[0]) {
            (0 | 2, b'\r') => match_state + 1,
            (1 | 3, b'\n') => match_state + 1,
            (_, b'\r') => 1,
            _ => 0,
        };
        if match_state == 4 {
            return Ok(String::from_utf8_lossy(&out).to_string());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "上游 HTTP 代理响应头超过 16KB 上限或缺少结束标记",
    ))
}

#[derive(Debug)]
struct NoCertificateVerification;

impl ServerCertVerifier for NoCertificateVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ECDSA_NISTP521_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

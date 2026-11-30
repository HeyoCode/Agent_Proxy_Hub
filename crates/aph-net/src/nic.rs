//! 物理网卡管理与内核 Socket 硬件接口直绑引擎（Windows / macOS 双端适配）。
//! 通过绑定真实物理网卡绕过 Clash / Mihomo / Surge / Tailscale 的 TUN 虚拟路由表。

use aph_core::NetworkAdapterInfo;
use socket2::{Domain, Protocol, Socket, TcpKeepalive, Type};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::Duration;

const KERNEL_SHIM_KEYWORDS: &[&str] = &[
    "wfp",
    "qos packet scheduler",
    "ndis capture",
    "lightweight filter",
    "native mac layer",
    "npcap packet driver",
    "wan miniport",
    "kernel debug",
    "ras async",
    "virtual switch extension",
];

const VIRTUAL_KEYWORDS: &[&str] = &[
    "wintun",
    "mihomo",
    "clash",
    "meta",
    "sing-box",
    "nekoray",
    "v2ray",
    "utun",
    "tun",
    "tap",
    "wireguard",
    "tailscale",
    "zerotier",
    "hamachi",
    "hyper-v",
    "vethernet",
    "vmware",
    "virtualbox",
    "vbox",
    "loopback",
    "teredo",
    "isatap",
    "npcap",
    "bridge",
    "awdl",
    "llw",
    "anpi",
];

struct NicState {
    cached_adapters: Vec<NetworkAdapterInfo>,
    locked_adapter: Option<NetworkAdapterInfo>,
    preferred_nic_id: Option<String>,
}

pub struct PhysicalNicManager {
    state: Mutex<NicState>,
}

impl PhysicalNicManager {
    pub fn new(preferred_nic_id: Option<&str>) -> Self {
        let mgr = Self {
            state: Mutex::new(NicState {
                cached_adapters: Vec::new(),
                locked_adapter: None,
                preferred_nic_id: preferred_nic_id.map(str::to_string),
            }),
        };
        mgr.refresh(preferred_nic_id);
        mgr
    }

    pub fn get_adapters(&self) -> Vec<NetworkAdapterInfo> {
        self.state
            .lock()
            .map(|g| g.cached_adapters.clone())
            .unwrap_or_default()
    }

    pub fn get_locked_adapter(&self) -> Option<NetworkAdapterInfo> {
        self.state
            .lock()
            .ok()
            .and_then(|g| g.locked_adapter.clone())
    }

    pub fn has_detected_clash_or_tunnel(&self) -> bool {
        self.get_adapters()
            .iter()
            .any(|a| a.is_virtual_or_tunnel && a.status == "Up")
    }

    /// 扫描本机所有网卡并自动排斥虚拟隧道接口，选中优先物理网卡
    pub fn refresh(&self, preferred_nic_id: Option<&str>) -> Vec<NetworkAdapterInfo> {
        let mut list = enumerate_platform_adapters();

        // 排序：已启用的物理有网关网卡优先，其次无网关物理网卡，最后排斥虚拟网卡
        list.sort_by_key(|a| {
            (
                if a.is_virtual_or_tunnel { 1 } else { 0 },
                if a.status == "Up" { 0 } else { 1 },
                if a.gateway_address.as_deref().is_none_or(str::is_empty) {
                    1
                } else {
                    0
                },
                a.interface_index,
            )
        });

        let pref_id = preferred_nic_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.state.lock().ok().and_then(|g| g.preferred_nic_id.clone()));

        let selected_id = pref_id
            .as_deref()
            .and_then(|pid| {
                list.iter()
                    .find(|a| a.id == pid && !a.is_virtual_or_tunnel && a.status == "Up")
                    .map(|a| a.id.clone())
            })
            .or_else(|| {
                list.iter()
                    .find(|a| {
                        !a.is_virtual_or_tunnel
                            && a.status == "Up"
                            && a.gateway_address.as_deref().is_some_and(|g| !g.is_empty())
                    })
                    .map(|a| a.id.clone())
            })
            .or_else(|| {
                list.iter()
                    .find(|a| !a.is_virtual_or_tunnel && a.status == "Up")
                    .map(|a| a.id.clone())
            });

        let mut locked = None;
        for item in &mut list {
            let is_sel = selected_id.as_deref().is_some_and(|sid| sid == item.id);
            item.is_selected = is_sel;
            if is_sel {
                locked = Some(item.clone());
            }
        }

        if let Ok(mut guard) = self.state.lock() {
            if let Some(p) = preferred_nic_id {
                guard.preferred_nic_id = if p.trim().is_empty() {
                    None
                } else {
                    Some(p.trim().to_string())
                };
            }
            guard.cached_adapters = list.clone();
            guard.locked_adapter = locked;
        }

        list
    }

    /// 创建并直绑物理网卡的 TCP Socket（避开虚拟隧道；目标为本机环回地址时豁免绑定以便集成测试）
    pub fn create_bound_tcp_socket(
        &self,
        is_ipv6: bool,
        target_ip_hint: Option<IpAddr>,
    ) -> io::Result<Socket> {
        let domain = if is_ipv6 { Domain::IPV6 } else { Domain::IPV4 };
        let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
        let _ = socket.set_nodelay(true);
        let _ = socket.set_nonblocking(true);

        // 配置 TCP KeepAlive（25s 空闲，10s 探测间隔）
        let keepalive = TcpKeepalive::new()
            .with_time(Duration::from_secs(25))
            .with_interval(Duration::from_secs(10));
        let _ = socket.set_tcp_keepalive(&keepalive);

        if target_ip_hint.is_some_and(|ip| ip.is_loopback()) {
            return Ok(socket);
        }

        self.bind_socket_to_physical_nic(&socket, is_ipv6, true)?;
        Ok(socket)
    }

    /// 创建并直绑物理网卡的异步 Tokio TcpStream（直接连接目标 SocketAddr）
    pub async fn connect_bound_tcp(&self, target: SocketAddr) -> io::Result<tokio::net::TcpStream> {
        let is_v6 = target.is_ipv6();
        let sock = self.create_bound_tcp_socket(is_v6, Some(target.ip()))?;
        let tokio_sock = tokio::net::TcpSocket::from_std_stream(sock.into());
        tokio_sock.connect(target).await
    }

    /// 创建直绑物理网卡的 UDP Socket（用于防污染直连 DNS 解析）
    pub fn create_bound_udp_socket(&self, is_ipv6: bool) -> io::Result<tokio::net::UdpSocket> {
        let domain = if is_ipv6 { Domain::IPV6 } else { Domain::IPV4 };
        let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_nonblocking(true)?;
        self.bind_socket_to_physical_nic(&socket, is_ipv6, true)?;

        // 确保 UDP socket 已绑定本地端口（若平台分支未提前 bind）
        if socket.local_addr().is_err() {
            let any_addr = if is_ipv6 {
                SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
            } else {
                SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
            };
            socket.bind(&any_addr.into())?;
        }

        let std_udp: std::net::UdpSocket = socket.into();
        tokio::net::UdpSocket::from_std(std_udp)
    }

    fn bind_socket_to_physical_nic(
        &self,
        socket: &Socket,
        is_ipv6: bool,
        allow_refresh_retry: bool,
    ) -> io::Result<()> {
        let mut nic = self.get_locked_adapter();
        if nic.is_none() && allow_refresh_retry {
            self.refresh(None);
            nic = self.get_locked_adapter();
        }
        let Some(nic) = nic else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "未检测到可锁定的物理出口网卡，已执行 Fail-Close 阻断以防流量落入系统默认路由/虚拟隧道",
            ));
        };

        let bind_res = apply_platform_nic_bind(socket, &nic, is_ipv6);
        match bind_res {
            Ok(()) => Ok(()),
            Err(err)
                if allow_refresh_retry
                    && err.kind() == io::ErrorKind::AddrNotAvailable =>
            {
                self.refresh(None);
                self.bind_socket_to_physical_nic(socket, is_ipv6, false)
            }
            Err(err) => Err(err),
        }
    }
}

fn classify_adapter(
    name: &str,
    description: &str,
    is_tunnel_type: bool,
    ipv4: Option<&str>,
) -> (bool, Option<String>) {
    let combined = format!("{name} {description}").to_lowercase();
    let is_virtual = VIRTUAL_KEYWORDS.iter().any(|k| combined.contains(k))
        || is_tunnel_type
        || ipv4.is_some_and(|ip| ip.starts_with("198.18."));

    let reason = if is_virtual {
        if combined.contains("clash")
            || combined.contains("mihomo")
            || combined.contains("wintun")
            || combined.contains("meta")
            || ipv4.is_some_and(|ip| ip.starts_with("198.18."))
        {
            Some("检测到代理虚拟隧道网卡 · 已自动排斥".to_string())
        } else {
            Some("虚拟/隧道适配器 · 已排斥".to_string())
        }
    } else {
        None
    };

    (is_virtual, reason)
}

fn is_kernel_shim(name: &str, description: &str) -> bool {
    let combined = format!("{name} {description}").to_lowercase();
    KERNEL_SHIM_KEYWORDS.iter().any(|k| combined.contains(k))
}

#[cfg(windows)]
fn apply_platform_nic_bind(
    socket: &Socket,
    nic: &NetworkAdapterInfo,
    is_ipv6: bool,
) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        setsockopt, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, IP_UNICAST_IF,
    };

    let raw = socket.as_raw_socket() as usize;

    if !is_ipv6 {
        if nic.interface_index <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("物理网卡「{}」缺少有效 IPv4 接口索引，已阻断未绑定的直出流量", nic.name),
            ));
        }
        if let Some(ip_str) = nic.ipv4_address.as_deref() {
            if let Ok(v4) = ip_str.parse::<Ipv4Addr>() {
                socket.bind(&SocketAddr::new(IpAddr::V4(v4), 0).into())?;
            }
        }
        // Windows IP_UNICAST_IF 要求网络字节序接口索引
        let net_order_idx: u32 = (nic.interface_index as u32).to_be();
        let rc = unsafe {
            setsockopt(
                raw,
                IPPROTO_IP as i32,
                IP_UNICAST_IF as i32,
                (&net_order_idx as *const u32).cast::<u8>(),
                std::mem::size_of::<u32>() as i32,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
    } else {
        if nic.ipv6_interface_index <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("物理网卡「{}」缺少有效 IPv6 接口索引，已阻断未绑定的 IPv6 流量", nic.name),
            ));
        }
        if let Some(ip6_str) = nic.ipv6_address.as_deref() {
            if let Ok(v6) = ip6_str.parse::<Ipv6Addr>() {
                socket.bind(&SocketAddr::new(IpAddr::V6(v6), 0).into())?;
            }
        }
        // Windows IPV6_UNICAST_IF 要求主机字节序接口索引
        let host_order_idx: u32 = nic.ipv6_interface_index as u32;
        let rc = unsafe {
            setsockopt(
                raw,
                IPPROTO_IPV6 as i32,
                IPV6_UNICAST_IF as i32,
                (&host_order_idx as *const u32).cast::<u8>(),
                std::mem::size_of::<u32>() as i32,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
    }

    Ok(())
}

#[cfg(target_os = "macos")]
fn apply_platform_nic_bind(
    socket: &Socket,
    nic: &NetworkAdapterInfo,
    is_ipv6: bool,
) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    const IP_BOUND_IF: libc::c_int = 25;
    const IPV6_BOUND_IF: libc::c_int = 125;

    let fd = socket.as_raw_fd();
    let (level, opt, idx) = if !is_ipv6 {
        if nic.interface_index <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("物理网卡「{}」缺少有效 IPv4 接口索引", nic.name),
            ));
        }
        (libc::IPPROTO_IP, IP_BOUND_IF, nic.interface_index as u32)
    } else {
        if nic.ipv6_interface_index <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("物理网卡「{}」缺少有效 IPv6 接口索引", nic.name),
            ));
        }
        (
            libc::IPPROTO_IPV6,
            IPV6_BOUND_IF,
            nic.ipv6_interface_index as u32,
        )
    };

    let rc = unsafe {
        libc::setsockopt(
            fd,
            level,
            opt,
            (&idx as *const u32).cast::<libc::c_void>(),
            std::mem::size_of::<u32>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn apply_platform_nic_bind(
    socket: &Socket,
    nic: &NetworkAdapterInfo,
    _is_ipv6: bool,
) -> io::Result<()> {
    socket.bind_device(Some(nic.name.as_bytes()))
}

#[cfg(windows)]
fn enumerate_platform_adapters() -> Vec<NetworkAdapterInfo> {
    use std::ffi::CStr;
    use std::ptr;
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
        GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK,
        IF_TYPE_TUNNEL, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
    };

    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;

    let mut size: u32 = 32768;
    let mut buf: Vec<u8> = vec![0u8; size as usize];

    for _ in 0..3 {
        let rc = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC as u32,
                flags,
                ptr::null_mut(),
                buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                &mut size,
            )
        };
        if rc == NO_ERROR {
            break;
        }
        if rc == ERROR_BUFFER_OVERFLOW {
            buf.resize(size as usize, 0);
            continue;
        }
        return Vec::new();
    }

    let mut results = Vec::new();
    let mut current = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();

    while !current.is_null() {
        let adapter = unsafe { &*current };
        current = adapter.Next;

        if adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
            continue;
        }

        let id = if !adapter.AdapterName.is_null() {
            unsafe { CStr::from_ptr(adapter.AdapterName.cast()) }
                .to_string_lossy()
                .to_string()
        } else {
            format!("if-{}", adapter.Ipv6IfIndex)
        };

        let name = read_pwstr(adapter.FriendlyName);
        let desc = {
            let d = read_pwstr(adapter.Description);
            if d.is_empty() { name.clone() } else { d }
        };

        if is_kernel_shim(&name, &desc) {
            continue;
        }

        let if_index = unsafe { adapter.Anonymous1.Anonymous.IfIndex } as i32;
        let if_index6 = adapter.Ipv6IfIndex as i32;

        // 遍历单播地址
        let mut ipv4: Option<String> = None;
        let mut ipv6: Option<String> = None;
        let mut ua = adapter.FirstUnicastAddress;
        while !ua.is_null() {
            let u = unsafe { &*ua };
            ua = u.Next;
            let sa = u.Address.lpSockaddr;
            if sa.is_null() {
                continue;
            }
            let family = unsafe { (*sa).sa_family };
            if family == AF_INET && ipv4.is_none() {
                let sin = unsafe { &*sa.cast::<SOCKADDR_IN>() };
                let addr = Ipv4Addr::from(u32::from_be(unsafe { sin.sin_addr.S_un.S_addr }));
                if !addr.is_loopback() {
                    ipv4 = Some(addr.to_string());
                }
            } else if family == AF_INET6 && ipv6.is_none() {
                let sin6 = unsafe { &*sa.cast::<SOCKADDR_IN6>() };
                let bytes = unsafe { sin6.sin6_addr.u.Byte };
                let addr = Ipv6Addr::from(bytes);
                if !addr.is_loopback() && !addr.is_unicast_link_local() {
                    ipv6 = Some(addr.to_string());
                }
            }
        }

        if if_index <= 0 && if_index6 <= 0 && ipv4.is_none() && ipv6.is_none() {
            continue;
        }

        // 遍历默认网关（仅 IPv4）
        let mut gateway: Option<String> = None;
        let mut gw = adapter.FirstGatewayAddress;
        while !gw.is_null() {
            let g = unsafe { &*gw };
            gw = g.Next;
            let sa = g.Address.lpSockaddr;
            if sa.is_null() {
                continue;
            }
            if unsafe { (*sa).sa_family } == AF_INET {
                let sin = unsafe { &*sa.cast::<SOCKADDR_IN>() };
                let addr = Ipv4Addr::from(u32::from_be(unsafe { sin.sin_addr.S_un.S_addr }));
                if !addr.is_unspecified() {
                    gateway = Some(addr.to_string());
                    break;
                }
            }
        }

        let is_tunnel = adapter.IfType == IF_TYPE_TUNNEL;
        let (is_virtual, reason) = classify_adapter(&name, &desc, is_tunnel, ipv4.as_deref());
        let status = if adapter.OperStatus == IfOperStatusUp {
            "Up"
        } else {
            "Down"
        };

        results.push(NetworkAdapterInfo {
            id,
            name,
            description: desc,
            interface_index: if_index,
            ipv4_address: ipv4,
            ipv6_interface_index: if_index6,
            ipv6_address: ipv6,
            gateway_address: gateway,
            status: status.to_string(),
            is_virtual_or_tunnel: is_virtual,
            exclusion_reason: reason,
            is_selected: false,
        });
    }

    results
}

#[cfg(windows)]
fn read_pwstr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.add(len) != 0 && len < 1024 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(unix)]
fn enumerate_platform_adapters() -> Vec<NetworkAdapterInfo> {
    use std::collections::HashMap;
    use std::ffi::CStr;

    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut addrs) } != 0 || addrs.is_null() {
        return Vec::new();
    }

    let mut map: HashMap<String, NetworkAdapterInfo> = HashMap::new();
    let mut cur = addrs;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_name.is_null() {
            continue;
        }
        let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .to_string();
        if (ifa.ifa_flags as i32 & libc::IFF_LOOPBACK) != 0 {
            continue;
        }
        if is_kernel_shim(&name, &name) {
            continue;
        }

        let idx = unsafe { libc::if_nametoindex(ifa.ifa_name) } as i32;
        let is_up = (ifa.ifa_flags as i32 & libc::IFF_UP) != 0
            && (ifa.ifa_flags as i32 & libc::IFF_RUNNING) != 0;

        let entry = map.entry(name.clone()).or_insert_with(|| NetworkAdapterInfo {
            id: name.clone(),
            name: name.clone(),
            description: name.clone(),
            interface_index: idx,
            ipv6_interface_index: idx,
            status: if is_up { "Up" } else { "Down" }.to_string(),
            ..NetworkAdapterInfo::default()
        });

        if !ifa.ifa_addr.is_null() {
            let family = unsafe { (*ifa.ifa_addr).sa_family } as i32;
            if family == libc::AF_INET && entry.ipv4_address.is_none() {
                let sin = unsafe { &*ifa.ifa_addr.cast::<libc::sockaddr_in>() };
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                if !ip.is_loopback() {
                    entry.ipv4_address = Some(ip.to_string());
                }
            } else if family == libc::AF_INET6 && entry.ipv6_address.is_none() {
                let sin6 = unsafe { &*ifa.ifa_addr.cast::<libc::sockaddr_in6>() };
                let ip6 = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                if !ip6.is_loopback() && !ip6.is_unicast_link_local() {
                    entry.ipv6_address = Some(ip6.to_string());
                }
            }
        }
    }

    unsafe { libc::freeifaddrs(addrs) };

    map.into_values()
        .filter(|a| a.interface_index > 0 || a.ipv4_address.is_some() || a.ipv6_address.is_some())
        .map(|mut a| {
            let (is_virt, reason) =
                classify_adapter(&a.name, &a.description, false, a.ipv4_address.as_deref());
            a.is_virtual_or_tunnel = is_virt;
            a.exclusion_reason = reason;
            // Unix 下有 IPv4 且为物理接口时先标占位网关以优先选中
            if !is_virt && a.ipv4_address.is_some() && a.status == "Up" {
                a.gateway_address = Some("auto".to_string());
            }
            a
        })
        .collect()
}

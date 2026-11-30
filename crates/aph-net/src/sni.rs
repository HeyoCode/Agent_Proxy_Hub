//! TLS ClientHello SNI 域名无损嗅探器与 Clash Fake-IP (198.18.0.0/15) 识别工具。

use std::net::IpAddr;

/// 判断目标主机是否为 Clash / Surge 常用的 RFC2544 Fake-IP 段 (198.18.0.0/15)
pub fn is_fake_ip(host: &str) -> bool {
    let Ok(IpAddr::V4(v4)) = host.trim().parse::<IpAddr>() else {
        return false;
    };
    let octets = v4.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

/// 尝试从 TLS ClientHello 首包中提取 SNI 主机名（不消耗也不修改原始字节流）
pub fn try_extract_sni(data: &[u8]) -> Option<String> {
    if data.len() < 43 {
        return None;
    }
    // TLS Record Header: ContentType = 0x16 (Handshake)
    if data[0] != 0x16 {
        return None;
    }
    // Handshake Header starts at offset 5: HandshakeType = 0x01 (ClientHello)
    if data[5] != 0x01 {
        return None;
    }

    let mut pos: usize = 5 + 4 + 2 + 32; // Record(5) + HandshakeHdr(4) + Version(2) + Random(32)
    if pos >= data.len() {
        return None;
    }

    // Session ID
    let session_id_len = data[pos] as usize;
    pos = pos.checked_add(1 + session_id_len)?;
    if pos + 2 > data.len() {
        return None;
    }

    // Cipher Suites
    let cipher_suites_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
    pos = pos.checked_add(2 + cipher_suites_len)?;
    if pos + 1 > data.len() {
        return None;
    }

    // Compression Methods
    let comp_len = data[pos] as usize;
    pos = pos.checked_add(1 + comp_len)?;
    if pos + 2 > data.len() {
        return None;
    }

    // Extensions
    let ext_total_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
    pos += 2;
    let ext_end = data.len().min(pos.saturating_add(ext_total_len));

    while pos + 4 <= ext_end {
        let ext_type = u16::from_be_bytes([data[pos], data[pos + 1]]);
        let ext_len = u16::from_be_bytes([data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        if pos + ext_len > ext_end {
            break;
        }

        if ext_type == 0x0000 && ext_len >= 5 {
            let list_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            let mut sni_pos = pos + 2;
            let sni_end = (pos + ext_len).min(sni_pos.saturating_add(list_len));

            while sni_pos + 3 <= sni_end {
                let name_type = data[sni_pos];
                let name_len = u16::from_be_bytes([data[sni_pos + 1], data[sni_pos + 2]]) as usize;
                sni_pos += 3;
                if sni_pos + name_len > sni_end {
                    break;
                }
                if name_type == 0x00 && name_len > 0 && name_len <= 255 {
                    let candidate = std::str::from_utf8(&data[sni_pos..sni_pos + name_len]).ok()?;
                    if is_valid_hostname(candidate) {
                        return Some(candidate.to_string());
                    }
                    return None;
                }
                sni_pos += name_len;
            }
        }

        pos += ext_len;
    }

    None
}

/// 校验 SNI / 目标主机名仅包含合法 ASCII 主机字符，彻底阻断 CRLF / 控制字符 / 空白注入
pub fn is_valid_hostname(host: &str) -> bool {
    if host.trim().is_empty() || host.len() > 255 {
        return false;
    }
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

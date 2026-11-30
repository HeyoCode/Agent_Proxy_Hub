//! 原生加密代理协议实现：
//! - Trojan (FIPS 180-4 SHA-224 + 标准请求头编码)
//! - Shadowsocks AEAD (SIP004: aes-256-gcm / aes-128-gcm / chacha20-ietf-poly1305)
//! 全敏感密钥使用 `zeroize::Zeroizing` 自动清零内存。

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes128Gcm, Aes256Gcm};
use chacha20poly1305::ChaCha20Poly1305;
use hkdf::Hkdf;
use md5::{Digest as Md5Digest, Md5};
use rand::RngCore;
use sha1::Sha1;
use sha2::Sha224;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use zeroize::{Zeroize, Zeroizing};

const TAG_SIZE: usize = 16;
const NONCE_SIZE: usize = 12;
const MAX_PAYLOAD_CHUNK: usize = 0x3FFF; // 16383 bytes per SIP004
const HKDF_INFO: &[u8] = b"ss-subkey";

/// 标准 FIPS 180-4 SHA-224 计算（返回 56 位小写十六进制字符串，用于 Trojan 协议密码哈希）
pub fn compute_sha224_hex(input: &str) -> String {
    let digest = Sha224::digest(input.as_bytes());
    hex::encode(digest)
}

/// 编码 SOCKS5 标准目标地址头：[ATYP][ADDR][PORT_BE]（Trojan 与 Shadowsocks 共用）
pub fn encode_socks_address(target_host: &str, target_port: u16) -> io::Result<Vec<u8>> {
    let clean = target_host.trim().trim_matches(|c| c == '[' || c == ']');
    let mut out = Vec::with_capacity(64);
    if let Ok(ip) = clean.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                out.push(0x01);
                out.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                out.push(0x04);
                out.extend_from_slice(&v6.octets());
            }
        }
    } else {
        let host_bytes = clean.as_bytes();
        if host_bytes.is_empty() || host_bytes.len() > 255 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "目标域名长度无效（需在 1..=255 字节之间）",
            ));
        }
        out.push(0x03);
        out.push(host_bytes.len() as u8);
        out.extend_from_slice(host_bytes);
    }
    out.extend_from_slice(&target_port.to_be_bytes());
    Ok(out)
}

/// 构造标准 Trojan CONNECT 请求首包：[SHA224(pass)]\r\n[0x01][ATYP][ADDR][PORT]\r\n
pub fn build_trojan_connect_header(
    password: &str,
    target_host: &str,
    target_port: u16,
) -> io::Result<Vec<u8>> {
    let hash = compute_sha224_hex(password);
    let addr = encode_socks_address(target_host, target_port)?;
    let mut header = Vec::with_capacity(hash.len() + 2 + 1 + addr.len() + 2);
    header.extend_from_slice(hash.as_bytes());
    header.extend_from_slice(b"\r\n");
    header.push(0x01); // CMD = CONNECT
    header.extend_from_slice(&addr);
    header.extend_from_slice(b"\r\n");
    Ok(header)
}

/// Shadowsocks OpenSSL EVP_BytesToKey (MD5) 主密钥派生
pub fn evp_bytes_to_key(password: &str, key_len: usize) -> Zeroizing<Vec<u8>> {
    let pass_bytes = password.as_bytes();
    let mut result = Zeroizing::new(vec![0u8; key_len]);
    let mut prev: Vec<u8> = Vec::new();
    let mut offset = 0usize;

    while offset < key_len {
        let mut hasher = Md5::new();
        hasher.update(&prev);
        hasher.update(pass_bytes);
        prev = hasher.finalize().to_vec();
        let copy = prev.len().min(key_len - offset);
        result[offset..offset + copy].copy_from_slice(&prev[..copy]);
        offset += copy;
    }
    prev.zeroize();
    result
}

#[derive(Clone, Copy)]
enum CipherKind {
    Aes256Gcm,
    Aes128Gcm,
    ChaCha20Poly1305,
}

enum AeadCipher {
    Aes256(Box<Aes256Gcm>),
    Aes128(Box<Aes128Gcm>),
    ChaCha20(Box<ChaCha20Poly1305>),
}

impl AeadCipher {
    fn new(kind: CipherKind, subkey: &[u8]) -> io::Result<Self> {
        match kind {
            CipherKind::Aes256Gcm => Aes256Gcm::new_from_slice(subkey)
                .map(|c| Self::Aes256(Box::new(c)))
                .map_err(|e| io::Error::other(format!("Aes256Gcm 密钥无效: {e}"))),
            CipherKind::Aes128Gcm => Aes128Gcm::new_from_slice(subkey)
                .map(|c| Self::Aes128(Box::new(c)))
                .map_err(|e| io::Error::other(format!("Aes128Gcm 密钥无效: {e}"))),
            CipherKind::ChaCha20Poly1305 => ChaCha20Poly1305::new_from_slice(subkey)
                .map(|c| Self::ChaCha20(Box::new(c)))
                .map_err(|e| io::Error::other(format!("ChaCha20Poly1305 密钥无效: {e}"))),
        }
    }

    fn encrypt_detached(&self, nonce: &[u8; NONCE_SIZE], buf: &mut [u8]) -> io::Result<[u8; TAG_SIZE]> {
        let tag_bytes = match self {
            Self::Aes256(c) => c
                .encrypt_in_place_detached(nonce.into(), b"", buf)
                .map_err(|_| io::Error::other("AEAD 加密失败"))?,
            Self::Aes128(c) => c
                .encrypt_in_place_detached(nonce.into(), b"", buf)
                .map_err(|_| io::Error::other("AEAD 加密失败"))?,
            Self::ChaCha20(c) => c
                .encrypt_in_place_detached(nonce.into(), b"", buf)
                .map_err(|_| io::Error::other("AEAD 加密失败"))?,
        };
        let mut tag = [0u8; TAG_SIZE];
        tag.copy_from_slice(tag_bytes.as_slice());
        Ok(tag)
    }

    fn decrypt_detached(
        &self,
        nonce: &[u8; NONCE_SIZE],
        buf: &mut [u8],
        tag: &[u8],
    ) -> io::Result<()> {
        match self {
            Self::Aes256(c) => c
                .decrypt_in_place_detached(nonce.into(), b"", buf, tag.into())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Shadowsocks AEAD 解密认证失败")),
            Self::Aes128(c) => c
                .decrypt_in_place_detached(nonce.into(), b"", buf, tag.into())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Shadowsocks AEAD 解密认证失败")),
            Self::ChaCha20(c) => c
                .decrypt_in_place_detached(nonce.into(), b"", buf, tag.into())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Shadowsocks AEAD 解密认证失败")),
        }
    }
}

fn derive_subkey(master_key: &[u8], salt: &[u8], key_size: usize) -> io::Result<Zeroizing<Vec<u8>>> {
    let hk = Hkdf::<Sha1>::new(Some(salt), master_key);
    let mut okm = Zeroizing::new(vec![0u8; key_size]);
    hk.expand(HKDF_INFO, &mut okm)
        .map_err(|_| io::Error::other("HKDF-SHA1 派生子密钥失败"))?;
    Ok(okm)
}

fn increment_nonce(nonce: &mut [u8; NONCE_SIZE]) {
    for b in nonce.iter_mut() {
        *b = b.wrapping_add(1);
        if *b != 0 {
            break;
        }
    }
}

enum ReadState {
    NeedSalt {
        buf: Vec<u8>,
        filled: usize,
    },
    NeedLen {
        buf: [u8; 2 + TAG_SIZE],
        filled: usize,
    },
    NeedPayload {
        buf: Vec<u8>,
        filled: usize,
        payload_len: usize,
    },
    ReadyPlain {
        plain: Zeroizing<Vec<u8>>,
        offset: usize,
    },
}

/// Shadowsocks AEAD 全双工异步加密流（实现 tokio AsyncRead + AsyncWrite）
pub struct ShadowsocksAeadStream<S> {
    inner: S,
    kind: CipherKind,
    key_size: usize,
    salt_size: usize,
    master_key: Zeroizing<Vec<u8>>,

    // 写状态
    write_cipher: Option<AeadCipher>,
    write_nonce: [u8; NONCE_SIZE],
    write_buf: Vec<u8>,
    write_pos: usize,

    // 读状态
    read_cipher: Option<AeadCipher>,
    read_nonce: [u8; NONCE_SIZE],
    read_state: ReadState,
}

impl<S: Unpin> Unpin for ShadowsocksAeadStream<S> {}

impl<S> ShadowsocksAeadStream<S> {
    pub fn new(inner: S, method: &str, password: &str) -> io::Result<Self> {
        let m = method.trim().to_lowercase();
        let (kind, key_size, salt_size) = match m.as_str() {
            "aes-256-gcm" => (CipherKind::Aes256Gcm, 32, 32),
            "aes-128-gcm" => (CipherKind::Aes128Gcm, 16, 16),
            "chacha20-ietf-poly1305" | "chacha20-poly1305" => (CipherKind::ChaCha20Poly1305, 32, 32),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("Shadowsocks 原生引擎暂不支持加密算法 '{method}'（支持 aes-256-gcm / aes-128-gcm / chacha20-ietf-poly1305）"),
                ))
            }
        };
        let master_key = evp_bytes_to_key(password, key_size);
        Ok(Self {
            inner,
            kind,
            key_size,
            salt_size,
            master_key,
            write_cipher: None,
            write_nonce: [0u8; NONCE_SIZE],
            write_buf: Vec::new(),
            write_pos: 0,
            read_cipher: None,
            read_nonce: [0u8; NONCE_SIZE],
            read_state: ReadState::NeedSalt {
                buf: vec![0u8; salt_size],
                filled: 0,
            },
        })
    }

    fn flush_write_buf(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>>
    where
        S: AsyncWrite + Unpin,
    {
        while self.write_pos < self.write_buf.len() {
            match Pin::new(&mut self.inner).poll_write(cx, &self.write_buf[self.write_pos..]) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "Shadowsocks 底层流写入 0 字节",
                    )))
                }
                Poll::Ready(Ok(n)) => self.write_pos += n,
            }
        }
        self.write_buf.clear();
        self.write_pos = 0;
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for ShadowsocksAeadStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }

        // 先把上次尚未写完的密文块刷完
        if !this.write_buf.is_empty() {
            match this.flush_write_buf(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
        }

        // 首次写入：生成随机 salt 并派生写子密钥
        if this.write_cipher.is_none() {
            let mut salt = vec![0u8; this.salt_size];
            rand::thread_rng().fill_bytes(&mut salt);
            let subkey = derive_subkey(&this.master_key, &salt, this.key_size)?;
            this.write_cipher = Some(AeadCipher::new(this.kind, &subkey)?);
            this.write_buf.extend_from_slice(&salt);
        }

        let take = buf.len().min(MAX_PAYLOAD_CHUNK);
        let cipher = this.write_cipher.as_ref().unwrap();

        let mut len_bytes = (take as u16).to_be_bytes();
        let len_tag = cipher.encrypt_detached(&this.write_nonce, &mut len_bytes)?;
        increment_nonce(&mut this.write_nonce);

        let mut payload = buf[..take].to_vec();
        let payload_tag = cipher.encrypt_detached(&this.write_nonce, &mut payload)?;
        increment_nonce(&mut this.write_nonce);

        this.write_buf.extend_from_slice(&len_bytes);
        this.write_buf.extend_from_slice(&len_tag);
        this.write_buf.extend_from_slice(&payload);
        this.write_buf.extend_from_slice(&payload_tag);

        // 尽力立刻发出，未发完也已完整入队，返回已消费的明文字节数
        match this.flush_write_buf(cx) {
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending | Poll::Ready(Ok(())) => Poll::Ready(Ok(take)),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match this.flush_write_buf(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {}
        }
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match this.flush_write_buf(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {}
        }
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for ShadowsocksAeadStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }

        loop {
            match &mut this.read_state {
                ReadState::ReadyPlain { plain, offset } => {
                    let avail = plain.len() - *offset;
                    let take = avail.min(out.remaining());
                    out.put_slice(&plain[*offset..*offset + take]);
                    *offset += take;
                    if *offset >= plain.len() {
                        this.read_state = ReadState::NeedLen {
                            buf: [0u8; 2 + TAG_SIZE],
                            filled: 0,
                        };
                    }
                    return Poll::Ready(Ok(()));
                }
                ReadState::NeedSalt { buf, filled } => {
                    while *filled < buf.len() {
                        let mut rb = ReadBuf::new(&mut buf[*filled..]);
                        match Pin::new(&mut this.inner).poll_read(cx, &mut rb) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(())) => {
                                let n = rb.filled().len();
                                if n == 0 {
                                    return if *filled == 0 {
                                        Poll::Ready(Ok(()))
                                    } else {
                                        Poll::Ready(Err(io::Error::new(
                                            io::ErrorKind::UnexpectedEof,
                                            "Shadowsocks AEAD 握手 Salt 被截断",
                                        )))
                                    };
                                }
                                *filled += n;
                            }
                        }
                    }
                    let subkey = derive_subkey(&this.master_key, buf, this.key_size)?;
                    this.read_cipher = Some(AeadCipher::new(this.kind, &subkey)?);
                    this.read_state = ReadState::NeedLen {
                        buf: [0u8; 2 + TAG_SIZE],
                        filled: 0,
                    };
                }
                ReadState::NeedLen { buf, filled } => {
                    while *filled < buf.len() {
                        let mut rb = ReadBuf::new(&mut buf[*filled..]);
                        match Pin::new(&mut this.inner).poll_read(cx, &mut rb) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(())) => {
                                let n = rb.filled().len();
                                if n == 0 {
                                    return if *filled == 0 {
                                        Poll::Ready(Ok(()))
                                    } else {
                                        Poll::Ready(Err(io::Error::new(
                                            io::ErrorKind::UnexpectedEof,
                                            "Shadowsocks AEAD 长度帧被截断",
                                        )))
                                    };
                                }
                                *filled += n;
                            }
                        }
                    }
                    let cipher = this.read_cipher.as_ref().unwrap();
                    let mut len_plain = [buf[0], buf[1]];
                    cipher.decrypt_detached(&this.read_nonce, &mut len_plain, &buf[2..])?;
                    increment_nonce(&mut this.read_nonce);
                    let payload_len = (u16::from_be_bytes(len_plain) & 0x3FFF) as usize;
                    if payload_len == 0 {
                        return Poll::Ready(Ok(()));
                    }
                    this.read_state = ReadState::NeedPayload {
                        buf: vec![0u8; payload_len + TAG_SIZE],
                        filled: 0,
                        payload_len,
                    };
                }
                ReadState::NeedPayload {
                    buf,
                    filled,
                    payload_len,
                } => {
                    while *filled < buf.len() {
                        let mut rb = ReadBuf::new(&mut buf[*filled..]);
                        match Pin::new(&mut this.inner).poll_read(cx, &mut rb) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(())) => {
                                let n = rb.filled().len();
                                if n == 0 {
                                    return Poll::Ready(Err(io::Error::new(
                                        io::ErrorKind::UnexpectedEof,
                                        "Shadowsocks AEAD 密文载荷在传输中途被截断",
                                    )));
                                }
                                *filled += n;
                            }
                        }
                    }
                    let plen = *payload_len;
                    let cipher = this.read_cipher.as_ref().unwrap();
                    let (ct_part, tag_part) = buf.split_at_mut(plen);
                    cipher.decrypt_detached(&this.read_nonce, ct_part, tag_part)?;
                    increment_nonce(&mut this.read_nonce);
                    let plain = Zeroizing::new(ct_part.to_vec());
                    buf.zeroize();
                    this.read_state = ReadState::ReadyPlain { plain, offset: 0 };
                }
            }
        }
    }
}

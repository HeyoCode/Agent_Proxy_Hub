//! 跨平台 AES-256-GCM 本地凭据保险库（与 .NET v0.8.x `.vault.key` 与 `enc:v1:` 格式 100% 二进制兼容）。
//!
//! - Windows: `.vault.key` 采用 `"DPV1"` 4 字节魔数 + `CryptProtectData` (CurrentUser, `"AgentProxyHubVault"`, `CRYPTPROTECT_UI_FORBIDDEN`)
//! - Unix/macOS: `.vault.key` 以原子 `0600` 权限保存 32 字节主密钥
//! - 密文格式: `enc:v1:<base64(nonce12 || tag16 || ciphertext)>`

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::Utc;
use rand::RngCore;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;
use thiserror::Error;
use zeroize::Zeroizing;

use crate::logger::HubEventLogger;

pub const CIPHER_PREFIX: &str = "enc:v1:";
const KEY_SIZE: usize = 32;
const NONCE_SIZE: usize = 12;
const TAG_SIZE: usize = 16;
const DPAPI_MAGIC: &[u8; 4] = b"DPV1";

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("凭据保险库 I/O 错误: {0}")]
    Io(#[from] io::Error),
    #[error("凭据加密/解封失败: {0}")]
    Crypto(String),
}

pub struct CredentialVault {
    key_path: PathBuf,
    cached_key: Mutex<Option<Zeroizing<[u8; KEY_SIZE]>>>,
}

impl CredentialVault {
    pub fn new(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(directory, fs::Permissions::from_mode(0o700));
        }
        Ok(Self {
            key_path: directory.join(".vault.key"),
            cached_key: Mutex::new(None),
        })
    }

    pub fn key_path(&self) -> &Path {
        &self.key_path
    }

    pub fn is_encrypted(value: &str) -> bool {
        value.starts_with(CIPHER_PREFIX)
    }

    /// 加密明文为 `enc:v1:<base64(nonce12 || tag16 || ciphertext)>`
    pub fn protect(&self, plain: &str) -> Result<String, VaultError> {
        if plain.is_empty() || Self::is_encrypted(plain) {
            return Ok(plain.to_string());
        }

        let key = self.get_or_create_master_key()?;
        let cipher = Aes256Gcm::new_from_slice(&*key)
            .map_err(|e| VaultError::Crypto(format!("初始化 AES-256-GCM 失败: {e}")))?;

        let mut nonce_bytes = [0u8; NONCE_SIZE];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);

        // aes-gcm crate 返回 ciphertext || tag16；重排为与 .NET 一致的 nonce12 || tag16 || ciphertext
        let ct_with_tag = cipher
            .encrypt(nonce, plain.as_bytes())
            .map_err(|e| VaultError::Crypto(format!("AES-256-GCM 加密失败: {e}")))?;
        if ct_with_tag.len() < TAG_SIZE {
            return Err(VaultError::Crypto("加密输出长度异常".to_string()));
        }
        let ct_len = ct_with_tag.len() - TAG_SIZE;
        let (ciphertext, tag) = ct_with_tag.split_at(ct_len);

        let mut combined = Vec::with_capacity(NONCE_SIZE + TAG_SIZE + ct_len);
        combined.extend_from_slice(&nonce_bytes);
        combined.extend_from_slice(tag);
        combined.extend_from_slice(ciphertext);

        Ok(format!("{CIPHER_PREFIX}{}", BASE64.encode(&combined)))
    }

    /// 解密 `enc:v1:...`；若非密文原样返回；若解密失败则安全降级为空串（与 .NET 行为一致）
    pub fn unprotect(&self, value: &str) -> String {
        if value.is_empty() {
            return String::new();
        }
        if !Self::is_encrypted(value) {
            return value.to_string();
        }

        let b64 = &value[CIPHER_PREFIX.len()..];
        let Ok(combined) = BASE64.decode(b64) else {
            return String::new();
        };
        if combined.len() < NONCE_SIZE + TAG_SIZE {
            return String::new();
        }

        // 只读解密绝不创建或覆盖已有 .vault.key
        let Some(key) = self.try_get_existing_master_key() else {
            return String::new();
        };

        let nonce = Nonce::from_slice(&combined[..NONCE_SIZE]);
        let tag = &combined[NONCE_SIZE..NONCE_SIZE + TAG_SIZE];
        let ciphertext = &combined[NONCE_SIZE + TAG_SIZE..];

        // aes-gcm crate 要求输入 ciphertext || tag16
        let mut ct_with_tag = Vec::with_capacity(ciphertext.len() + TAG_SIZE);
        ct_with_tag.extend_from_slice(ciphertext);
        ct_with_tag.extend_from_slice(tag);

        let Ok(cipher) = Aes256Gcm::new_from_slice(&*key) else {
            return String::new();
        };
        let Ok(plain) = cipher.decrypt(nonce, ct_with_tag.as_slice()) else {
            return String::new();
        };
        String::from_utf8(plain).unwrap_or_default()
    }

    fn try_get_existing_master_key(&self) -> Option<Zeroizing<[u8; KEY_SIZE]>> {
        let mut guard = self.cached_key.lock().ok()?;
        if let Some(ref k) = *guard {
            return Some(Zeroizing::new(**k));
        }
        if !self.key_path.exists() {
            return None;
        }
        let raw = self.try_read_key_with_retry().ok()?;
        if raw.is_empty() {
            return None;
        }
        let unwrapped = unwrap_key_bytes(&raw)?;
        *guard = Some(Zeroizing::new(*unwrapped));
        Some(unwrapped)
    }

    fn get_or_create_master_key(&self) -> Result<Zeroizing<[u8; KEY_SIZE]>, VaultError> {
        let mut guard = self
            .cached_key
            .lock()
            .map_err(|_| VaultError::Crypto("主密钥锁中毒".to_string()))?;
        if let Some(ref k) = *guard {
            return Ok(Zeroizing::new(**k));
        }

        if self.key_path.exists() {
            let raw = self.try_read_key_with_retry().map_err(|e| {
                VaultError::Io(io::Error::new(
                    e.kind(),
                    format!(
                        "无法读取已有凭据主密钥 {}，已中止覆盖以保护历史密文: {e}",
                        self.key_path.display()
                    ),
                ))
            })?;

            if !raw.is_empty() {
                if let Some(unwrapped) = unwrap_key_bytes(&raw) {
                    *guard = Some(Zeroizing::new(*unwrapped));
                    return Ok(unwrapped);
                }

                // 若为合法 DPV1 魔数的 DPAPI 密文且无法解封：重试一次仍失败则严禁静默轮换覆盖
                if is_dpapi_blob(&raw) {
                    thread::sleep(Duration::from_millis(60));
                    if let Some(unwrapped) = unwrap_key_bytes(&raw) {
                        *guard = Some(Zeroizing::new(*unwrapped));
                        return Ok(unwrapped);
                    }
                    return Err(VaultError::Crypto(format!(
                        "无法通过 DPAPI 解封已有主密钥 {}，已拒绝自动轮换以保护历史密文。如确认跨机重置，请手动备份并移除该密钥文件。",
                        self.key_path.display()
                    )));
                }

                // 明确损坏的非 DPAPI 字节流：先留存损坏备份再轮换
                let backup_name = format!(
                    "{}.corrupt-{}.bak",
                    self.key_path.display(),
                    Utc::now().format("%Y%m%d%H%M%S")
                );
                if fs::copy(&self.key_path, &backup_name).is_ok() {
                    let short_name = Path::new(&backup_name)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("vault.key.bak");
                    HubEventLogger::default_logger().warn(
                        "GUARD",
                        format!("检测到凭据主密钥损坏，已安全备份至 {short_name} 后重新生成新密钥。"),
                    );
                }
            }
        }

        let mut key = Zeroizing::new([0u8; KEY_SIZE]);
        rand::thread_rng().fill_bytes(&mut *key);
        let to_store = wrap_key_bytes(&*key)?;
        let tmp_path = PathBuf::from(format!("{}.tmp", self.key_path.display()));
        write_private_bytes_atomic(&tmp_path, &self.key_path, &to_store)?;

        *guard = Some(Zeroizing::new(*key));
        Ok(key)
    }

    fn try_read_key_with_retry(&self) -> io::Result<Vec<u8>> {
        let delays_ms = [30u64, 80, 150];
        let mut last_err = None;
        for attempt in 0..=delays_ms.len() {
            match fs::read(&self.key_path) {
                Ok(bytes) => return Ok(bytes),
                Err(e) => {
                    last_err = Some(e);
                    if attempt < delays_ms.len() {
                        thread::sleep(Duration::from_millis(delays_ms[attempt]));
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("读取密钥失败")))
    }
}

fn is_dpapi_blob(raw: &[u8]) -> bool {
    raw.len() > 4 && &raw[..4] == DPAPI_MAGIC
}

/// 生成加密安全随机十六进制令牌（每个字节输出 2 个小写 hex 字符）
pub fn generate_random_hex_token(byte_len: usize) -> String {
    let mut buf = vec![0u8; byte_len.max(16)];
    rand::thread_rng().fill_bytes(&mut buf);
    let mut out = String::with_capacity(buf.len() * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn reject_symlink_or_reparse_point(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("安全拦截：拒绝读写符号链接 {}", path.display()),
                ));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("安全拦截：拒绝读写重解析点 {}", path.display()),
                    ));
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn write_private_bytes_atomic(
    tmp_path: &Path,
    final_path: &Path,
    bytes: &[u8],
) -> io::Result<()> {
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    reject_symlink_or_reparse_point(tmp_path)?;
    reject_symlink_or_reparse_point(final_path)?;

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        let _ = fs::set_permissions(tmp_path, fs::Permissions::from_mode(0o600));
    }

    #[cfg(not(unix))]
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }

    // Windows 下 rename 若目标已存在某些场景需先替换，std::fs::rename 在现代 Rust Windows 上调用 MoveFileExW(REPLACE_EXISTING)
    fs::rename(tmp_path, final_path)
}

fn wrap_key_bytes(key: &[u8; KEY_SIZE]) -> Result<Vec<u8>, VaultError> {
    #[cfg(windows)]
    {
        let protected = windows_dpapi::protect(key).ok_or_else(|| {
            VaultError::Crypto(
                "Windows DPAPI 封装主密钥失败，已拒绝明文落盘以保护本地凭据安全。".to_string(),
            )
        })?;
        let mut out = Vec::with_capacity(4 + protected.len());
        out.extend_from_slice(DPAPI_MAGIC);
        out.extend_from_slice(&protected);
        Ok(out)
    }

    #[cfg(not(windows))]
    {
        Ok(key.to_vec())
    }
}

fn unwrap_key_bytes(raw: &[u8]) -> Option<Zeroizing<[u8; KEY_SIZE]>> {
    if is_dpapi_blob(raw) {
        #[cfg(windows)]
        {
            let plain = windows_dpapi::unprotect(&raw[4..])?;
            if plain.len() != KEY_SIZE {
                return None;
            }
            let mut key = Zeroizing::new([0u8; KEY_SIZE]);
            key.copy_from_slice(&plain);
            return Some(key);
        }
        #[cfg(not(windows))]
        {
            return None;
        }
    }

    if raw.len() == KEY_SIZE {
        let mut key = Zeroizing::new([0u8; KEY_SIZE]);
        key.copy_from_slice(raw);
        return Some(key);
    }
    None
}

#[cfg(windows)]
mod windows_dpapi {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    use zeroize::Zeroizing;

    /// UTF-16LE "AgentProxyHubVault\0"，与 .NET CredentialVault.cs 完全一致
    fn description_utf16() -> Vec<u16> {
        "AgentProxyHubVault"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn protect(plain: &[u8]) -> Option<Vec<u8>> {
        let mut in_buf = Zeroizing::new(plain.to_vec());
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: in_buf.len() as u32,
            pbData: in_buf.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let descr = description_utf16();

        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                descr.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };

        if ok == 0 || out_blob.pbData.is_null() {
            return None;
        }

        let res = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
            let copied = slice.to_vec();
            LocalFree(out_blob.pbData as _);
            copied
        };
        Some(res)
    }

    pub fn unprotect(protected: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        let mut in_buf = protected.to_vec();
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: in_buf.len() as u32,
            pbData: in_buf.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };

        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };

        if ok == 0 || out_blob.pbData.is_null() {
            return None;
        }

        let res = unsafe {
            let slice = std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
            let copied = Zeroizing::new(slice.to_vec());
            // 释放系统缓冲区前先清零明文主密钥
            for b in slice.iter_mut() {
                std::ptr::write_volatile(b, 0);
            }
            LocalFree(out_blob.pbData as _);
            copied
        };
        Some(res)
    }
}

/// 生成带 `DPV1` 魔数头的 Windows DPAPI 封装密钥（与 .NET `CredentialVault` 二进制一致）
#[cfg(windows)]
pub fn win_dpapi_protect_for_compat(plain: &[u8]) -> Vec<u8> {
    let mut out = b"DPV1".to_vec();
    out.extend_from_slice(&windows_dpapi::protect(plain).expect("DPAPI protect 失败"));
    out
}

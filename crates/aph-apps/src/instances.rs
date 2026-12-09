//! 多开应用实例（独立 User-Data / Config 目录与独立本地代理端口）生命周期管理服务。

use aph_core::{
    default_hub_home_dir, new_short_hex, utc_now_fixed, HubStateDocument, HubStateStore,
    ManagedAppInstance,
};
use aph_net::{is_loopback_port_available, BRIDGE_PORT_BASE};
use chrono::Local;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::takeover::AppProxyTakeoverService;

pub const INSTANCE_PORT_BASE: i32 = 17920;

pub struct AppInstanceManager {
    store: Arc<HubStateStore>,
    takeover: Arc<AppProxyTakeoverService>,
}

impl AppInstanceManager {
    pub fn new(store: Arc<HubStateStore>, takeover: Arc<AppProxyTakeoverService>) -> Self {
        Self { store, takeover }
    }

    pub fn get_default_managed_profiles_root() -> PathBuf {
        default_hub_home_dir().join("profiles")
    }

    pub fn get_default_managed_instances_root() -> PathBuf {
        default_hub_home_dir().join("instances")
    }

    /// 创建新的独立配置目录实例（自动分配避让冲突的空闲端口）
    #[allow(clippy::too_many_arguments)]
    pub fn create_instance(
        &self,
        doc: &mut HubStateDocument,
        base_seat_id: &str,
        name: &str,
        custom_profile_dir: Option<&str>,
        bound_node_id: Option<&str>,
        extra_args: Option<&str>,
        working_directory: Option<&str>,
    ) -> Result<ManagedAppInstance, String> {
        let base_seat = doc
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(base_seat_id))
            .cloned()
            .ok_or_else(|| format!("未找到基准席位: {base_seat_id}"))?;

        let clean_name = if name.trim().is_empty() {
            format!("{}-实例", base_seat.name)
        } else {
            name.trim().to_string()
        };
        let id = format!("inst-{}", new_short_hex(8));

        let profile_dir = match custom_profile_dir.map(str::trim).filter(|s| !s.is_empty()) {
            Some(custom) => PathBuf::from(custom),
            None => Self::get_default_managed_profiles_root()
                .join(&base_seat.id)
                .join(&id),
        };
        fs::create_dir_all(&profile_dir).map_err(|e| format!("创建实例配置目录失败: {e}"))?;

        let mut used_ports: HashSet<i32> = doc.seats.iter().map(|s| s.local_port).collect();
        for inst in &doc.instances {
            used_ports.insert(inst.local_port);
        }
        used_ports.insert(doc.isolation.default_mixed_port);
        used_ports.insert(doc.host_api_port);

        let mut port = INSTANCE_PORT_BASE;
        while port < 65535
            && (used_ports.contains(&port)
                || (port >= BRIDGE_PORT_BASE && port < BRIDGE_PORT_BASE + 180)
                || !is_loopback_port_available(port))
        {
            port += 1;
        }

        let resolved_node_id = bound_node_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| base_seat.bound_node_id.clone())
            .or_else(|| doc.nodes.first().map(|n| n.id.clone()))
            .unwrap_or_else(|| "direct-phy".to_string());

        let instance = ManagedAppInstance {
            id,
            base_seat_id: base_seat.id,
            name: clean_name,
            profile_dir: profile_dir.to_string_lossy().to_string(),
            local_port: port,
            bound_node_id: resolved_node_id,
            relay_node_id: None,
            kill_switch_enabled: true,
            enabled: true,
            extra_args: extra_args
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            working_directory: working_directory
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            last_launched_at: None,
        };

        doc.instances.push(instance.clone());
        self.store
            .save(doc)
            .map_err(|e| format!("保存实例配置失败: {e}"))?;
        Ok(instance)
    }

    /// 严格校验目录是否位于受管实例根目录（`profiles/` 或历史 `instances/`）内，防目录穿越与符号链接误删
    pub fn is_inside_managed_instances_root(
        profile_dir: Option<&str>,
        managed_root_override: Option<&Path>,
    ) -> bool {
        let Some(raw) = profile_dir.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let candidate = Path::new(raw);
        let full = normalize_abs_path(candidate);

        let allowed_roots: Vec<PathBuf> = match managed_root_override {
            Some(ov) => vec![normalize_abs_path(ov)],
            None => vec![
                normalize_abs_path(&Self::get_default_managed_profiles_root()),
                normalize_abs_path(&Self::get_default_managed_instances_root()),
            ],
        };

        let inside_any = allowed_roots.iter().any(|root| {
            #[cfg(windows)]
            {
                let f = full.to_string_lossy().to_lowercase();
                let r = root.to_string_lossy().to_lowercase();
                let r_slash = if r.ends_with('\\') { r } else { format!("{r}\\") };
                f.starts_with(&r_slash)
            }
            #[cfg(not(windows))]
            {
                full.starts_with(root) && full != *root
            }
        });

        if !inside_any {
            return false;
        }

        if let Ok(meta) = fs::symlink_metadata(&full) {
            if meta.file_type().is_symlink() {
                return false;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    return false;
                }
            }
        }
        true
    }

    pub fn delete_instance(
        &self,
        doc: &mut HubStateDocument,
        instance_id: &str,
        cleanup_managed_dir: bool,
        managed_root_override: Option<&Path>,
    ) -> (bool, String) {
        let Some(idx) = doc
            .instances
            .iter()
            .position(|i| i.id.eq_ignore_ascii_case(instance_id))
        else {
            return (false, format!("未找到实例 {instance_id}"));
        };

        let inst = doc.instances.remove(idx);
        if let Err(e) = self.store.save(doc) {
            return (false, format!("保存状态失败: {e}"));
        }

        if cleanup_managed_dir && !inst.profile_dir.trim().is_empty() {
            if Self::is_inside_managed_instances_root(
                Some(&inst.profile_dir),
                managed_root_override,
            ) {
                let src_path = Path::new(&inst.profile_dir);
                if src_path.is_dir() {
                    let base_root = managed_root_override
                        .map(Path::to_path_buf)
                        .unwrap_or_else(Self::get_default_managed_instances_root);
                    let trash_root = base_root
                        .parent()
                        .unwrap_or(&base_root)
                        .join("trash");
                    let _ = fs::create_dir_all(&trash_root);
                    let leaf = src_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("instance");
                    let safe_dest = trash_root
                        .join(format!("{leaf}_{}", Local::now().format("%Y%m%d%H%M%S")));
                    return match fs::rename(src_path, &safe_dest) {
                        Ok(()) => (
                            true,
                            format!(
                                "已移除实例「{}」，受管配置目录已安全移入可恢复回收区 ({})",
                                inst.name,
                                safe_dest.display()
                            ),
                        ),
                        Err(e) => (
                            true,
                            format!(
                                "已移除实例「{}」，但移动受管目录失败（已保留原目录）：{e}",
                                inst.name
                            ),
                        ),
                    };
                }
            } else {
                return (
                    true,
                    format!(
                        "已解除登记实例「{}」（目录位于受管根目录之外，安全策略禁止删除外部目录：{}）",
                        inst.name, inst.profile_dir
                    ),
                );
            }
        }

        (
            true,
            format!(
                "已移除实例「{}」(保留磁盘目录 {} 以防数据误删)",
                inst.name, inst.profile_dir
            ),
        )
    }

    pub fn launch_instance(&self, doc: &mut HubStateDocument, instance_id: &str) -> (bool, String) {
        let Some(inst_idx) = doc
            .instances
            .iter()
            .position(|i| i.id.eq_ignore_ascii_case(instance_id))
        else {
            return (false, format!("未找到实例 {instance_id}"));
        };

        let inst = doc.instances[inst_idx].clone();
        let Some(base_seat) = doc
            .seats
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(&inst.base_seat_id))
            .cloned()
        else {
            return (false, format!("实例基准席位不存在: {}", inst.base_seat_id));
        };

        let _ = fs::create_dir_all(&inst.profile_dir);
        let virtual_seat = inst.to_virtual_seat(&base_seat);
        let (ok, msg) = self.takeover.launch_with_proxy(
            &virtual_seat,
            Some(&inst.profile_dir),
            inst.extra_args.as_deref(),
            inst.working_directory.as_deref(),
            doc.isolation.inject_web_rtc_guard,
            None,
        );
        if ok {
            doc.instances[inst_idx].last_launched_at = Some(utc_now_fixed());
            let _ = self.store.save(doc);
        }
        (ok, msg)
    }
}

/// 词法规范化路径（消除 `..` 与 `.`，即便目录尚未存在也能安全校验前缀）
fn normalize_abs_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut stack = Vec::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(stack.last(), Some(Component::RootDir | Component::Prefix(_))) {
                    stack.pop();
                }
            }
            other => stack.push(other),
        }
    }
    stack.iter().collect()
}

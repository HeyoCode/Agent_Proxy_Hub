//! 订阅源流量额度、到期时间与提示伪节点语义提取器：
//! 1. 解析 HTTP 响应头 Subscription-Userinfo (upload / download / total / expire)
//! 2. 自动识别节点列表中夹带的「剩余流量：282.58 GB」「套餐到期：2027-03-15」「距离下次重置：18天」等提示伪节点并提炼成结构化卡片

use aph_core::{
    is_informational_node_name, ProxyNode, ProxyProtocol, SubscriptionSource,
    SubscriptionTrafficCardDto,
};
use chrono::{DateTime, FixedOffset, Local, NaiveDate, TimeZone};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedTrafficHint {
    pub upload_bytes: Option<i64>,
    pub download_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
    pub remaining_bytes: Option<i64>,
    pub expire_at: Option<DateTime<FixedOffset>>,
    pub reset_in_days: Option<i32>,
    pub info_entry_count: i32,
}

static REMAINING_TRAFFIC_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:剩余流量|可用流量|剩余额度|剩余|Traffic\s*Left|Remaining(?:\s*Traffic)?)\s*[:：=]?\s*([0-9]+(?:\.[0-9]+)?)\s*(TB|GB|MB|KB|TiB|GiB|MiB|T|G|M|B)\b").unwrap()
});
static USED_TRAFFIC_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:已用流量|已用|Used(?:\s*Traffic)?)\s*[:：=]?\s*([0-9]+(?:\.[0-9]+)?)\s*(TB|GB|MB|KB|TiB|GiB|MiB|T|G|M|B)\b").unwrap()
});
static TOTAL_TRAFFIC_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:总流量|套餐流量|总额度|Total(?:\s*Traffic)?)\s*[:：=]?\s*([0-9]+(?:\.[0-9]+)?)\s*(TB|GB|MB|KB|TiB|GiB|MiB|T|G|M|B)\b").unwrap()
});
static RESET_DAYS_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:距离下次重置(?:剩余)?|重置剩余|流量重置|下次重置|Reset\s*in)\s*[:：=]?\s*(\d{1,4})\s*(?:天|日|d|days?)\b").unwrap()
});
static EXPIRE_DATE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:套餐到期|到期时间|过期时间|有效期至|到期|Expire(?:s|d)?(?:\s*at|\s*on)?)\s*[:：=]?\s*(\d{4}[-/.年]\d{1,2}[-/.月]\d{1,2})日?").unwrap()
});

pub struct SubscriptionTrafficParser;

impl SubscriptionTrafficParser {
    /// 解析标准协议响应头 `Subscription-Userinfo: upload=123; download=456; total=107374182400; expire=1798761600`
    pub fn parse_subscription_userinfo_header(raw_value: Option<&str>) -> ParsedTrafficHint {
        let Some(raw) = raw_value.map(str::trim).filter(|s| !s.is_empty()) else {
            return ParsedTrafficHint::default();
        };

        let mut upload: Option<i64> = None;
        let mut download: Option<i64> = None;
        let mut total: Option<i64> = None;
        let mut expire_at: Option<DateTime<FixedOffset>> = None;

        for part in raw.split([';', ',']) {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let key = k.trim().to_lowercase();
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match key.as_str() {
                "upload" => {
                    if let Ok(n) = val.parse::<i64>() {
                        if n >= 0 {
                            upload = Some(n);
                        }
                    }
                }
                "download" => {
                    if let Ok(n) = val.parse::<i64>() {
                        if n >= 0 {
                            download = Some(n);
                        }
                    }
                }
                "total" => {
                    if let Ok(n) = val.parse::<i64>() {
                        if n > 0 {
                            total = Some(n);
                        }
                    }
                }
                "expire" => {
                    if let Ok(exp_val) = val.parse::<f64>() {
                        if exp_val > 0.0 && exp_val.is_finite() {
                            let unix_sec = if exp_val > 99_999_999_999.0 {
                                (exp_val / 1000.0) as i64
                            } else {
                                exp_val as i64
                            };
                            if unix_sec > 946_684_800 && unix_sec < 4_102_444_800 {
                                if let Some(dt) = DateTime::from_timestamp(unix_sec, 0) {
                                    expire_at = Some(dt.with_timezone(&Local).fixed_offset());
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        let remaining = total.map(|tot| {
            let used = upload.unwrap_or(0).saturating_add(download.unwrap_or(0));
            (tot - used).max(0)
        });

        ParsedTrafficHint {
            upload_bytes: upload,
            download_bytes: download,
            total_bytes: total,
            remaining_bytes: remaining,
            expire_at,
            reset_in_days: None,
            info_entry_count: 0,
        }
    }

    /// 从节点名称列表扫描提示伪节点并提取流量余量、总量、到期日与重置倒计时
    pub fn extract_hints_from_nodes(nodes: &[ProxyNode]) -> ParsedTrafficHint {
        let mut remaining: Option<i64> = None;
        let mut used: Option<i64> = None;
        let mut total: Option<i64> = None;
        let mut expire_at: Option<DateTime<FixedOffset>> = None;
        let mut reset_days: Option<i32> = None;
        let mut info_count = 0i32;

        for node in nodes {
            let name = node.name.trim();
            if name.is_empty() {
                continue;
            }
            if is_informational_node_name(name) {
                info_count += 1;
            }
            if remaining.is_none() {
                if let Some(c) = REMAINING_TRAFFIC_RE.captures(name) {
                    if let (Some(num), Some(unit)) = (c.get(1), c.get(2)) {
                        remaining = parse_size_to_bytes(num.as_str(), unit.as_str());
                    }
                }
            }
            if used.is_none() {
                if let Some(c) = USED_TRAFFIC_RE.captures(name) {
                    if let (Some(num), Some(unit)) = (c.get(1), c.get(2)) {
                        used = parse_size_to_bytes(num.as_str(), unit.as_str());
                    }
                }
            }
            if total.is_none() {
                if let Some(c) = TOTAL_TRAFFIC_RE.captures(name) {
                    if let (Some(num), Some(unit)) = (c.get(1), c.get(2)) {
                        total = parse_size_to_bytes(num.as_str(), unit.as_str());
                    }
                }
            }
            if reset_days.is_none() {
                if let Some(c) = RESET_DAYS_RE.captures(name) {
                    if let Some(d) = c.get(1).and_then(|m| m.as_str().parse::<i32>().ok()) {
                        if d >= 0 {
                            reset_days = Some(d);
                        }
                    }
                }
            }
            if expire_at.is_none() {
                if let Some(c) = EXPIRE_DATE_RE.captures(name) {
                    if let Some(raw_date) = c.get(1) {
                        let norm = raw_date
                            .as_str()
                            .replace(['年', '月', '/', '.'], "-");
                        let parts: Vec<&str> = norm.split('-').collect();
                        if parts.len() == 3 {
                            if let (Ok(y), Ok(m), Ok(d)) = (
                                parts[0].parse::<i32>(),
                                parts[1].parse::<u32>(),
                                parts[2].parse::<u32>(),
                            ) {
                                if let Some(nd) = NaiveDate::from_ymd_opt(y, m, d) {
                                    if let Some(ndt) = nd.and_hms_opt(23, 59, 59) {
                                        if let Some(tz) = FixedOffset::east_opt(8 * 3600) {
                                            if let Some(dt) = tz.from_local_datetime(&ndt).single() {
                                                expire_at = Some(dt);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if remaining.is_none() {
            if let (Some(t), Some(u)) = (total, used) {
                remaining = Some((t - u).max(0));
            }
        }
        if total.is_none() {
            if let (Some(r), Some(u)) = (remaining, used) {
                total = Some(r.saturating_add(u));
            }
        }

        ParsedTrafficHint {
            upload_bytes: None,
            download_bytes: used,
            total_bytes: total,
            remaining_bytes: remaining,
            expire_at,
            reset_in_days: reset_days,
            info_entry_count: info_count,
        }
    }

    pub fn apply_traffic_hints(
        sub: &mut SubscriptionSource,
        header_hint: &ParsedTrafficHint,
        node_hint: &ParsedTrafficHint,
    ) {
        let has_header = header_hint.upload_bytes.is_some()
            || header_hint.download_bytes.is_some()
            || header_hint.total_bytes.is_some()
            || header_hint.remaining_bytes.is_some();
        let has_node = node_hint.download_bytes.is_some()
            || node_hint.total_bytes.is_some()
            || node_hint.remaining_bytes.is_some();

        if has_header {
            sub.upload_bytes = header_hint.upload_bytes;
            sub.download_bytes = header_hint.download_bytes.or(node_hint.download_bytes);
            sub.total_bytes = header_hint.total_bytes.or(node_hint.total_bytes);
            sub.remaining_bytes = header_hint.remaining_bytes.or(node_hint.remaining_bytes);
        } else if has_node {
            sub.upload_bytes = None;
            sub.download_bytes = node_hint.download_bytes;
            sub.total_bytes = node_hint.total_bytes;
            sub.remaining_bytes = node_hint.remaining_bytes;
        }

        sub.expire_at = header_hint.expire_at.or(node_hint.expire_at).or(sub.expire_at);
        sub.reset_in_days = node_hint.reset_in_days.or(sub.reset_in_days);
        sub.info_entry_count = node_hint.info_entry_count;
    }

    pub fn build_traffic_pool_cards(
        subscriptions: &[SubscriptionSource],
        all_nodes: &[ProxyNode],
        now: DateTime<FixedOffset>,
    ) -> Vec<SubscriptionTrafficCardDto> {
        let mut cards = Vec::new();
        let mut covered_node_ids = HashSet::new();

        for sub in subscriptions {
            let sub_nodes: Vec<ProxyNode> = all_nodes
                .iter()
                .filter(|n| n.source_subscription_id.as_deref() == Some(sub.id.as_str()))
                .cloned()
                .collect();
            for sn in &sub_nodes {
                covered_node_ids.insert(sn.id.clone());
            }

            let node_hint = Self::extract_hints_from_nodes(&sub_nodes);
            let real_count = sub_nodes.iter().filter(|n| !n.is_info_entry()).count() as i32;
            let info_count = sub_nodes.iter().filter(|n| n.is_info_entry()).count() as i32;

            let total = sub.total_bytes.or(node_hint.total_bytes);
            let mut used = if sub.upload_bytes.is_some() || sub.download_bytes.is_some() {
                Some(
                    sub.upload_bytes
                        .unwrap_or(0)
                        .saturating_add(sub.download_bytes.unwrap_or(0)),
                )
            } else {
                node_hint.download_bytes
            };
            let mut remaining = sub.remaining_bytes.or(node_hint.remaining_bytes);
            if remaining.is_none() {
                if let (Some(t), Some(u)) = (total, used) {
                    remaining = Some((t - u).max(0));
                }
            }
            if used.is_none() {
                if let (Some(t), Some(r)) = (total, remaining) {
                    used = Some((t - r).max(0));
                }
            }

            cards.push(create_traffic_card(
                sub.id.clone(),
                if sub.name.trim().is_empty() {
                    sub.group.clone()
                } else {
                    sub.name.clone()
                },
                sub.group.clone(),
                true,
                sub.auto_refresh_hours,
                sub.last_error.clone(),
                if real_count > 0 || info_count > 0 {
                    real_count
                } else {
                    sub.node_count
                },
                if info_count > 0 {
                    info_count
                } else {
                    sub.info_entry_count
                },
                used,
                total,
                remaining,
                sub.expire_at.or(node_hint.expire_at),
                sub.reset_in_days.or(node_hint.reset_in_days),
                now,
            ));
        }

        // 未归属托管订阅源但存在流量/到期提示伪节点的批量导入分组
        let mut groups: HashMap<String, (String, Vec<ProxyNode>)> = HashMap::new();
        for n in all_nodes {
            if covered_node_ids.contains(&n.id) || n.protocol == ProxyProtocol::DIRECT_PHYSICAL {
                continue;
            }
            let grp_name = if n.group.trim().is_empty() {
                "批量导入池".to_string()
            } else {
                n.group.trim().to_string()
            };
            let key = grp_name.to_lowercase();
            groups
                .entry(key)
                .or_insert_with(|| (grp_name, Vec::new()))
                .1
                .push(n.clone());
        }

        for (_, (grp_name, grp_nodes)) in groups {
            let hint = Self::extract_hints_from_nodes(&grp_nodes);
            if hint.info_entry_count == 0
                && hint.remaining_bytes.is_none()
                && hint.expire_at.is_none()
                && hint.reset_in_days.is_none()
            {
                continue;
            }
            let real_count = grp_nodes.iter().filter(|n| !n.is_info_entry()).count() as i32;
            cards.push(create_traffic_card(
                format!("group:{grp_name}"),
                grp_name.clone(),
                grp_name,
                false,
                0,
                None,
                real_count,
                hint.info_entry_count,
                hint.download_bytes,
                hint.total_bytes,
                hint.remaining_bytes,
                hint.expire_at,
                hint.reset_in_days,
                now,
            ));
        }

        cards
    }
}

#[allow(clippy::too_many_arguments)]
fn create_traffic_card(
    id: String,
    name: String,
    group: String,
    is_managed: bool,
    auto_refresh_hours: i32,
    last_error: Option<String>,
    node_count: i32,
    info_count: i32,
    used: Option<i64>,
    total: Option<i64>,
    remaining: Option<i64>,
    expire_at: Option<DateTime<FixedOffset>>,
    reset_days: Option<i32>,
    now: DateTime<FixedOffset>,
) -> SubscriptionTrafficCardDto {
    let mut used_pct = None;
    let mut rem_pct = None;
    if let (Some(t), Some(r)) = (total, remaining) {
        if t > 0 {
            let rp = ((r as f64 * 100.0 / t as f64).clamp(0.0, 100.0) * 10.0).round() / 10.0;
            let up = ((100.0 - rp).clamp(0.0, 100.0) * 10.0).round() / 10.0;
            rem_pct = Some(rp);
            used_pct = Some(up);
        }
    }

    let rem_days = expire_at.map(|exp| {
        let exp_date = exp.with_timezone(&Local).date_naive();
        let now_date = now.with_timezone(&Local).date_naive();
        (exp_date - now_date).num_days() as i32
    });

    let gib = 1024i64 * 1024 * 1024;
    let tone = if rem_pct.is_some_and(|p| p <= 15.0)
        || (total.is_none() && remaining.is_some_and(|r| r <= 10 * gib))
        || rem_days.is_some_and(|d| d <= 2)
    {
        "critical"
    } else if rem_pct.is_some_and(|p| p <= 30.0)
        || (total.is_none() && remaining.is_some_and(|r| r <= 30 * gib))
        || rem_days.is_some_and(|d| d <= 7)
    {
        "warn"
    } else {
        "ok"
    };

    SubscriptionTrafficCardDto {
        id,
        name,
        group,
        is_managed_subscription: is_managed,
        auto_refresh_hours,
        last_error,
        node_count,
        info_entry_count: info_count,
        used_bytes: used,
        total_bytes: total,
        remaining_bytes: remaining,
        used_percent: used_pct,
        remaining_percent: rem_pct,
        expire_at,
        remaining_days: rem_days,
        reset_in_days: reset_days,
        tone: tone.to_string(),
    }
}

fn parse_size_to_bytes(num_str: &str, unit_str: &str) -> Option<i64> {
    let val = num_str.parse::<f64>().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let factor: f64 = match unit_str.trim().to_uppercase().as_str() {
        "TB" | "TIB" | "T" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "GB" | "GIB" | "G" => 1024.0 * 1024.0 * 1024.0,
        "MB" | "MIB" | "M" => 1024.0 * 1024.0,
        "KB" | "KIB" | "K" => 1024.0,
        _ => 1.0,
    };
    let raw = (val * factor).round();
    if !raw.is_finite() || raw < 0.0 || raw >= i64::MAX as f64 {
        return None;
    }
    Some(raw as i64)
}

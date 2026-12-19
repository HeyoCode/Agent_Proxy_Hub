//! 订阅源增量同步与「节点不可变快照」防漂移引擎。
//! 被席位（主线路/前置中转/备用容灾）或多开实例引用的节点发生配置漂移时，自动保留原快照并加注 `[快照锁定]`。

use aph_core::{utc_now_fixed, HubEventLogger, HubStateDocument, ProxyNode, SubscriptionSource};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncDiffResult {
    pub added_count: i32,
    pub updated_count: i32,
    pub removed_count: i32,
    pub drift_count: i32,
    pub total_in_subscription: i32,
    /// 本次同步中新增或配置发生变更的节点 ID（仅后端内部用于触发自动验真与纯净度评分）
    #[serde(skip)]
    pub changed_node_ids: Vec<String>,
}

pub struct SubscriptionSyncEngine;

impl SubscriptionSyncEngine {
    pub fn merge_parsed_nodes(
        doc: &mut HubStateDocument,
        sub: &mut SubscriptionSource,
        mut incoming_nodes: Vec<ProxyNode>,
    ) -> SyncDiffResult {
        let bound_node_ids = doc.get_referenced_node_ids();

        let mut incoming_by_fp: HashMap<String, ProxyNode> = HashMap::new();
        for inc in &mut incoming_nodes {
            inc.source_subscription_id = Some(sub.id.clone());
            if !sub.group.trim().is_empty() {
                inc.group = sub.group.clone();
            }
            incoming_by_fp
                .entry(inc.fingerprint())
                .or_insert_with(|| inc.clone());
        }

        let mut updated = 0i32;
        let mut removed = 0i32;
        let mut drift = 0i32;
        let mut matched_incoming_fps: HashSet<String> = HashSet::new();
        let mut drifted_node_ids: Vec<String> = Vec::new();
        let mut changed_node_ids: Vec<String> = Vec::new();
        let mut remove_indices: HashSet<usize> = HashSet::new();

        for (idx, old_node) in doc.nodes.iter_mut().enumerate() {
            if old_node.source_subscription_id.as_deref() != Some(sub.id.as_str()) {
                continue;
            }
            let old_fp = old_node.fingerprint();
            if let Some(same_fp_new) = incoming_by_fp.get(&old_fp) {
                if old_node.config_snapshot_hash() == same_fp_new.config_snapshot_hash() {
                    matched_incoming_fps.insert(same_fp_new.fingerprint());
                    old_node.name = same_fp_new.name.clone();
                    old_node.group = same_fp_new.group.clone();
                    continue;
                }
                if bound_node_ids.contains(&old_node.id) {
                    old_node.source_subscription_id = None;
                    if !old_node.name.contains("[快照锁定]") {
                        old_node.name = format!("{} [快照锁定]", old_node.name);
                    }
                    drifted_node_ids.push(old_node.id.clone());
                    drift += 1;
                } else {
                    matched_incoming_fps.insert(same_fp_new.fingerprint());
                    apply_node_config(old_node, same_fp_new);
                    changed_node_ids.push(old_node.id.clone());
                    updated += 1;
                }
                continue;
            }

            if bound_node_ids.contains(&old_node.id) {
                old_node.source_subscription_id = None;
                if !old_node.name.contains("[快照锁定]") {
                    old_node.name = format!("{} [快照锁定]", old_node.name);
                }
                drifted_node_ids.push(old_node.id.clone());
                drift += 1;
            } else {
                remove_indices.insert(idx);
                removed += 1;
            }
        }

        if !remove_indices.is_empty() {
            let mut idx = 0usize;
            doc.nodes.retain(|_| {
                let keep = !remove_indices.contains(&idx);
                idx += 1;
                keep
            });
        }

        // 标记受漂移节点影响的席位（含多开实例对应的基础席位）
        for drifted_id in &drifted_node_ids {
            flag_drift_on_doc(doc, drifted_id);
        }

        let mut existing_unlocked_hashes: HashSet<String> = doc
            .nodes
            .iter()
            .filter(|n| !n.name.contains("[快照锁定]"))
            .map(|n| n.config_snapshot_hash())
            .collect();

        let mut added = 0i32;
        for inc in incoming_nodes {
            let inc_fp = inc.fingerprint();
            if matched_incoming_fps.contains(&inc_fp) {
                continue;
            }

            if let Some(global_match) = doc.nodes.iter_mut().find(|n| {
                n.fingerprint() == inc_fp
                    && n.source_subscription_id.is_none()
                    && !n.name.contains("[快照锁定]")
            }) {
                global_match.source_subscription_id = Some(sub.id.clone());
                if !bound_node_ids.contains(&global_match.id) {
                    let config_changed =
                        global_match.config_snapshot_hash() != inc.config_snapshot_hash();
                    if config_changed {
                        apply_node_config(global_match, &inc);
                        changed_node_ids.push(global_match.id.clone());
                    } else {
                        global_match.name = inc.name.clone();
                        global_match.group = inc.group.clone();
                    }
                }
                updated += 1;
                continue;
            }

            if existing_unlocked_hashes.insert(inc.config_snapshot_hash()) {
                changed_node_ids.push(inc.id.clone());
                doc.nodes.push(inc);
                added += 1;
            }
        }

        sub.last_synced_at = Some(utc_now_fixed());
        sub.node_count = doc
            .nodes
            .iter()
            .filter(|n| n.source_subscription_id.as_deref() == Some(sub.id.as_str()))
            .count() as i32;
        sub.drift_count = drift;
        sub.last_error = None;

        HubEventLogger::default_logger().info(
            "SUB",
            format!(
                "订阅源「{}」同步完成：新增 {}，更新 {}，移除 {}，快照防漂移锁定 {}",
                sub.name, added, updated, removed, drift
            ),
        );

        SyncDiffResult {
            added_count: added,
            updated_count: updated,
            removed_count: removed,
            drift_count: drift,
            total_in_subscription: sub.node_count,
            changed_node_ids,
        }
    }
}

fn flag_drift_on_doc(doc: &mut HubStateDocument, old_node_id: &str) {
    let mut base_seat_ids: Vec<String> = Vec::new();
    for inst in &doc.instances {
        if inst.bound_node_id == old_node_id || inst.relay_node_id.as_deref() == Some(old_node_id) {
            base_seat_ids.push(inst.base_seat_id.clone());
        }
    }

    for seat in &mut doc.seats {
        if seat.bound_node_id.as_deref() == Some(old_node_id)
            || seat.relay_node_id.as_deref() == Some(old_node_id)
            || seat.fallback_node_id.as_deref() == Some(old_node_id)
            || seat.dev_split_node_id.as_deref() == Some(old_node_id)
            || base_seat_ids
                .iter()
                .any(|bs| bs.eq_ignore_ascii_case(&seat.id))
        {
            seat.has_node_drift = true;
        }
    }
}

fn apply_node_config(target: &mut ProxyNode, src: &ProxyNode) {
    target.name = src.name.clone();
    target.group = src.group.clone();
    target.protocol = src.protocol;
    target.host = src.host.clone();
    target.port = src.port;
    target.username = src.username.clone();
    target.password = src.password.clone();
    target.has_credential = src.has_credential;
    target.method = src.method.clone();
    target.sni = src.sni.clone();
    target.allow_insecure = src.allow_insecure;
    target.insecure_approved = !src.allow_insecure;
    target.extra = src.extra.clone();
    target.isp_summary = src.isp_summary.clone();
    // 配置变更后清空旧的验真、出口 IP 与纯净度评分，防止旧数据残留误导
    target.status = "unverified".to_string();
    target.latency_ms = None;
    target.jitter_ms = None;
    target.loss_rate_pct = None;
    target.recent_latencies_ms.clear();
    target.exit_ip = "—".to_string();
    target.ai_reachability.clear();
    target.last_checked_at = None;
    target.purity = None;
}

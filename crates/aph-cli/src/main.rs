//! 独立无界面 CLI 控制器 (`aph`)：
//! 复用本地守护 REST API 完成状态查询、线路绑定、接管、纯净度体检、换号归零、更新与维护。
//! 强制 `no_proxy()` 绕过任何外部系统代理，避免访问 `127.0.0.1` 时误撞 Clash/本地代理。

use aph_core::{default_hub_home_dir, ProjectMetadata};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Value};
use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

fn help_text() -> String {
    format!(
        "Agent Proxy Hub CLI (aph) v{} — 本地网关自动化与脚本控制工具\n\
用法:\n  \
  aph status [--json] [--port 17880] [--token <token>]\n  \
  aph seats [--json]\n  \
  aph nodes [--json]\n  \
  aph verify [<nodeId>|--all] [--json]\n  \
  aph purity [<nodeId>|--all] [--force] [--json]\n  \
  aph bind <seatId> <nodeId> [--fallback <nodeId>] [--relay <nodeId>] [--json]\n  \
  aph takeover <seatId> <on|off> [--json]\n  \
  aph launch <seatId> [--json]\n  \
  aph reset-since <seatId> [--clear] [--json]\n  \
  aph update [--upgrade] [--json]\n  \
  aph cleanup [--json]",
        ProjectMetadata::VERSION
    )
}

fn resolve_cli_api_token(explicit: Option<&str>) -> Option<String> {
    if let Some(t) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(t.to_string());
    }
    if let Ok(env_tok) = std::env::var("APH_API_TOKEN") {
        let trimmed = env_tok.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let token_file = default_hub_home_dir().join("runtime").join("api.token");
    std::fs::read_to_string(token_file)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn format_json(raw: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| raw.to_string())
}

fn encode_segment(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run_cli(&args, &mut std::io::stdout(), &mut std::io::stderr()).await;
    ExitCode::from(code as u8)
}

async fn run_cli<W1: Write, W2: Write>(args: &[String], stdout: &mut W1, stderr: &mut W2) -> i32 {
    let mut json_mode = false;
    let mut port: u16 = 17880;
    let mut custom_url: Option<String> = None;
    let mut explicit_token: Option<String> = None;
    let mut fallback_id: Option<String> = None;
    let mut relay_id: Option<String> = None;
    let mut pos: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--port" if i + 1 < args.len() => {
                i += 1;
                if let Ok(p) = args[i].parse::<u16>() {
                    port = p;
                }
            }
            "--url" if i + 1 < args.len() => {
                i += 1;
                custom_url = Some(args[i].clone());
            }
            "--token" if i + 1 < args.len() => {
                i += 1;
                explicit_token = Some(args[i].clone());
            }
            "--fallback" if i + 1 < args.len() => {
                i += 1;
                fallback_id = Some(args[i].clone());
            }
            "--relay" if i + 1 < args.len() => {
                i += 1;
                relay_id = Some(args[i].clone());
            }
            "-h" | "--help" => {
                let _ = writeln!(stdout, "{}", help_text());
                return 0;
            }
            other => pos.push(other.to_string()),
        }
        i += 1;
    }

    if pos.is_empty() {
        let _ = writeln!(stdout, "{}", help_text());
        return 0;
    }

    let base_url = custom_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));

    let cmd = pos[0].to_ascii_lowercase();
    // 批量验真与纯净度体检服务端动态超时预算最高 180s，CLI 放宽至 195s 对齐防止提前截断
    let timeout_secs = if cmd == "verify" || cmd == "purity" {
        195
    } else {
        20
    };
    let mut default_headers = HeaderMap::new();
    if let Some(tok) = resolve_cli_api_token(explicit_token.as_deref()) {
        if let Ok(val) = HeaderValue::from_str(&tok) {
            default_headers.insert(HeaderName::from_static("x-aph-token"), val);
        }
    }
    let client = match reqwest::Client::builder()
        .no_proxy()
        .default_headers(default_headers)
        .timeout(Duration::from_secs(timeout_secs))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(stderr, "初始化 HTTP 客户端失败：{e}");
            return 1;
        }
    };

    match dispatch(&cmd, &pos, &base_url, json_mode, fallback_id, relay_id, &client, stdout, stderr)
        .await
    {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(stderr, "连接本地网关 ({base_url}) 失败：{e}");
            1
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch<W1: Write, W2: Write>(
    cmd: &str,
    pos: &[String],
    base_url: &str,
    json_mode: bool,
    fallback_id: Option<String>,
    relay_id: Option<String>,
    http: &reqwest::Client,
    stdout: &mut W1,
    stderr: &mut W2,
) -> Result<i32, reqwest::Error> {
    match cmd {
        "status" => {
            let raw = http.get(format!("{base_url}/api/overview")).send().await?.text().await?;
            let doc: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
            let seats = doc["seats"].as_array().cloned().unwrap_or_default();
            let active = seats.iter().filter(|s| s["enabled"] == true).count();
            if json_mode {
                let summary = json!({
                    "version": doc["project"]["version"],
                    "os": doc["os"],
                    "memoryMb": doc["memoryMb"],
                    "lockedNic": doc["lockedNic"]["name"],
                    "lockedIp": doc["lockedNic"]["iPv4Address"],
                    "nodesCount": doc["nodes"].as_array().map(|a| a.len()).unwrap_or(0),
                    "seatsCount": seats.len(),
                    "activeSeats": active
                });
                let _ = writeln!(stdout, "{}", serde_json::to_string_pretty(&summary).unwrap_or_default());
            } else {
                let ver = doc["project"]["version"].as_str().unwrap_or(ProjectMetadata::VERSION);
                let nic = doc["lockedNic"]["name"].as_str().unwrap_or("自动扫描中");
                let nic_ip = doc["lockedNic"]["iPv4Address"].as_str().unwrap_or("-");
                let _ = writeln!(
                    stdout,
                    "Agent Proxy Hub v{ver} | 物理网卡: {nic} ({nic_ip}) | 活跃席位: {active}/{}",
                    seats.len()
                );
            }
            Ok(0)
        }
        "seats" => {
            let raw = http.get(format!("{base_url}/api/overview")).send().await?.text().await?;
            let doc: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
            let seats = doc["seats"].as_array().cloned().unwrap_or_default();
            if json_mode {
                let _ = writeln!(stdout, "{}", serde_json::to_string_pretty(&seats).unwrap_or_default());
            } else {
                for s in seats {
                    let id = s["id"].as_str().unwrap_or("");
                    let lp = s["localPort"].as_i64().unwrap_or(0);
                    let on = s["enabled"] == true;
                    let bound = s["boundNodeId"].as_str().unwrap_or("-");
                    let fb = s["fallbackNodeId"].as_str().unwrap_or("");
                    let fb_str = if fb.is_empty() {
                        String::new()
                    } else {
                        format!("  fallback={fb}")
                    };
                    let _ = writeln!(
                        stdout,
                        "{id:<18} :{lp}  [{}]  bound={bound}{fb_str}",
                        if on { "ON " } else { "OFF" }
                    );
                }
            }
            Ok(0)
        }
        "nodes" => {
            let raw = http.get(format!("{base_url}/api/nodes")).send().await?.text().await?;
            if json_mode {
                let _ = writeln!(stdout, "{}", format_json(&raw));
            } else if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw) {
                for n in arr {
                    let _ = writeln!(
                        stdout,
                        "{} | {} ({}) | {} | {}",
                        n["id"].as_str().unwrap_or(""),
                        n["name"].as_str().unwrap_or(""),
                        n["protocol"].as_str().unwrap_or(""),
                        n["status"].as_str().unwrap_or(""),
                        n["exitIp"].as_str().unwrap_or("—")
                    );
                }
            }
            Ok(0)
        }
        "verify" => {
            let target = pos.get(1).map(String::as_str).unwrap_or("--all");
            let endpoint = if target == "--all" {
                format!("{base_url}/api/nodes/verify-all")
            } else {
                format!("{base_url}/api/nodes/{}/verify", encode_segment(target))
            };
            let resp = http.post(&endpoint).json(&json!({})).send().await?;
            let status = resp.status();
            let body = resp.text().await?;
            if !status.is_success() {
                let _ = writeln!(stderr, "验真失败 HTTP {}: {body}", status.as_u16());
                return Ok(1);
            }
            if json_mode {
                let _ = writeln!(stdout, "{}", format_json(&body));
            } else {
                let _ = writeln!(stdout, "验真完成: {body}");
            }
            Ok(0)
        }
        "bind" => {
            if pos.len() < 3 {
                let _ = writeln!(
                    stderr,
                    "用法: aph bind <seatId> <nodeId> [--fallback <nodeId|none>] [--relay <nodeId|none>] [--json]"
                );
                return Ok(2);
            }
            let mut payload = json!({ "boundNodeId": pos[2] });
            if let Some(fb) = fallback_id {
                let norm = if fb.eq_ignore_ascii_case("none") || fb.eq_ignore_ascii_case("clear") {
                    String::new()
                } else {
                    fb
                };
                payload["fallbackNodeId"] = json!(norm);
            }
            let mut relay_hint = String::new();
            if let Some(rl) = relay_id {
                let norm = if rl.eq_ignore_ascii_case("none") || rl.eq_ignore_ascii_case("clear") {
                    relay_hint = "（已清空前置中转）".to_string();
                    String::new()
                } else {
                    relay_hint = format!("（前置中转: {rl}）");
                    rl
                };
                payload["relayNodeId"] = json!(norm);
            }
            let resp = http
                .put(format!("{base_url}/api/seats/{}", encode_segment(&pos[1])))
                .json(&payload)
                .send()
                .await?;
            let status = resp.status();
            let body = resp.text().await?;
            if !status.is_success() {
                let _ = writeln!(stderr, "绑定失败 HTTP {}: {body}", status.as_u16());
                return Ok(1);
            }
            if json_mode {
                let _ = writeln!(stdout, "{}", format_json(&body));
            } else {
                let _ = writeln!(stdout, "已更新 {} -> {}{relay_hint}", pos[1], pos[2]);
            }
            Ok(0)
        }
        "takeover" => {
            if pos.len() < 3 || (pos[2] != "on" && pos[2] != "off") {
                let _ = writeln!(stderr, "用法: aph takeover <seatId> <on|off> [--json]");
                return Ok(2);
            }
            let resp = http
                .post(format!("{base_url}/api/seats/{}/takeover", encode_segment(&pos[1])))
                .json(&json!({ "enabled": pos[2] == "on" }))
                .send()
                .await?;
            let status = resp.status();
            let body = resp.text().await?;
            if !status.is_success() {
                let _ = writeln!(stderr, "接管失败 HTTP {}: {body}", status.as_u16());
                return Ok(1);
            }
            let _ = writeln!(stdout, "{}", if json_mode { format_json(&body) } else { body });
            Ok(0)
        }
        "launch" => {
            if pos.len() < 2 {
                let _ = writeln!(stderr, "用法: aph launch <seatId> [--json]");
                return Ok(2);
            }
            let resp = http
                .post(format!("{base_url}/api/seats/{}/launch", encode_segment(&pos[1])))
                .json(&json!({}))
                .send()
                .await?;
            let status = resp.status();
            let body = resp.text().await?;
            if !status.is_success() {
                let _ = writeln!(stderr, "启动失败 HTTP {}: {body}", status.as_u16());
                return Ok(1);
            }
            let _ = writeln!(stdout, "{}", if json_mode { format_json(&body) } else { body });
            Ok(0)
        }
        "cleanup" => {
            let resp = http
                .post(format!("{base_url}/api/maintenance/cleanup"))
                .json(&json!({}))
                .send()
                .await?;
            let status = resp.status();
            let body = resp.text().await?;
            if !status.is_success() {
                let _ = writeln!(stderr, "清理失败 HTTP {}: {body}", status.as_u16());
                return Ok(1);
            }
            let _ = writeln!(stdout, "{}", if json_mode { format_json(&body) } else { body });
            Ok(0)
        }
        "purity" => {
            let force = pos.iter().any(|x| x == "--force");
            let target = pos.iter().skip(1).find(|x| x.as_str() != "--force");
            let qs = if force { "?force=true" } else { "" };
            let url = match target.map(String::as_str) {
                None | Some("--all") => format!("{base_url}/api/nodes/purity-all{qs}"),
                Some(t) => format!("{base_url}/api/nodes/{}/purity{qs}", encode_segment(t)),
            };
            let resp = http.post(&url).json(&json!({})).send().await?;
            let status = resp.status();
            let body = resp.text().await?;
            if !status.is_success() {
                let _ = writeln!(stderr, "纯净度体检失败 HTTP {}: {body}", status.as_u16());
                return Ok(1);
            }
            let _ = writeln!(stdout, "{}", if json_mode { format_json(&body) } else { body });
            Ok(0)
        }
        "reset-since" => {
            let clear = pos.iter().any(|x| x == "--clear");
            let seat_id = pos.iter().skip(1).find(|x| x.as_str() != "--clear");
            let Some(sid) = seat_id else {
                let _ = writeln!(stderr, "用法: aph reset-since <seatId> [--clear] [--json]");
                return Ok(2);
            };
            let qs = if clear { "?clear=true" } else { "" };
            let resp = http
                .post(format!(
                    "{base_url}/api/stats/quota-reset-since/{}{qs}",
                    encode_segment(sid)
                ))
                .json(&json!({}))
                .send()
                .await?;
            let status = resp.status();
            let body = resp.text().await?;
            if !status.is_success() {
                let _ = writeln!(stderr, "操作失败 HTTP {}: {body}", status.as_u16());
                return Ok(1);
            }
            let _ = writeln!(stdout, "{}", if json_mode { format_json(&body) } else { body });
            Ok(0)
        }
        "update" => {
            let do_upgrade = pos.iter().any(|x| x == "--upgrade");
            let body = if do_upgrade {
                let resp = http
                    .post(format!("{base_url}/api/system/upgrade"))
                    .json(&json!({}))
                    .send()
                    .await?;
                let status = resp.status();
                let txt = resp.text().await?;
                if !status.is_success() {
                    let _ = writeln!(stderr, "触发一键升级失败 HTTP {}: {txt}", status.as_u16());
                    return Ok(1);
                }
                txt
            } else {
                http.get(format!("{base_url}/api/system/update-check?force=true"))
                    .send()
                    .await?
                    .text()
                    .await?
            };
            let _ = writeln!(stdout, "{}", if json_mode { format_json(&body) } else { body });
            Ok(0)
        }
        _ => {
            let _ = writeln!(stderr, "未知命令: {cmd}");
            let _ = writeln!(stdout, "{}", help_text());
            Ok(2)
        }
    }
}

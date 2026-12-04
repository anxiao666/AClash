use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::settings::AppSettings;

static LOCAL_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static DIRECT_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn shared_local_client() -> AppResult<&'static reqwest::Client> {
    if let Some(client) = LOCAL_HTTP_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(16)
        .connect_timeout(Duration::from_secs(3))
        .build()
        .map_err(AppError::from)?;
    let _ = LOCAL_HTTP_CLIENT.set(client);
    Ok(LOCAL_HTTP_CLIENT.get().expect("local http client"))
}

fn shared_direct_client() -> AppResult<&'static reqwest::Client> {
    if let Some(client) = DIRECT_HTTP_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(AppError::from)?;
    let _ = DIRECT_HTTP_CLIENT.set(client);
    Ok(DIRECT_HTTP_CLIENT.get().expect("direct http client"))
}

async fn send_json_with_timeout(
    settings: &AppSettings,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
    timeout_secs: u64,
) -> AppResult<Value> {
    let client = shared_local_client()?;
    let url = format!("{}{}", settings.api_base().trim_end_matches('/'), path);
    let mut req = client
        .request(method, url)
        .timeout(Duration::from_secs(timeout_secs));
    if !settings.secret.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", settings.secret));
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req.send().await?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(AppError::from(format!(
            "mihomo API {path} failed: {status} {text}"
        )));
    }
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn send_json(
    settings: &AppSettings,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> AppResult<Value> {
    send_json_with_timeout(settings, method, path, body, 8).await
}

pub async fn get_version(settings: &AppSettings) -> AppResult<Value> {
    send_json_with_timeout(settings, reqwest::Method::GET, "/version", None, 3).await
}

fn format_host_port(host: &str, port: u16) -> String {
    let h = host.trim();
    let h = if h.is_empty() { "127.0.0.1" } else { h };
    if h.contains(':') && !h.starts_with('[') {
        format!("[{h}]:{port}")
    } else {
        format!("{h}:{port}")
    }
}

/// Query public egress IP. When `via_proxy` is true, go through local mixed-port.
pub async fn fetch_outbound_ip(
    proxy_host: &str,
    mixed_port: u16,
    via_proxy: bool,
) -> AppResult<String> {
    let (client_owned, urls): (Option<reqwest::Client>, &[&str]) = if via_proxy {
        let proxy_url = format!("http://{}", format_host_port(proxy_host, mixed_port));
        let proxy = reqwest::Proxy::all(&proxy_url)
            .map_err(|e| AppError::from(format!("代理设置失败: {e}")))?;
        let client = reqwest::Client::builder()
            .proxy(proxy)
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(6))
            .build()
            .map_err(|e| AppError::from(format!("创建客户端失败: {e}")))?;
        (
            Some(client),
            &[
                "https://api.ipify.org",
                "https://api.ip.sb/ip",
                "https://ifconfig.me/ip",
            ],
        )
    } else {
        // Prefer fast CN-reachable plain-text IP echo endpoints first for direct egress.
        (
            None,
            &[
                "https://myip.ipip.net/s",
                "https://4.ipw.cn",
                "https://api.ipify.org",
                "https://api.ip.sb/ip",
            ],
        )
    };
    let client: &reqwest::Client = match client_owned.as_ref() {
        Some(c) => c,
        None => shared_direct_client()?,
    };

    let mut last_err = String::from("查询出口 IP 失败");
    for url in urls {
        match client.get(*url).send().await {
            Ok(resp) if resp.status().is_success() => {
                let text = resp.text().await.unwrap_or_default();
                let ip = text.trim().trim_matches('"').to_string();
                if ip.parse::<std::net::IpAddr>().is_ok() {
                    return Ok(ip);
                }
                last_err = format!("无效响应: {text}");
            }
            Ok(resp) => {
                last_err = format!("{url} -> {}", resp.status());
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }
    Err(AppError::from(last_err))
}

/// Best-effort LAN IPv4 (skip loopback / link-local).
pub fn local_ipv4() -> Option<String> {
    use std::net::{IpAddr, UdpSocket};
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // No packets are sent; OS picks the interface used to reach a public address.
    socket.connect("8.8.8.8:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => Some(ip.to_string()),
        _ => None,
    }
}

pub async fn get_proxies(settings: &AppSettings) -> AppResult<Value> {
    send_json(settings, reqwest::Method::GET, "/proxies", None).await
}

pub async fn get_rules(settings: &AppSettings) -> AppResult<Value> {
    send_json(settings, reqwest::Method::GET, "/rules", None).await
}

pub async fn select_proxy(settings: &AppSettings, group: &str, name: &str) -> AppResult<()> {
    let path = format!("/proxies/{}", urlencoding_path(group));
    send_json(
        settings,
        reqwest::Method::PUT,
        &path,
        Some(serde_json::json!({ "name": name })),
    )
    .await?;
    Ok(())
}

pub async fn get_connections(settings: &AppSettings) -> AppResult<Value> {
    send_json(settings, reqwest::Method::GET, "/connections", None).await
}

pub async fn close_all_connections(settings: &AppSettings) -> AppResult<()> {
    send_json(settings, reqwest::Method::DELETE, "/connections", None).await?;
    Ok(())
}

pub async fn close_connection(settings: &AppSettings, id: &str) -> AppResult<()> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(AppError::from("连接 ID 不能为空"));
    }
    let path = format!("/connections/{}", urlencoding_path(trimmed));
    send_json_with_timeout(settings, reqwest::Method::DELETE, &path, None, 5).await?;
    Ok(())
}

/// Close only active connections routed through `group` (e.g. "PROXY"),
/// preserving company VPN and direct connections.
pub async fn close_connections_for_group(settings: &AppSettings, group: &str) -> AppResult<()> {
    let snapshot = get_connections(settings).await?;
    let Some(conns) = snapshot.get("connections").and_then(|v| v.as_array()) else {
        return Ok(());
    };
    let mut ids = Vec::new();
    for conn in conns {
        let matched = conn
            .get("chains")
            .and_then(|v| v.as_array())
            .map(|chains| chains.iter().any(|c| c.as_str() == Some(group)))
            .unwrap_or(false);
        if matched {
            if let Some(id) = conn.get("id").and_then(|v| v.as_str()) {
                ids.push(id.to_string());
            }
        }
    }
    for id in ids {
        let path = format!("/connections/{}", urlencoding_path(&id));
        let _ = send_json_with_timeout(settings, reqwest::Method::DELETE, &path, None, 3).await;
    }
    Ok(())
}

pub async fn proxy_delay(
    settings: &AppSettings,
    name: &str,
    timeout_ms: u64,
    test_url: Option<&str>,
) -> AppResult<u32> {
    let url = test_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://www.gstatic.com/generate_204");
    let path = format!(
        "/proxies/{}/delay?timeout={}&url={}",
        urlencoding_path(name),
        timeout_ms,
        urlencoding_path(url)
    );
    let timeout_secs = (timeout_ms / 1000).saturating_add(5).max(8);
    let value =
        send_json_with_timeout(settings, reqwest::Method::GET, &path, None, timeout_secs).await?;
    let delay = value.get("delay").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    if delay == 0 {
        return Err(AppError::from("测速超时或节点不可用"));
    }
    Ok(delay)
}

fn urlencoding_path(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

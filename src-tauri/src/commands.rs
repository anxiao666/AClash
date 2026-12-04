use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::airport;
use crate::api;
use crate::company;
use crate::elevated;
use crate::error::{AppError, AppResult};
use crate::paths;
use crate::process::{self, CoreState};
use crate::settings::{normalize_rule_type, AirportProfile, AppSettings, CustomRule};
use crate::state::SettingsState;
use crate::sysproxy;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPayload {
    pub running: bool,
    pub starting: bool,
    pub elevated: bool,
    pub tun_enabled: bool,
    pub proxy_enabled: bool,
    pub proxy_mode: String,
    pub system_proxy: bool,
    pub mixed_port: u16,
    pub external_controller: String,
    pub mixed_port_bound: bool,
    /// WireGuard keys imported (may be disabled).
    pub company_imported: bool,
    /// Company VPN currently enabled in profile.
    pub company_enabled: bool,
    pub airport_configured: bool,
    pub airport_count: usize,
    pub selected_proxy: Option<String>,
    pub data_dir: String,
    pub version: Option<serde_json::Value>,
    pub memory_bytes: Option<u64>,
    pub last_error: Option<String>,
    pub startup_notice: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPayload {
    pub settings: AppSettings,
    pub company: Option<company::CompanyMeta>,
    pub elevated: bool,
}

fn with_settings_mut<F, T>(state: &SettingsState, f: F) -> AppResult<T>
where
    F: FnOnce(&mut AppSettings) -> AppResult<T>,
{
    let mut guard = state
        .0
        .lock()
        .map_err(|_| AppError::from("settings lock poisoned"))?;
    let result = f(&mut guard)?;
    guard.save()?;
    Ok(result)
}

fn read_settings(state: &SettingsState) -> AppResult<AppSettings> {
    let guard = state
        .0
        .lock()
        .map_err(|_| AppError::from("settings lock poisoned"))?;
    Ok(guard.clone())
}

async fn build_status(app: &AppHandle) -> AppResult<StatusPayload> {
    let settings_state = app.state::<SettingsState>();
    let core = app.state::<CoreState>();
    let settings = read_settings(&settings_state)?;
    let starting = process::is_starting(&core);
    let running = process::is_running(&core);
    let version = if running && !starting {
        api::get_version(&settings).await.ok()
    } else {
        None
    };
    let airport_count = settings.airports.len();
    let airport_configured = settings.enabled_airports().iter().any(|a| {
        paths::airport_profile_cache_path(&a.id)
            .map(|p| p.exists())
            .unwrap_or(false)
    });

    // Avoid spawning `netstat -ano` on every 2s UI status poll: if our child is alive
    // and its controller API responded to `/version`, mixed-port is already active.
    let mixed_port_bound = running && !starting && version.is_some();

    Ok(StatusPayload {
        running,
        starting,
        elevated: elevated::is_elevated(),
        tun_enabled: settings.tun_enabled,
        proxy_enabled: settings.proxy_enabled,
        proxy_mode: settings.proxy_mode.clone(),
        system_proxy: settings.system_proxy_active(),
        mixed_port: settings.mixed_port,
        external_controller: settings.external_controller.clone(),
        mixed_port_bound,
        company_imported: company::load_configured()?.is_some(),
        company_enabled: company::load_enabled()?.is_some(),
        airport_configured,
        airport_count,
        selected_proxy: settings.selected_proxy.clone(),
        data_dir: paths::data_dir()?.to_string_lossy().to_string(),
        version,
        memory_bytes: process::core_memory_bytes(&core),
        last_error: process::last_error(&core),
        startup_notice: process::take_startup_notice(&core),
    })
}

fn apply_takeover(settings: &AppSettings) -> AppResult<()> {
    let company_cidrs = company::load_enabled()
        .ok()
        .flatten()
        .map(|c| c.cidrs)
        .unwrap_or_default();
    sysproxy::set_enabled_with_options(
        settings.system_proxy_active(),
        &settings.local_proxy_host(),
        settings.mixed_port,
        &company_cidrs,
    )
}

async fn apply_proxy_transition<F>(
    app: &AppHandle,
    settings_state: &SettingsState,
    mutate: F,
) -> AppResult<StatusPayload>
where
    F: FnOnce(&mut AppSettings) -> AppResult<()>,
{
    let core = app.state::<CoreState>();
    let lock = core.lifecycle.lock().await;

    let before = read_settings(settings_state)?;
    let mut next = before.clone();
    mutate(&mut next)?;
    next.sync_tun_flag();

    if next.tun_enabled && !elevated::is_elevated() {
        return Err(AppError::from(
            "开启 TUN 需要管理员权限，请以管理员身份重新启动 AClash。",
        ));
    }

    let running = process::is_running(&core);
    if next.proxy_enabled {
        if before.tun_enabled != next.tun_enabled {
            process::restart_core_locked(app, &next, Some(&before), &lock).await?;
        } else if !running {
            process::start_core_locked(app, &next, &lock).await?;
        }
    } else if running && before.tun_enabled != next.tun_enabled {
        // Leaving TUN while core is running: restart core so the TUN adapter is torn down.
        process::restart_core_locked(app, &next, Some(&before), &lock).await?;
    }

    with_settings_mut(settings_state, |s| {
        s.proxy_enabled = next.proxy_enabled;
        s.proxy_mode = next.proxy_mode.clone();
        s.sync_tun_flag();
        Ok(())
    })?;
    let committed = read_settings(settings_state)?;
    apply_takeover(&committed)?;
    crate::sync_tray_icon(app, committed.proxy_enabled);
    drop(lock);
    build_status(app).await
}

#[tauri::command]
pub async fn get_status(app: AppHandle) -> AppResult<StatusPayload> {
    build_status(&app).await
}

#[tauri::command]
pub async fn get_settings(settings_state: State<'_, SettingsState>) -> AppResult<SettingsPayload> {
    let settings = read_settings(&settings_state)?;
    let company = company::load_configured()?.map(|p| company::CompanyMeta::from(&p));
    Ok(SettingsPayload {
        settings,
        company,
        elevated: elevated::is_elevated(),
    })
}

#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    patch: AppSettings,
) -> AppResult<SettingsPayload> {
    let core = app.state::<CoreState>();
    let lock = core.lifecycle.lock().await;

    // Read `before` inside the lifecycle lock so concurrent tray/rule changes are never clobbered.
    let before = read_settings(&settings_state)?;
    let old_tun = before.tun_enabled;

    let mut next = before.clone();
    let secret = if patch.secret.trim().is_empty() {
        before.secret.clone()
    } else {
        patch.secret.clone()
    };
    next.mixed_port = patch.mixed_port;
    next.socks_port = patch.socks_port;
    next.http_port = patch.http_port;
    next.external_controller = patch.external_controller.trim().to_string();
    next.secret = secret;
    next.allow_lan = patch.allow_lan;
    next.ipv6 = patch.ipv6;
    next.bind_address = patch.bind_address.trim().to_string();
    next.normalize_policies();
    next.sync_tun_flag();

    process::validate_bind_address(&next.bind_address)?;
    process::validate_ports_distinct(&next)?;
    if next.tun_enabled && !elevated::is_elevated() {
        return Err(AppError::from(
            "开启 TUN 需要管理员权限，请以管理员身份重新启动 AClash。",
        ));
    }

    let kernel_changed = before.mixed_port != next.mixed_port
        || before.socks_port != next.socks_port
        || before.http_port != next.http_port
        || before.external_controller != next.external_controller
        || before.secret != next.secret
        || before.allow_lan != next.allow_lan
        || before.ipv6 != next.ipv6
        || before.bind_address != next.bind_address;
    let core_healthy = process::is_running(&core)
        && process::mixed_port_owned_by_core_async(&app, before.mixed_port).await;

    if old_tun != next.tun_enabled || kernel_changed || !core_healthy {
        // User-picked ports: do not silently relocate; automatically roll back core on failure.
        let _ = process::restart_core_with_ports_locked(&app, &mut next, Some(&before), false, &lock)
            .await?;
    } else {
        process::reload_config_locked(&app, &next, &lock).await?;
    }

    // Core is now healthy on `next`: commit settings and update system proxy atomically.
    with_settings_mut(&settings_state, |settings| {
        settings.mixed_port = next.mixed_port;
        settings.socks_port = next.socks_port;
        settings.http_port = next.http_port;
        settings.external_controller = next.external_controller.clone();
        settings.secret = next.secret.clone();
        settings.allow_lan = next.allow_lan;
        settings.ipv6 = next.ipv6;
        settings.bind_address = next.bind_address.clone();
        settings.normalize_policies();
        settings.sync_tun_flag();
        Ok(())
    })?;
    let committed = read_settings(&settings_state)?;
    apply_takeover(&committed)?;
    drop(lock);
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn start_core(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
) -> AppResult<StatusPayload> {
    let core = app.state::<CoreState>();
    let lock = core.lifecycle.lock().await;

    let mut settings = read_settings(&settings_state)?;
    if settings.tun_enabled && !elevated::is_elevated() {
        return Err(AppError::from(
            "开启 TUN 需要管理员权限，请以管理员身份重新启动 AClash。",
        ));
    }
    let changed = process::start_core_with_ports_locked(&app, &mut settings, true, &lock).await?;
    if changed {
        with_settings_mut(&settings_state, |s| {
            s.mixed_port = settings.mixed_port;
            s.socks_port = settings.socks_port;
            s.http_port = settings.http_port;
            s.external_controller = settings.external_controller.clone();
            Ok(())
        })?;
    }
    let settings = read_settings(&settings_state)?;
    let _ = apply_takeover(&settings);
    crate::sync_tray_icon(&app, settings.proxy_enabled);
    drop(lock);
    build_status(&app).await
}

#[tauri::command]
pub async fn stop_core(app: AppHandle) -> AppResult<StatusPayload> {
    let _ = sysproxy::disable();
    process::stop_core(&app).await?;
    crate::sync_tray_icon(&app, false);
    build_status(&app).await
}

#[tauri::command]
pub async fn restart_core(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
) -> AppResult<StatusPayload> {
    let core = app.state::<CoreState>();
    let lock = core.lifecycle.lock().await;

    let before = read_settings(&settings_state)?;
    let mut settings = before.clone();
    if settings.tun_enabled && !elevated::is_elevated() {
        return Err(AppError::from(
            "开启 TUN 需要管理员权限，请以管理员身份重新启动 AClash。",
        ));
    }
    let changed =
        process::restart_core_with_ports_locked(&app, &mut settings, Some(&before), true, &lock)
            .await?;
    if changed {
        with_settings_mut(&settings_state, |s| {
            s.mixed_port = settings.mixed_port;
            s.socks_port = settings.socks_port;
            s.http_port = settings.http_port;
            s.external_controller = settings.external_controller.clone();
            Ok(())
        })?;
    }
    let settings = read_settings(&settings_state)?;
    let _ = apply_takeover(&settings);
    crate::sync_tray_icon(&app, settings.proxy_enabled);
    drop(lock);
    build_status(&app).await
}

#[tauri::command]
pub async fn set_proxy_enabled(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    enabled: bool,
) -> AppResult<StatusPayload> {
    apply_proxy_transition(&app, &settings_state, |settings| {
        if enabled && settings.proxy_mode == "tun" && !elevated::is_elevated() {
            return Err(AppError::from(
                "开启 TUN 需要管理员权限，请以管理员身份重新启动 AClash。",
            ));
        }
        settings.proxy_enabled = enabled;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_proxy_mode(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    mode: String,
) -> AppResult<StatusPayload> {
    let mode = mode.trim().to_ascii_lowercase();
    if mode != "system" && mode != "tun" {
        return Err(AppError::from("代理模式仅支持 system / tun"));
    }
    apply_proxy_transition(&app, &settings_state, |settings| {
        if mode == "tun" && settings.proxy_enabled && !elevated::is_elevated() {
            return Err(AppError::from(
                "开启 TUN 需要管理员权限，请以管理员身份重新启动 AClash。",
            ));
        }
        settings.proxy_mode = mode;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_tun(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    enabled: bool,
) -> AppResult<StatusPayload> {
    if enabled && !elevated::is_elevated() {
        return Err(AppError::from(
            "开启 TUN 需要管理员权限，请以管理员身份重新启动 AClash。",
        ));
    }
    apply_proxy_transition(&app, &settings_state, |settings| {
        if enabled {
            settings.proxy_enabled = true;
            settings.proxy_mode = "tun".into();
        } else {
            settings.proxy_mode = "system".into();
        }
        Ok(())
    })
    .await
}

fn sync_selected_proxy(settings: &mut AppSettings, names: &[String]) {
    if settings
        .selected_proxy
        .as_ref()
        .map(|n| !names.iter().any(|x| x == n))
        .unwrap_or(true)
    {
        settings.selected_proxy = names.first().cloned();
    }
}

async fn refresh_selected_after_airports(
    app: &AppHandle,
    settings_state: &SettingsState,
) -> AppResult<()> {
    let settings = read_settings(settings_state)?;
    let proxies = airport::collect_enabled_proxies(&settings)?;
    let names = airport::proxy_names(&proxies);
    with_settings_mut(settings_state, |settings| {
        sync_selected_proxy(settings, &names);
        Ok(())
    })?;
    let settings = read_settings(settings_state)?;
    process::reload_config(app, &settings).await
}

#[tauri::command]
pub async fn add_airport_url(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    url: String,
    name: Option<String>,
) -> AppResult<SettingsPayload> {
    let url = url.trim().to_string();
    if url.is_empty() {
        return Err(AppError::from("机场订阅链接为空"));
    }
    let (yaml, info) = airport::fetch_subscription(&url).await?;
    let proxies = airport::extract_proxies(&yaml)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    airport::save_profile_cache(&id, &yaml)?;

    with_settings_mut(&settings_state, |settings| {
        let profile_name = name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .or_else(|| airport::guess_name_from_url(&url))
            .unwrap_or_else(|| airport::default_profile_name(settings, None));
        settings.airports.push(AirportProfile {
            id,
            name: profile_name,
            url,
            file_name: None,
            enabled: true,
            updated_at: chrono::Local::now().to_rfc3339(),
            node_count: proxies.len(),
            upload: info.upload,
            download: info.download,
            total: info.total,
            expire: info.expire,
        });
        Ok(())
    })?;

    refresh_selected_after_airports(&app, &settings_state).await?;
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn add_airport_file(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    path: String,
    name: Option<String>,
) -> AppResult<SettingsPayload> {
    let bytes = std::fs::read(&path)?;
    let yaml = airport::decode_subscription_bytes(&bytes)?;
    let proxies = airport::extract_proxies(&yaml)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    airport::save_profile_cache(&id, &yaml)?;
    let file_name = std::path::Path::new(&path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string());

    with_settings_mut(&settings_state, |settings| {
        let profile_name = name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .or_else(|| file_name.clone())
            .unwrap_or_else(|| airport::default_profile_name(settings, None));
        settings.airports.push(AirportProfile {
            id,
            name: profile_name,
            url: String::new(),
            file_name,
            enabled: true,
            updated_at: chrono::Local::now().to_rfc3339(),
            node_count: proxies.len(),
            upload: 0,
            download: 0,
            total: 0,
            expire: None,
        });
        Ok(())
    })?;

    refresh_selected_after_airports(&app, &settings_state).await?;
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn update_airport(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    id: Option<String>,
) -> AppResult<SettingsPayload> {
    let settings = read_settings(&settings_state)?;
    let targets: Vec<AirportProfile> = if let Some(id) = id {
        settings
            .airports
            .iter()
            .filter(|a| a.id == id)
            .cloned()
            .collect()
    } else {
        settings
            .airports
            .iter()
            .filter(|a| !a.url.trim().is_empty())
            .cloned()
            .collect()
    };

    if targets.is_empty() {
        return Err(AppError::from("没有可更新的机场订阅（需要带 URL 的配置）"));
    }

    let mut updated_any = false;
    let mut errors: Vec<String> = Vec::new();

    for profile in targets {
        let fetched = match airport::fetch_subscription(&profile.url).await {
            Ok(res) => res,
            Err(e) => {
                errors.push(format!("{}：{}", profile.name, e));
                continue;
            }
        };
        let (yaml, info) = fetched;
        let proxies = match airport::extract_proxies(&yaml) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("{}：{}", profile.name, e));
                continue;
            }
        };
        if let Err(e) = airport::save_profile_cache(&profile.id, &yaml) {
            errors.push(format!("{}：{}", profile.name, e));
            continue;
        }
        with_settings_mut(&settings_state, |settings| {
            if let Some(item) = settings.airports.iter_mut().find(|a| a.id == profile.id) {
                item.node_count = proxies.len();
                item.updated_at = chrono::Local::now().to_rfc3339();
                item.upload = info.upload;
                item.download = info.download;
                item.total = info.total;
                item.expire = info.expire;
            }
            Ok(())
        })?;
        updated_any = true;
    }

    if updated_any {
        refresh_selected_after_airports(&app, &settings_state).await?;
    }
    if !errors.is_empty() {
        return Err(AppError::from(format!(
            "部分订阅更新失败：{}",
            errors.join("；")
        )));
    }
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn remove_airport(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    id: String,
) -> AppResult<SettingsPayload> {
    airport::remove_profile_cache(&id)?;
    with_settings_mut(&settings_state, |settings| {
        settings.airports.retain(|a| a.id != id);
        Ok(())
    })?;
    refresh_selected_after_airports(&app, &settings_state).await?;
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn set_airport_enabled(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    id: String,
    enabled: bool,
) -> AppResult<SettingsPayload> {
    with_settings_mut(&settings_state, |settings| {
        if let Some(item) = settings.airports.iter_mut().find(|a| a.id == id) {
            item.enabled = enabled;
        }
        Ok(())
    })?;
    refresh_selected_after_airports(&app, &settings_state).await?;
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn rename_airport(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    id: String,
    name: String,
) -> AppResult<SettingsPayload> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::from("机场名称不能为空"));
    }
    with_settings_mut(&settings_state, |settings| {
        if let Some(item) = settings.airports.iter_mut().find(|a| a.id == id) {
            item.name = name;
        }
        Ok(())
    })?;
    refresh_selected_after_airports(&app, &settings_state).await?;
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn enable_company_from_conf(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    conf_text: String,
) -> AppResult<SettingsPayload> {
    let profile = company::enable_from_conf(&conf_text)?;
    commit_company_profile(&app, settings_state, &profile).await
}

#[tauri::command]
pub async fn enable_company_from_file(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    path: String,
) -> AppResult<SettingsPayload> {
    let profile = company::enable_from_file(&path)?;
    commit_company_profile(&app, settings_state, &profile).await
}

async fn commit_company_profile(
    app: &AppHandle,
    settings_state: State<'_, SettingsState>,
    profile: &company::CompanyProfile,
) -> AppResult<SettingsPayload> {
    with_settings_mut(&settings_state, |settings| {
        settings.company_imported = true;
        settings.company_domains = if profile.domain.trim().is_empty() {
            Vec::new()
        } else {
            vec![profile.domain.clone()]
        };
        settings.company_cidrs_override = profile.cidrs.clone();
        settings.policy_company = profile.name.clone();
        Ok(())
    })?;
    let settings = read_settings(&settings_state)?;
    // Hot reload — full restart_core recreates TUN and can leave WG stuck.
    process::reload_config(app, &settings).await?;
    let _ = apply_takeover(&settings);
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn set_company_enabled(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    enabled: bool,
) -> AppResult<SettingsPayload> {
    let profile = company::set_enabled(enabled)?;
    with_settings_mut(&settings_state, |settings| {
        // Keep "imported" true while keys remain on disk.
        settings.company_imported = company::has_keys(&profile);
        if enabled {
            settings.company_domains = if profile.domain.trim().is_empty() {
                Vec::new()
            } else {
                vec![profile.domain.clone()]
            };
            settings.company_cidrs_override = profile.cidrs.clone();
            if settings.policy_company.trim().is_empty() {
                settings.policy_company = profile.name.clone();
            }
        }
        Ok(())
    })?;
    let settings = read_settings(&settings_state)?;
    process::reload_config(&app, &settings).await?;
    let _ = apply_takeover(&settings);
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn clear_company_wg(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
) -> AppResult<SettingsPayload> {
    company::clear_profile()?;
    with_settings_mut(&settings_state, |settings| {
        settings.company_imported = false;
        settings.policy_company.clear();
        Ok(())
    })?;
    let settings = read_settings(&settings_state)?;
    process::reload_config(&app, &settings).await?;
    let _ = apply_takeover(&settings);
    get_settings(settings_state).await
}

#[tauri::command]
pub async fn get_company_profile() -> AppResult<company::CompanyProfile> {
    company::load_profile()
}

#[tauri::command]
pub async fn get_proxy_group(
    settings_state: State<'_, SettingsState>,
) -> AppResult<serde_json::Value> {
    let settings = read_settings(&settings_state)?;
    let proxies = api::get_proxies(&settings).await?;
    Ok(proxies
        .pointer("/proxies/PROXY")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AirportNodes {
    pub id: String,
    pub nodes: Vec<String>,
}

#[tauri::command]
pub async fn list_airport_nodes(
    settings_state: State<'_, SettingsState>,
) -> AppResult<Vec<AirportNodes>> {
    let settings = read_settings(&settings_state)?;
    Ok(airport::nodes_by_airport(&settings)?
        .into_iter()
        .map(|(id, nodes)| AirportNodes { id, nodes })
        .collect())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleListItem {
    pub id: Option<String>,
    pub rule_type: String,
    pub payload: String,
    pub proxy: String,
    pub enabled: bool,
    pub custom: bool,
    /// custom | main | internal
    pub group: String,
    pub size: Option<i64>,
}

fn is_internal_noise_rule(rule_type: &str, payload: &str) -> bool {
    let typ = rule_type
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect::<String>();
    let payload_l = payload.trim().to_ascii_lowercase();
    if typ == "and" {
        return true;
    }
    const IP_ECHO: &[&str] = &[
        "ipify.org",
        "ip.sb",
        "ifconfig.me",
        "ipinfo.io",
        "icanhazip.com",
    ];
    if IP_ECHO
        .iter()
        .any(|h| payload_l == *h || payload_l.ends_with(&format!(".{h}")))
    {
        return true;
    }
    const PRIVATE_CIDRS: &[&str] = &[
        "0.0.0.0/8",
        "10.0.0.0/8",
        "127.0.0.0/8",
        "169.254.0.0/16",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "224.0.0.0/4",
        "240.0.0.0/4",
    ];
    if (typ == "ipcidr" || typ == "ipcidr6") && PRIVATE_CIDRS.iter().any(|c| payload_l == *c) {
        return true;
    }
    false
}

fn rule_group(custom: bool, rule_type: &str, payload: &str) -> String {
    if custom {
        return "custom".into();
    }
    if is_internal_noise_rule(rule_type, payload) {
        return "internal".into();
    }
    "main".into()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RulesPayload {
    pub items: Vec<RuleListItem>,
    pub targets: Vec<String>,
}

fn rule_targets(settings: &AppSettings, company_name: Option<&str>) -> Vec<String> {
    use crate::settings::{POLICY_COMPANY, POLICY_DOMESTIC, POLICY_FINAL, POLICY_FOREIGN};
    let mut targets = vec![
        "DIRECT".into(),
        "PROXY".into(),
        POLICY_DOMESTIC.into(),
        POLICY_FOREIGN.into(),
        POLICY_FINAL.into(),
        "REJECT".into(),
    ];
    if let Some(name) = company_name {
        targets.insert(2, POLICY_COMPANY.into());
        if !targets.iter().any(|t| t == name) {
            targets.push(name.to_string());
        }
    }
    if let Some(sel) = &settings.selected_proxy {
        if !sel.is_empty() && !targets.iter().any(|t| t == sel) {
            targets.push(sel.clone());
        }
    }
    targets
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyGroupState {
    pub name: String,
    pub now: String,
    pub all: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyGroupsPayload {
    pub company: Option<PolicyGroupState>,
    pub domestic: PolicyGroupState,
    pub foreign: PolicyGroupState,
    pub final_group: PolicyGroupState,
}

fn read_policy_group(
    proxies: &serde_json::Value,
    name: &str,
    fallback_now: &str,
    fallback_all: &[&str],
) -> PolicyGroupState {
    let path = format!("/proxies/{name}");
    let now = proxies
        .pointer(&format!("{path}/now"))
        .and_then(|v| v.as_str())
        .unwrap_or(fallback_now)
        .to_string();
    let all = proxies
        .pointer(&format!("{path}/all"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| fallback_all.iter().map(|s| (*s).to_string()).collect());
    PolicyGroupState {
        name: name.into(),
        now,
        all,
    }
}

#[tauri::command]
pub async fn get_policy_groups(
    settings_state: State<'_, SettingsState>,
) -> AppResult<PolicyGroupsPayload> {
    use crate::settings::{POLICY_COMPANY, POLICY_DOMESTIC, POLICY_FINAL, POLICY_FOREIGN};
    let settings = read_settings(&settings_state)?;
    let company = company::load_enabled()?;
    let proxies = api::get_proxies(&settings)
        .await
        .unwrap_or(serde_json::Value::Null);
    let company_state = company.as_ref().map(|c| {
        let fallback = if settings.policy_company.trim().is_empty() {
            c.name.as_str()
        } else {
            settings.policy_company.as_str()
        };
        read_policy_group(
            &proxies,
            POLICY_COMPANY,
            fallback,
            &[c.name.as_str(), "DIRECT", "PROXY"],
        )
    });
    Ok(PolicyGroupsPayload {
        company: company_state,
        domestic: read_policy_group(
            &proxies,
            POLICY_DOMESTIC,
            &settings.policy_domestic,
            &["DIRECT", "PROXY"],
        ),
        foreign: read_policy_group(
            &proxies,
            POLICY_FOREIGN,
            &settings.policy_foreign,
            &["PROXY", "DIRECT"],
        ),
        final_group: read_policy_group(
            &proxies,
            POLICY_FINAL,
            &settings.policy_final,
            &["PROXY", "DIRECT"],
        ),
    })
}

#[tauri::command]
pub async fn set_policy_group(
    settings_state: State<'_, SettingsState>,
    group: String,
    selected: String,
) -> AppResult<PolicyGroupsPayload> {
    use crate::settings::{POLICY_COMPANY, POLICY_DOMESTIC, POLICY_FINAL, POLICY_FOREIGN};
    let group = group.trim().to_string();
    let selected_raw = selected.trim().to_string();
    if selected_raw.is_empty() {
        return Err(AppError::from("出站不能为空"));
    }

    let mut company_fallback: Option<String> = None;
    let selected = match group.as_str() {
        POLICY_COMPANY => {
            let company =
                company::load_enabled()?.ok_or_else(|| AppError::from("未启用公司 VPN"))?;
            let allowed = [company.name.as_str(), "DIRECT", "PROXY"];
            if !allowed.iter().any(|a| *a == selected_raw) {
                return Err(AppError::from("公司策略仅支持：公司节点 / DIRECT / PROXY"));
            }
            company_fallback = Some(company.name);
            selected_raw.clone()
        }
        POLICY_DOMESTIC | POLICY_FOREIGN | POLICY_FINAL => {
            if selected_raw.eq_ignore_ascii_case("DIRECT") {
                "DIRECT".into()
            } else if selected_raw.eq_ignore_ascii_case("PROXY") {
                "PROXY".into()
            } else {
                return Err(AppError::from("该策略组仅支持：DIRECT / PROXY"));
            }
        }
        _ => return Err(AppError::from("策略组仅支持：公司 / 国内 / 国外 / Final")),
    };

    let settings = read_settings(&settings_state)?;
    let previous = match group.as_str() {
        POLICY_COMPANY => {
            if settings.policy_company.trim().is_empty() {
                company_fallback.unwrap_or_else(|| "DIRECT".into())
            } else {
                settings.policy_company.clone()
            }
        }
        POLICY_DOMESTIC => settings.policy_domestic.clone(),
        POLICY_FOREIGN => settings.policy_foreign.clone(),
        POLICY_FINAL => settings.policy_final.clone(),
        _ => String::new(),
    };
    api::select_proxy(&settings, &group, &selected).await?;
    if let Err(e) = with_settings_mut(&settings_state, |settings| {
        match group.as_str() {
            POLICY_COMPANY => settings.policy_company = selected.clone(),
            POLICY_DOMESTIC => settings.policy_domestic = selected.clone(),
            POLICY_FOREIGN => settings.policy_foreign = selected.clone(),
            POLICY_FINAL => settings.policy_final = selected.clone(),
            _ => {}
        }
        settings.normalize_policies();
        Ok(())
    }) {
        let settings = read_settings(&settings_state)?;
        let _ = api::select_proxy(&settings, &group, &previous).await;
        return Err(e);
    }
    get_policy_groups(settings_state).await
}

#[tauri::command]
pub async fn get_rules(settings_state: State<'_, SettingsState>) -> AppResult<RulesPayload> {
    let settings = read_settings(&settings_state)?;
    let company = company::load_enabled()?;
    let company_name = company.as_ref().map(|c| c.name.as_str());
    let mut targets = rule_targets(&settings, company_name);

    // Include current PROXY members so a domain can be pinned to a node.
    if let Ok(proxies) = api::get_proxies(&settings).await {
        if let Some(all) = proxies
            .pointer("/proxies/PROXY/all")
            .and_then(|v| v.as_array())
        {
            for item in all {
                if let Some(name) = item.as_str() {
                    if name != "DIRECT" && name != "REJECT" && !targets.iter().any(|t| t == name) {
                        targets.push(name.to_string());
                    }
                }
            }
        }
    }

    let mut items: Vec<RuleListItem> = settings
        .custom_rules
        .iter()
        .map(|r| RuleListItem {
            id: Some(r.id.clone()),
            rule_type: r.rule_type.clone(),
            payload: r.payload.clone(),
            proxy: r.target.clone(),
            enabled: r.enabled,
            custom: true,
            group: "custom".into(),
            size: None,
        })
        .collect();

    if let Ok(runtime) = api::get_rules(&settings).await {
        if let Some(arr) = runtime.get("rules").and_then(|v| v.as_array()) {
            for rule in arr {
                let rule_type = rule
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let payload = rule
                    .get("payload")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let proxy = rule
                    .get("proxy")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let size = rule.get("size").and_then(|v| v.as_i64());
                // Skip runtime rows that duplicate an enabled custom rule.
                let dup = settings.custom_rules.iter().any(|c| {
                    c.enabled
                        && c.target == proxy
                        && normalize_rule_type(&c.rule_type) == normalize_rule_type(&rule_type)
                        && normalized_rule_payload(&c.rule_type, &c.payload)
                            == normalized_rule_payload(&rule_type, &payload)
                });
                if dup {
                    continue;
                }
                let group = rule_group(false, &rule_type, &payload);
                items.push(RuleListItem {
                    id: None,
                    rule_type,
                    payload,
                    proxy,
                    enabled: true,
                    custom: false,
                    group,
                    size,
                });
            }
        }
    }

    Ok(RulesPayload { items, targets })
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomRuleInput {
    pub rule_type: String,
    pub payload: String,
    pub target: String,
    pub enabled: Option<bool>,
}

fn canonical_ipv4_cidr(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    let (ip_str, prefix) = match trimmed.split_once('/') {
        Some((ip, p)) => (
            ip.trim(),
            p.trim()
                .parse::<u32>()
                .map_err(|_| AppError::from("IP-CIDR 掩码无效（需为 0–32）"))?,
        ),
        None => (trimmed, 32),
    };
    if prefix > 32 {
        return Err(AppError::from("IP-CIDR 掩码需在 0–32 之间"));
    }
    let ip: std::net::Ipv4Addr = ip_str
        .parse()
        .map_err(|_| AppError::from("IP-CIDR 地址格式无效，例如 10.0.0.0/24"))?;
    let mask = if prefix == 0 {
        0u32
    } else {
        !0u32 << (32 - prefix)
    };
    let net = std::net::Ipv4Addr::from(u32::from(ip) & mask);
    Ok(format!("{net}/{prefix}"))
}

fn canonical_ipv6_cidr(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    let (ip_str, prefix) = match trimmed.split_once('/') {
        Some((ip, p)) => (
            ip.trim(),
            p.trim()
                .parse::<u32>()
                .map_err(|_| AppError::from("IP-CIDR6 掩码无效（需为 0–128）"))?,
        ),
        None => (trimmed, 128),
    };
    if prefix > 128 {
        return Err(AppError::from("IP-CIDR6 掩码需在 0–128 之间"));
    }
    let ip: std::net::Ipv6Addr = ip_str
        .parse()
        .map_err(|_| AppError::from("IP-CIDR6 地址格式无效，例如 2001:db8::/32"))?;
    let mask = if prefix == 0 {
        0u128
    } else {
        !0u128 << (128 - prefix)
    };
    let net = std::net::Ipv6Addr::from(u128::from(ip) & mask);
    Ok(format!("{net}/{prefix}"))
}

fn validate_custom_rule_payload(rule_type: &str, raw: &str) -> AppResult<String> {
    let payload = raw.trim();
    if payload.is_empty() {
        return Err(AppError::from("地址/匹配内容不能为空"));
    }
    if payload.contains(',')
        || payload.contains('\n')
        || payload.contains('\r')
        || payload.chars().any(char::is_whitespace)
    {
        return Err(AppError::from("匹配内容不能包含逗号、空格或换行"));
    }
    match rule_type {
        "DOMAIN" | "DOMAIN-SUFFIX" => {
            if payload.contains("://") || payload.contains('/') || payload.contains(':') {
                return Err(AppError::from(
                    "域名规则只需填写域名本身（不要包含 http://、路径或端口）",
                ));
            }
            let cleaned = payload.trim_start_matches('.').to_ascii_lowercase();
            if cleaned.is_empty()
                || cleaned.ends_with('.')
                || !cleaned.contains('.')
                || cleaned.contains("..")
                || !cleaned
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
            {
                return Err(AppError::from("域名格式无效，例如 google.com"));
            }
            Ok(cleaned)
        }
        "DOMAIN-KEYWORD" => Ok(payload.to_ascii_lowercase()),
        "IP-CIDR" => canonical_ipv4_cidr(payload),
        "IP-CIDR6" => canonical_ipv6_cidr(payload),
        _ => Err(AppError::from("不支持的规则类型")),
    }
}

fn normalized_rule_payload(rule_type: &str, payload: &str) -> String {
    match normalize_rule_type(rule_type) {
        Some("IP-CIDR") => canonical_ipv4_cidr(payload).unwrap_or_else(|_| payload.trim().to_ascii_lowercase()),
        Some("IP-CIDR6") => canonical_ipv6_cidr(payload).unwrap_or_else(|_| payload.trim().to_ascii_lowercase()),
        _ => payload.trim().to_ascii_lowercase(),
    }
}

async fn apply_custom_rules_with_rollback(
    app: &AppHandle,
    settings_state: &SettingsState,
    before: Vec<CustomRule>,
) -> AppResult<()> {
    let settings = read_settings(settings_state)?;
    if let Err(err) = process::reload_config(app, &settings).await {
        let _ = with_settings_mut(settings_state, |s| {
            s.custom_rules = before;
            Ok(())
        });
        if let Ok(reverted) = read_settings(settings_state) {
            let _ = process::reload_config(app, &reverted).await;
        }
        return Err(err);
    }
    Ok(())
}

#[tauri::command]
pub async fn add_custom_rule(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    input: CustomRuleInput,
) -> AppResult<RulesPayload> {
    let typ = normalize_rule_type(&input.rule_type)
        .ok_or_else(|| AppError::from("不支持的规则类型"))?
        .to_string();
    let payload = validate_custom_rule_payload(&typ, &input.payload)?;
    let target = input.target.trim().to_string();
    if target.is_empty() {
        return Err(AppError::from("出站不能为空"));
    }

    let settings_snapshot = read_settings(&settings_state)?;
    let company = company::load_enabled()?;
    let company_name = company.as_ref().map(|c| c.name.as_str());
    let mut allowed_targets = rule_targets(&settings_snapshot, company_name);
    if let Ok(proxies) = airport::collect_enabled_proxies(&settings_snapshot) {
        for name in airport::proxy_names(&proxies) {
            if !allowed_targets.iter().any(|t| t == &name) {
                allowed_targets.push(name);
            }
        }
    }
    if !allowed_targets.iter().any(|t| t == &target) {
        return Err(AppError::from(format!(
            "出站「{target}」当前不可用（如公司 VPN 未启用或节点不存在）"
        )));
    }

    let before = settings_snapshot.custom_rules.clone();
    with_settings_mut(&settings_state, |settings| {
        let duplicate = settings.custom_rules.iter().any(|r| {
            normalize_rule_type(&r.rule_type) == Some(typ.as_str())
                && normalized_rule_payload(&r.rule_type, &r.payload)
                    == normalized_rule_payload(&typ, &payload)
        });
        if duplicate {
            return Err(AppError::from("已存在相同的自定义规则"));
        }
        settings.custom_rules.push(CustomRule {
            id: uuid::Uuid::new_v4().simple().to_string(),
            rule_type: typ,
            payload,
            target,
            enabled: input.enabled.unwrap_or(true),
        });
        Ok(())
    })?;
    apply_custom_rules_with_rollback(&app, &settings_state, before).await?;
    get_rules(settings_state).await
}

#[tauri::command]
pub async fn set_custom_rule_enabled(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    id: String,
    enabled: bool,
) -> AppResult<RulesPayload> {
    let before = read_settings(&settings_state)?.custom_rules;
    with_settings_mut(&settings_state, |settings| {
        let rule = settings
            .custom_rules
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| AppError::from("规则不存在"))?;
        rule.enabled = enabled;
        Ok(())
    })?;
    apply_custom_rules_with_rollback(&app, &settings_state, before).await?;
    get_rules(settings_state).await
}

#[tauri::command]
pub async fn remove_custom_rule(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
    id: String,
) -> AppResult<RulesPayload> {
    let before = read_settings(&settings_state)?.custom_rules;
    with_settings_mut(&settings_state, |settings| {
        let before_len = settings.custom_rules.len();
        settings.custom_rules.retain(|r| r.id != id);
        if settings.custom_rules.len() == before_len {
            return Err(AppError::from("规则不存在"));
        }
        Ok(())
    })?;
    apply_custom_rules_with_rollback(&app, &settings_state, before).await?;
    get_rules(settings_state).await
}

#[tauri::command]
pub async fn select_proxy_node(
    settings_state: State<'_, SettingsState>,
    name: String,
) -> AppResult<()> {
    if name.trim().is_empty() {
        return Err(AppError::from("节点名称不能为空"));
    }
    // Preserve exact node name (some airport nodes contain leading/trailing spaces).
    let selected = name;
    let settings = read_settings(&settings_state)?;
    let previous = settings.selected_proxy.clone();

    api::select_proxy(&settings, "PROXY", &selected).await?;

    // Confirm runtime selector actually moved; stale cores / name mismatch surface here.
    let group = api::get_proxies(&settings).await?;
    let now = group
        .pointer("/proxies/PROXY/now")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if now != selected {
        if let Some(prev) = previous.as_ref() {
            let _ = api::select_proxy(&settings, "PROXY", prev).await;
        }
        return Err(AppError::from(format!(
            "节点切换未生效（当前仍为：{}）。请重启内核后重试。",
            if now.is_empty() { "未知" } else { now }
        )));
    }

    if let Err(e) = with_settings_mut(&settings_state, |settings| {
        settings.selected_proxy = Some(selected.clone());
        Ok(())
    }) {
        if let Some(prev) = previous.as_ref() {
            let _ = api::select_proxy(&settings, "PROXY", prev).await;
        }
        return Err(e);
    }

    // Drop only PROXY connections so new traffic uses the selected node without
    // severing company VPN sessions or direct downloads.
    let settings = read_settings(&settings_state)?;
    let _ = api::close_connections_for_group(&settings, "PROXY").await;
    Ok(())
}

#[tauri::command]
pub async fn get_connections(
    settings_state: State<'_, SettingsState>,
) -> AppResult<serde_json::Value> {
    let settings = read_settings(&settings_state)?;
    api::get_connections(&settings).await
}

#[tauri::command]
pub async fn close_connections(settings_state: State<'_, SettingsState>) -> AppResult<()> {
    let settings = read_settings(&settings_state)?;
    api::close_all_connections(&settings).await
}

#[tauri::command]
pub async fn close_connection(
    settings_state: State<'_, SettingsState>,
    id: String,
) -> AppResult<()> {
    let settings = read_settings(&settings_state)?;
    api::close_connection(&settings, &id).await
}

#[tauri::command]
pub async fn read_logs(max_lines: Option<usize>) -> AppResult<String> {
    use std::io::{Read, Seek, SeekFrom};

    let path = paths::log_path()?;
    if !path.exists() {
        return Ok(String::new());
    }
    let mut file = std::fs::File::open(&path)?;
    let len = file.metadata()?.len();
    // Read only the trailing 256 KB so multi-megabyte log files never stall the UI.
    const TAIL_BYTES: u64 = 256 * 1024;
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    // Strip any NUL bytes that could appear after a live truncation.
    let raw = String::from_utf8_lossy(&buf).replace('\0', "");
    // If we seeked into the middle of a line, drop the incomplete leading fragment.
    let slice = if start > 0 {
        raw.split_once('\n').map(|(_, rest)| rest).unwrap_or(&raw)
    } else {
        raw.as_str()
    };
    let max_lines = max_lines.unwrap_or(300).max(50);
    let lines: Vec<&str> = slice.lines().collect();
    if lines.len() <= max_lines {
        return Ok(slice.to_string());
    }
    Ok(lines[lines.len() - max_lines..].join("\n"))
}

#[tauri::command]
pub async fn open_data_dir(app: AppHandle) -> AppResult<()> {
    let dir = paths::data_dir()?;
    tauri_plugin_opener::OpenerExt::opener(&app)
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| AppError::from(e.to_string()))?;
    Ok(())
}

#[tauri::command]
pub async fn quit_app(app: AppHandle) -> AppResult<()> {
    let _ = sysproxy::disable();
    let _ = process::stop_core_sync(&app);
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn relaunch_as_admin(app: AppHandle) -> AppResult<()> {
    if elevated::is_elevated() {
        return Ok(());
    }
    // Release singleton lock so the newly elevated instance can start immediately;
    // re-acquire it if the user cancels the UAC prompt.
    crate::release_single_instance();
    if let Err(err) = elevated::spawn_elevated_self() {
        let _ = crate::ensure_single_instance();
        return Err(err);
    }
    let _ = sysproxy::disable();
    let _ = process::stop_core_sync(&app);
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn test_proxy_delay(
    settings_state: State<'_, SettingsState>,
    name: String,
    url: Option<String>,
) -> AppResult<u32> {
    let settings = read_settings(&settings_state)?;
    api::proxy_delay(&settings, &name, 5000, url.as_deref()).await
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DelayItem {
    pub name: String,
    pub delay: Option<u32>,
    pub error: Option<String>,
}

#[tauri::command]
pub async fn test_proxy_delays(
    settings_state: State<'_, SettingsState>,
    names: Vec<String>,
) -> AppResult<Vec<DelayItem>> {
    use std::sync::Arc;
    use tokio::sync::Semaphore;

    let settings = read_settings(&settings_state)?;
    // Same defaults as Clash Party: concurrency 50, timeout 5000ms.
    let semaphore = Arc::new(Semaphore::new(50));
    let mut join_set = tokio::task::JoinSet::new();

    for name in names {
        let settings = settings.clone();
        let semaphore = semaphore.clone();
        join_set.spawn(async move {
            let _permit = match semaphore.acquire().await {
                Ok(p) => p,
                Err(_) => {
                    return DelayItem {
                        name,
                        delay: None,
                        error: Some("测速调度失败".into()),
                    };
                }
            };
            match api::proxy_delay(&settings, &name, 5000, None).await {
                Ok(delay) => DelayItem {
                    name,
                    delay: Some(delay),
                    error: None,
                },
                Err(e) => DelayItem {
                    name,
                    delay: None,
                    error: Some(e.to_string()),
                },
            }
        });
    }

    let mut out = Vec::with_capacity(join_set.len());
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok(item) => out.push(item),
            Err(e) => out.push(DelayItem {
                name: String::new(),
                delay: None,
                error: Some(e.to_string()),
            }),
        }
    }
    out.retain(|item| !item.name.is_empty());
    Ok(out)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpItem {
    pub key: String,
    pub label: String,
    pub hint: String,
    pub value: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundIpPayload {
    pub items: Vec<IpItem>,
    pub via_proxy: bool,
}

#[tauri::command]
pub async fn get_outbound_ip(
    app: AppHandle,
    settings_state: State<'_, SettingsState>,
) -> AppResult<OutboundIpPayload> {
    let settings = read_settings(&settings_state)?;
    let core = app.state::<CoreState>();
    let running = process::is_running(&core);
    let via_proxy = settings.proxy_enabled && running;
    let mixed_port = settings.mixed_port;
    let proxy_host = settings.local_proxy_host();

    let local = api::local_ipv4().unwrap_or_else(|| "—".into());

    let mut join_set = tokio::task::JoinSet::new();
    let direct_host = proxy_host.clone();
    join_set.spawn(async move {
        (
            "direct",
            api::fetch_outbound_ip(&direct_host, mixed_port, false)
                .await
                .unwrap_or_else(|_| "查询失败".into()),
        )
    });
    if via_proxy {
        join_set.spawn(async move {
            (
                "proxy",
                api::fetch_outbound_ip(&proxy_host, mixed_port, true)
                    .await
                    .unwrap_or_else(|_| "查询失败".into()),
            )
        });
    }

    let mut direct_value = "查询失败".to_string();
    let mut proxy_value = if via_proxy {
        "查询失败".to_string()
    } else if !running {
        "内核未运行".to_string()
    } else {
        "代理未开启".to_string()
    };
    while let Some(res) = join_set.join_next().await {
        if let Ok((key, value)) = res {
            match key {
                "direct" => direct_value = value,
                "proxy" => proxy_value = value,
                _ => {}
            }
        }
    }

    let items = vec![
        IpItem {
            key: "local".into(),
            label: "本机 IP".into(),
            hint: "局域网地址".into(),
            value: local,
        },
        IpItem {
            key: "direct".into(),
            label: "直连 IP".into(),
            hint: if settings.tun_enabled {
                "TUN 开启时探测也可能被接管，仅供参考".into()
            } else {
                "不走系统代理的公网出口".into()
            },
            value: direct_value,
        },
        IpItem {
            key: "proxy".into(),
            label: "代理出口".into(),
            hint: "经当前节点的公网 IP".into(),
            value: proxy_value,
        },
    ];

    Ok(OutboundIpPayload { items, via_proxy })
}

#[tauri::command]
pub async fn get_autostart() -> bool {
    crate::autostart::is_enabled()
}

#[tauri::command]
pub async fn set_autostart(enabled: bool) -> AppResult<bool> {
    crate::autostart::set_enabled(enabled)?;
    Ok(crate::autostart::is_enabled())
}

#[tauri::command]
pub async fn clear_logs() -> AppResult<()> {
    let path = paths::log_path()?;
    if !path.exists() {
        return Ok(());
    }
    let file = std::fs::OpenOptions::new().write(true).open(&path)?;
    file.set_len(0)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{rule_targets, validate_custom_rule_payload};
    use crate::settings::{AppSettings, POLICY_COMPANY};

    #[test]
    fn validates_and_normalizes_custom_rule_payloads() {
        assert_eq!(
            validate_custom_rule_payload("DOMAIN-SUFFIX", ".Google.COM").unwrap(),
            "google.com"
        );
        assert!(validate_custom_rule_payload("DOMAIN", "https://google.com").is_err());
        assert!(validate_custom_rule_payload("DOMAIN", "a.com,b.com").is_err());
        assert_eq!(
            validate_custom_rule_payload("IP-CIDR", "10.0.0.5/24").unwrap(),
            "10.0.0.0/24"
        );
        assert_eq!(
            validate_custom_rule_payload("IP-CIDR", "1.2.3.4").unwrap(),
            "1.2.3.4/32"
        );
        assert!(validate_custom_rule_payload("IP-CIDR", "1.2.3.4/33").is_err());
        assert_eq!(
            validate_custom_rule_payload("IP-CIDR6", "2001:0db8::1/32").unwrap(),
            "2001:db8::/32"
        );
    }

    #[test]
    fn rule_targets_excludes_company_when_disabled() {
        let s = AppSettings::default();
        assert!(!rule_targets(&s, None).iter().any(|t| t == POLICY_COMPANY));
        assert!(rule_targets(&s, Some("公司VPN"))
            .iter()
            .any(|t| t == POLICY_COMPANY));
    }
}

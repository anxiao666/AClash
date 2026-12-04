mod airport;
mod api;
mod autostart;
mod commands;
mod company;
mod config;
mod elevated;
mod error;
mod paths;
mod process;
mod settings;
mod state;
mod sysproxy;

use process::CoreState;
use settings::AppSettings;
use state::SettingsState;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, WindowEvent,
};

const TRAY_ID: &str = "main";

struct TrayItems {
    toggle_proxy: MenuItem<tauri::Wry>,
    mode_tun: MenuItem<tauri::Wry>,
    mode_system: MenuItem<tauri::Wry>,
}

fn tray_notify(app: &tauri::AppHandle, message: impl Into<String>) {
    let _ = app.emit("tray-message", message.into());
}

fn tray_icon_image(proxy_on: bool) -> tauri::image::Image<'static> {
    // Full-bleed transparent leaf (no plate); 32px matches Win tray slot.
    let bytes: &'static [u8] = if proxy_on {
        include_bytes!("../icons/tray-on-32.png")
    } else {
        include_bytes!("../icons/tray-off-32.png")
    };
    tauri::image::Image::from_bytes(bytes).expect("tray icon png")
}

/// Update tray glyph, tooltip and menu labels to match current proxy state.
pub fn sync_tray_icon(app: &tauri::AppHandle, proxy_on: bool) {
    let mode = app
        .try_state::<SettingsState>()
        .and_then(|st| st.0.lock().ok().map(|s| s.proxy_mode.clone()))
        .unwrap_or_else(|| "system".into());
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_icon(Some(tray_icon_image(proxy_on)));
        let tip = if proxy_on {
            if mode == "tun" {
                "AClash · 代理已开启 (TUN)"
            } else {
                "AClash · 代理已开启 (系统代理)"
            }
        } else {
            "AClash · 代理未开启"
        };
        let _ = tray.set_tooltip(Some(tip));
    }
    if let Some(items) = app.try_state::<TrayItems>() {
        let _ = items
            .toggle_proxy
            .set_text(if proxy_on { "关闭代理" } else { "开启代理" });
        let _ = items.mode_tun.set_text(if mode == "tun" {
            "✓ TUN 模式"
        } else {
            "   TUN 模式"
        });
        let _ = items.mode_system.set_text(if mode != "tun" {
            "✓ 系统代理模式"
        } else {
            "   系统代理模式"
        });
    }
}

/// Keep the process singleton so we do not create two tray icons.
/// When a second instance starts, bring the existing window to the foreground.
#[cfg(windows)]
static SINGLE_INSTANCE_HANDLE: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

#[cfg(windows)]
pub fn ensure_single_instance() -> bool {
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    const ERROR_ALREADY_EXISTS: u32 = 183;

    let name: Vec<u16> = "Local\\AClash.SingleInstance\0".encode_utf16().collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return true;
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
            let title: Vec<u16> = "AClash\0".encode_utf16().collect();
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_SHOW);
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
        }
        false
    } else {
        SINGLE_INSTANCE_HANDLE.store(handle as isize, Ordering::SeqCst);
        true
    }
}

#[cfg(windows)]
pub fn release_single_instance() {
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};

    let raw = SINGLE_INSTANCE_HANDLE.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            CloseHandle(raw as HANDLE);
        }
    }
}

#[cfg(not(windows))]
pub fn ensure_single_instance() -> bool {
    true
}

#[cfg(not(windows))]
pub fn release_single_instance() {}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if !ensure_single_instance() {
        // Second launch: try to focus the existing window via a simple exit.
        // The first instance already owns the tray.
        return;
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(CoreState::new())
        .setup(|app| {
            let mut settings = AppSettings::load().unwrap_or_default();
            let mut tun_downgraded = false;
            if settings.tun_enabled && !elevated::is_elevated() {
                // Non-elevated launch cannot bring up TUN; pause takeover instead of
                // crashing core startup and showing a misleading green tray icon.
                settings.proxy_enabled = false;
                settings.sync_tun_flag();
                let _ = settings.save();
                let _ = sysproxy::disable();
                tun_downgraded = true;
                process::set_startup_notice(
                    &app.state::<CoreState>(),
                    Some(
                        "上次开启了 TUN 模式，当前非管理员权限，已暂停接管（请以管理员身份运行后开启）"
                            .into(),
                    ),
                );
            }
            let proxy_on = settings.proxy_enabled;
            let is_tun_mode = settings.proxy_mode == "tun";
            let _ = crate::config::regenerate(&settings);
            app.manage(SettingsState(std::sync::Mutex::new(settings)));

            let resource_dir = app
                .path()
                .resource_dir()
                .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default());
            let binary = paths::resolve_mihomo_binary(&resource_dir).or_else(|_| {
                // Dev fallback: src-tauri/resources/mihomo.exe next to Cargo.toml
                let dev = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("resources")
                    .join("mihomo.exe");
                if dev.is_file() {
                    Ok(dev)
                } else {
                    Err(error::AppError::from("mihomo.exe not found"))
                }
            })?;
            process::set_binary(&*app.state::<CoreState>(), binary);

            let show_i = MenuItem::with_id(app, "show", "显示窗口", true, None::<&str>)?;
            let toggle_i = MenuItem::with_id(
                app,
                "toggle_proxy",
                if proxy_on { "关闭代理" } else { "开启代理" },
                true,
                None::<&str>,
            )?;
            let update_i =
                MenuItem::with_id(app, "update_airport", "更新机场", true, None::<&str>)?;
            let tun_i = MenuItem::with_id(
                app,
                "mode_tun",
                if is_tun_mode { "✓ TUN 模式" } else { "   TUN 模式" },
                true,
                None::<&str>,
            )?;
            let system_i = MenuItem::with_id(
                app,
                "mode_system",
                if !is_tun_mode {
                    "✓ 系统代理模式"
                } else {
                    "   系统代理模式"
                },
                true,
                None::<&str>,
            )?;
            let quit_i = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[&show_i, &toggle_i, &tun_i, &system_i, &update_i, &quit_i],
            )?;
            app.manage(TrayItems {
                toggle_proxy: toggle_i,
                mode_tun: tun_i,
                mode_system: system_i,
            });

            let _tray = TrayIconBuilder::with_id(TRAY_ID)
                .icon(tray_icon_image(proxy_on))
                .menu(&menu)
                .tooltip(if proxy_on {
                    if is_tun_mode {
                        "AClash · 代理已开启 (TUN)"
                    } else {
                        "AClash · 代理已开启 (系统代理)"
                    }
                } else {
                    "AClash · 代理未开启"
                })
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                    }
                    "toggle_proxy" => {
                        let app2 = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let settings_state = app2.state::<SettingsState>();
                            let next = settings_state
                                .0
                                .lock()
                                .map(|s| !s.proxy_enabled)
                                .unwrap_or(false);
                            match commands::set_proxy_enabled(app2.clone(), settings_state, next)
                                .await
                            {
                                Ok(st) => tray_notify(
                                    &app2,
                                    if st.proxy_enabled {
                                        "代理已开启"
                                    } else {
                                        "代理已关闭"
                                    },
                                ),
                                Err(e) => tray_notify(&app2, format!("切换代理失败：{e}")),
                            }
                        });
                    }
                    "update_airport" => {
                        let app2 = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let settings_state = app2.state::<SettingsState>();
                            match commands::update_airport(app2.clone(), settings_state, None).await
                            {
                                Ok(_) => tray_notify(&app2, "机场订阅已更新"),
                                Err(e) => tray_notify(&app2, format!("更新机场失败：{e}")),
                            }
                        });
                    }
                    "mode_tun" => {
                        let app2 = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let settings_state = app2.state::<SettingsState>();
                            match commands::set_tun(app2.clone(), settings_state, true).await {
                                Ok(_) => tray_notify(&app2, "已切换到 TUN 模式"),
                                Err(e) => tray_notify(&app2, format!("切换 TUN 失败：{e}")),
                            }
                        });
                    }
                    "mode_system" => {
                        let app2 = app.clone();
                        tauri::async_runtime::spawn(async move {
                            // Only leave TUN; do not force-enable the master proxy switch.
                            let settings_state = app2.state::<SettingsState>();
                            match commands::set_tun(app2.clone(), settings_state, false).await {
                                Ok(st) => tray_notify(
                                    &app2,
                                    if st.proxy_enabled {
                                        "已切换到系统代理模式"
                                    } else {
                                        "已设为系统代理模式（代理未开启）"
                                    },
                                ),
                                Err(e) => tray_notify(&app2, format!("切换系统代理失败：{e}")),
                            }
                        });
                    }
                    "quit" => {
                        let _ = sysproxy::disable();
                        let _ = process::stop_core_sync(app);
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                    }
                })
                .build(app)?;

            if let Some(window) = app.get_webview_window("main") {
                let window_handle = window.clone();
                window.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = window_handle.hide();
                    }
                });
            }

            // Guard against Windows shutdown / reboot / logoff leaving a stale system proxy.
            let shutdown_app = app.handle().clone();
            sysproxy::install_shutdown_guard(move || {
                let _ = sysproxy::disable();
                let _ = process::stop_core_sync(&shutdown_app);
            });

            // Auto-start core with current config, then restore system proxy if needed.
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let core = app_handle.state::<CoreState>();
                let lock = core.lifecycle.lock().await;
                let settings_state = app_handle.state::<SettingsState>();
                let mut settings = match settings_state.0.lock() {
                    Ok(guard) => guard.clone(),
                    Err(_) => return,
                };
                match process::start_core_with_ports_locked(&app_handle, &mut settings, true, &lock)
                    .await
                {
                    Ok(changed) => {
                        if changed {
                            if let Ok(mut guard) = settings_state.0.lock() {
                                guard.mixed_port = settings.mixed_port;
                                guard.socks_port = settings.socks_port;
                                guard.http_port = settings.http_port;
                                guard.external_controller = settings.external_controller.clone();
                                let _ = guard.save();
                                settings = guard.clone();
                            }
                        }
                        let company_cidrs = company::load_enabled()
                            .ok()
                            .flatten()
                            .map(|c| c.cidrs)
                            .unwrap_or_default();
                        let _ = sysproxy::set_enabled_with_options(
                            settings.system_proxy_active(),
                            &settings.local_proxy_host(),
                            settings.mixed_port,
                            &company_cidrs,
                        );
                        sync_tray_icon(&app_handle, settings.proxy_enabled);
                        if tun_downgraded {
                            tray_notify(
                                &app_handle,
                                "上次开启了 TUN 模式，当前非管理员权限，已暂停接管（请以管理员身份运行后开启）",
                            );
                        }
                    }
                    Err(e) => {
                        let _ = sysproxy::disable();
                        sync_tray_icon(&app_handle, false);
                        tray_notify(&app_handle, format!("内核启动失败：{e}"));
                    }
                }
            });

            // Background watchdog: recover stale connections after sleep/hibernate or
            // network switch, and auto-restart mihomo once if it exits unexpectedly.
            let watchdog_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut last_wall = chrono::Utc::now();
                let mut last_ip = api::local_ipv4();
                let mut saw_running = false;
                let mut crash_restarted = false;

                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;

                    let now_wall = chrono::Utc::now();
                    let wall_jump_secs = now_wall.signed_duration_since(last_wall).num_seconds();
                    last_wall = now_wall;
                    let woke_from_sleep = wall_jump_secs > 25;

                    let cur_ip = api::local_ipv4();
                    let net_changed = matches!((&last_ip, &cur_ip), (Some(a), Some(b)) if a != b)
                        || (last_ip.is_none() && cur_ip.is_some());
                    last_ip = cur_ip;

                    let core = watchdog_app.state::<CoreState>();
                    if process::is_starting(&core) {
                        continue;
                    }
                    let settings = match watchdog_app.state::<SettingsState>().0.lock() {
                        Ok(g) => g.clone(),
                        Err(_) => continue,
                    };

                    if process::is_running(&core) {
                        saw_running = true;
                        crash_restarted = false;
                        if woke_from_sleep || net_changed {
                            let _ = api::close_all_connections(&settings).await;
                            if woke_from_sleep && settings.tun_enabled {
                                let _ = process::reload_config(&watchdog_app, &settings).await;
                            }
                        }
                    } else if saw_running
                        && settings.proxy_enabled
                        && !crash_restarted
                        && !core
                            .intentional_stop
                            .load(std::sync::atomic::Ordering::SeqCst)
                    {
                        crash_restarted = true;
                        let lock = core.lifecycle.lock().await;
                        if !process::is_running(&core) {
                            let mut next = settings.clone();
                            if process::start_core_with_ports_locked(
                                &watchdog_app,
                                &mut next,
                                true,
                                &lock,
                            )
                            .await
                            .is_ok()
                            {
                                tray_notify(&watchdog_app, "内核异常退出，已自动恢复运行");
                            }
                        }
                    }
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::get_settings,
            commands::save_settings,
            commands::start_core,
            commands::stop_core,
            commands::restart_core,
            commands::set_tun,
            commands::set_proxy_enabled,
            commands::set_proxy_mode,
            commands::add_airport_url,
            commands::add_airport_file,
            commands::update_airport,
            commands::remove_airport,
            commands::set_airport_enabled,
            commands::rename_airport,
            commands::enable_company_from_conf,
            commands::enable_company_from_file,
            commands::set_company_enabled,
            commands::clear_company_wg,
            commands::get_company_profile,
            commands::get_proxy_group,
            commands::list_airport_nodes,
            commands::get_rules,
            commands::get_policy_groups,
            commands::set_policy_group,
            commands::add_custom_rule,
            commands::set_custom_rule_enabled,
            commands::remove_custom_rule,
            commands::select_proxy_node,
            commands::get_connections,
            commands::close_connections,
            commands::close_connection,
            commands::read_logs,
            commands::open_data_dir,
            commands::quit_app,
            commands::relaunch_as_admin,
            commands::test_proxy_delay,
            commands::test_proxy_delays,
            commands::get_outbound_ip,
            commands::get_autostart,
            commands::set_autostart,
            commands::clear_logs,
        ])
        .build(tauri::generate_context!())
        .expect("error while building AClash")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit => {
                let _ = sysproxy::disable();
                let _ = process::stop_core_sync(app);
            }
            _ => {}
        });
}

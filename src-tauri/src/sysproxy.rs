use std::net::Ipv4Addr;

use crate::error::{AppError, AppResult};

fn ipv4_cidrs_overlap(a_ip: Ipv4Addr, a_prefix: u32, b_ip: Ipv4Addr, b_prefix: u32) -> bool {
    let min_prefix = a_prefix.min(b_prefix);
    if min_prefix == 0 {
        return true;
    }
    let mask = !0u32 << (32 - min_prefix);
    (u32::from(a_ip) & mask) == (u32::from(b_ip) & mask)
}

fn parse_non_default_ipv4_cidr(raw: &str) -> Option<(Ipv4Addr, u32)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0.0.0.0/0" || trimmed.contains(':') {
        return None;
    }
    let (ip_s, prefix) = match trimmed.split_once('/') {
        Some((ip, p)) => (ip.trim(), p.trim().parse::<u32>().ok()?),
        None => (trimmed, 32),
    };
    if prefix == 0 || prefix > 32 {
        return None;
    }
    let ip: Ipv4Addr = ip_s.parse().ok()?;
    Some((ip, prefix))
}

/// Build Windows `ProxyOverride` bypass list. When company VPN CIDRs overlap
/// RFC1918 private ranges (e.g. `10.0.0.0/24` or `192.168.90.0/24`), omit those
/// matching bypass wildcards so browser traffic enters mihomo and hits company
/// WireGuard rules instead of bypassing the system proxy (other LAN traffic
/// still goes DIRECT via mihomo's `lan_direct` rules).
pub fn build_proxy_override(company_cidrs: &[String]) -> String {
    let parsed: Vec<(Ipv4Addr, u32)> = company_cidrs
        .iter()
        .filter_map(|c| parse_non_default_ipv4_cidr(c))
        .collect();

    let mut entries: Vec<String> = vec!["localhost".into(), "127.*".into()];

    let overlap_10 = parsed
        .iter()
        .any(|&(ip, p)| ipv4_cidrs_overlap(ip, p, Ipv4Addr::new(10, 0, 0, 0), 8));
    if !overlap_10 {
        entries.push("10.*".into());
    }

    for second in 16u8..=31u8 {
        let overlap = parsed
            .iter()
            .any(|&(ip, p)| ipv4_cidrs_overlap(ip, p, Ipv4Addr::new(172, second, 0, 0), 16));
        if !overlap {
            entries.push(format!("172.{second}.*"));
        }
    }

    let overlap_192 = parsed
        .iter()
        .any(|&(ip, p)| ipv4_cidrs_overlap(ip, p, Ipv4Addr::new(192, 168, 0, 0), 16));
    if !overlap_192 {
        entries.push("192.168.*".into());
    }

    entries.push("<local>".into());
    entries.join(";")
}

#[cfg(windows)]
pub fn set_enabled_with_options(
    enabled: bool,
    host: &str,
    mixed_port: u16,
    company_cidrs: &[String],
) -> AppResult<()> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::Networking::WinInet::{
        InternetSetOptionW, INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED,
    };
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD,
    };

    const KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\0";

    unsafe {
        let mut key = std::ptr::null_mut();
        let path: Vec<u16> = KEY_PATH.encode_utf16().collect();
        let status = RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_SET_VALUE, &mut key);
        if status != ERROR_SUCCESS {
            return Err(AppError::from(format!("打开系统代理注册表失败: {status}")));
        }

        let write_result = (|| -> AppResult<()> {
            if enabled {
                let target_host = host.trim();
                let target_host = if target_host.is_empty() {
                    "127.0.0.1"
                } else {
                    target_host
                };
                let server = if target_host.contains(':') && !target_host.starts_with('[') {
                    format!("[{target_host}]:{mixed_port}")
                } else {
                    format!("{target_host}:{mixed_port}")
                };
                set_sz(key, "ProxyServer", &server)?;
                let override_val = build_proxy_override(company_cidrs);
                set_sz(key, "ProxyOverride", &override_val)?;
            }

            let enable: u32 = if enabled { 1 } else { 0 };
            let enable_name: Vec<u16> = "ProxyEnable\0".encode_utf16().collect();
            let status = RegSetValueExW(
                key,
                enable_name.as_ptr(),
                0,
                REG_DWORD,
                &enable as *const u32 as *const u8,
                std::mem::size_of::<u32>() as u32,
            );
            if status != ERROR_SUCCESS {
                return Err(AppError::from(format!("写入 ProxyEnable 失败: {status}")));
            }
            Ok(())
        })();

        RegCloseKey(key);
        write_result?;

        InternetSetOptionW(
            std::ptr::null_mut(),
            INTERNET_OPTION_SETTINGS_CHANGED,
            std::ptr::null_mut(),
            0,
        );
        InternetSetOptionW(
            std::ptr::null_mut(),
            INTERNET_OPTION_REFRESH,
            std::ptr::null_mut(),
            0,
        );
    }

    Ok(())
}

#[cfg(windows)]
pub fn set_enabled(enabled: bool, mixed_port: u16) -> AppResult<()> {
    set_enabled_with_options(enabled, "127.0.0.1", mixed_port, &[])
}

#[cfg(windows)]
unsafe fn set_sz(
    key: windows_sys::Win32::System::Registry::HKEY,
    name: &str,
    value: &str,
) -> AppResult<()> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{RegSetValueExW, REG_SZ};

    let name_w: Vec<u16> = format!("{name}\0").encode_utf16().collect();
    let mut value_w: Vec<u16> = value.encode_utf16().collect();
    value_w.push(0);
    let bytes = (value_w.len() * 2) as u32;
    let status = RegSetValueExW(
        key,
        name_w.as_ptr(),
        0,
        REG_SZ,
        value_w.as_ptr() as *const u8,
        bytes,
    );
    if status != ERROR_SUCCESS {
        return Err(AppError::from(format!("写入 {name} 失败: {status}")));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_enabled_with_options(
    _enabled: bool,
    _host: &str,
    _mixed_port: u16,
    _company_cidrs: &[String],
) -> AppResult<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn set_enabled(_enabled: bool, _mixed_port: u16) -> AppResult<()> {
    Ok(())
}

pub fn disable() -> AppResult<()> {
    set_enabled(false, 0)
}

#[cfg(windows)]
static SHUTDOWN_CALLBACK: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> =
    std::sync::OnceLock::new();

/// Install a hidden top-level Win32 window on a dedicated thread to catch
/// `WM_QUERYENDSESSION` / `WM_ENDSESSION` during Windows shutdown, reboot, or
/// logoff (`HWND_MESSAGE` message-only windows do not receive end-session
/// broadcasts). Ensures Windows system proxy is cleared even when the OS
/// terminates the GUI before Tauri's `Exit` hook runs.
#[cfg(windows)]
pub fn install_shutdown_guard<F>(on_shutdown: F)
where
    F: Fn() + Send + Sync + 'static,
{
    if SHUTDOWN_CALLBACK.set(Box::new(on_shutdown)).is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("aclash-shutdown-guard".into())
        .spawn(|| {
            use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
            use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
                TranslateMessage, MSG, WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW,
            };

            unsafe extern "system" fn wnd_proc(
                hwnd: HWND,
                msg: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                match msg {
                    WM_QUERYENDSESSION => 1,
                    WM_ENDSESSION => {
                        if wparam != 0 {
                            if let Some(cb) = SHUTDOWN_CALLBACK.get() {
                                cb();
                            }
                        }
                        0
                    }
                    _ => DefWindowProcW(hwnd, msg, wparam, lparam),
                }
            }

            unsafe {
                let hinstance = GetModuleHandleW(std::ptr::null());
                let class_name: Vec<u16> = "AClashShutdownGuard\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinstance,
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);
                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinstance,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    return;
                }
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });
}

#[cfg(not(windows))]
pub fn install_shutdown_guard<F>(_on_shutdown: F)
where
    F: Fn() + Send + Sync + 'static,
{
}

#[cfg(test)]
mod tests {
    use super::build_proxy_override;

    #[test]
    fn omits_private_wildcards_overlapping_company_cidrs() {
        let default = build_proxy_override(&[]);
        assert!(default.contains("10.*"));
        assert!(default.contains("192.168.*"));
        assert!(default.contains("172.16.*"));

        let corp = build_proxy_override(&[
            "10.0.0.0/24".into(),
            "192.168.90.0/24".into(),
            "58.247.98.142/32".into(),
        ]);
        assert!(!corp.contains("10.*"));
        assert!(!corp.contains("192.168.*"));
        assert!(corp.contains("172.16.*"));
        assert!(corp.contains("localhost"));
        assert!(corp.contains("127.*"));
    }
}

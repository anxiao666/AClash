use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use tauri::{AppHandle, Manager};
use tokio::sync::MutexGuard;

use crate::error::{AppError, AppResult};
use crate::paths;
use crate::settings::AppSettings;

/// Hide console window for spawned Windows helpers (netstat/tasklist/etc).
#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}

pub struct CoreState {
    pub child: Mutex<Option<Child>>,
    pub binary: Mutex<Option<PathBuf>>,
    pub starting: AtomicUsize,
    pub last_error: Mutex<Option<String>>,
    pub startup_notice: Mutex<Option<String>>,
    pub lifecycle: tokio::sync::Mutex<()>,
    pub exit_cleaned: AtomicBool,
    pub intentional_stop: AtomicBool,
}

impl CoreState {
    pub fn new() -> Self {
        Self {
            child: Mutex::new(None),
            binary: Mutex::new(None),
            starting: AtomicUsize::new(0),
            last_error: Mutex::new(None),
            startup_notice: Mutex::new(None),
            lifecycle: tokio::sync::Mutex::new(()),
            exit_cleaned: AtomicBool::new(false),
            intentional_stop: AtomicBool::new(false),
        }
    }
}

struct StartingGuard<'a>(&'a AtomicUsize);

impl<'a> StartingGuard<'a> {
    fn enter(flag: &'a AtomicUsize) -> Self {
        flag.fetch_add(1, Ordering::SeqCst);
        Self(flag)
    }
}

impl Drop for StartingGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn set_binary(state: &CoreState, path: PathBuf) {
    if let Ok(mut guard) = state.binary.lock() {
        *guard = Some(path);
    }
}

pub fn is_starting(state: &CoreState) -> bool {
    state.starting.load(Ordering::SeqCst) > 0
}

pub fn last_error(state: &CoreState) -> Option<String> {
    state.last_error.lock().ok().and_then(|g| g.clone())
}

pub fn set_last_error(state: &CoreState, err: Option<String>) {
    if let Ok(mut guard) = state.last_error.lock() {
        *guard = err;
    }
}

pub fn set_startup_notice(state: &CoreState, msg: Option<String>) {
    if let Ok(mut guard) = state.startup_notice.lock() {
        *guard = msg;
    }
}

pub fn take_startup_notice(state: &CoreState) -> Option<String> {
    state.startup_notice.lock().ok().and_then(|mut g| g.take())
}

pub fn is_running(state: &CoreState) -> bool {
    let mut guard = match state.child.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    match guard.as_mut() {
        Some(child) => matches!(child.try_wait(), Ok(None)),
        None => false,
    }
}

pub fn current_pid(app: &AppHandle) -> Option<u32> {
    let state = app.state::<CoreState>();
    let mut guard = state.child.lock().ok()?;
    let child = guard.as_mut()?;
    if matches!(child.try_wait(), Ok(None)) {
        Some(child.id())
    } else {
        None
    }
}

pub fn core_memory_bytes(state: &CoreState) -> Option<u64> {
    let mut guard = state.child.lock().ok()?;
    let child = guard.as_mut()?;
    if !matches!(child.try_wait(), Ok(None)) {
        return None;
    }
    let pid = child.id();
    memory_for_pid(pid)
}

#[cfg(windows)]
fn memory_for_pid(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            PageFaultCount: 0,
            PeakWorkingSetSize: 0,
            WorkingSetSize: 0,
            QuotaPeakPagedPoolUsage: 0,
            QuotaPagedPoolUsage: 0,
            QuotaPeakNonPagedPoolUsage: 0,
            QuotaNonPagedPoolUsage: 0,
            PagefileUsage: 0,
            PeakPagefileUsage: 0,
        };
        let ok = GetProcessMemoryInfo(
            handle,
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        );
        CloseHandle(handle);
        if ok == 0 {
            None
        } else {
            Some(counters.WorkingSetSize as u64)
        }
    }
}

#[cfg(not(windows))]
fn memory_for_pid(_pid: u32) -> Option<u64> {
    None
}

pub fn controller_port_strict(settings: &AppSettings) -> Option<u16> {
    let raw = settings.external_controller.trim();
    let (_, port_s) = raw.rsplit_once(':')?;
    let port: u16 = port_s.trim().parse().ok()?;
    (port > 0).then_some(port)
}

pub fn controller_port(settings: &AppSettings) -> u16 {
    controller_port_strict(settings).unwrap_or(9090)
}

/// Validate `bind_address`: must be empty, `*`, or a valid IP literal.
pub fn validate_bind_address(bind_address: &str) -> AppResult<()> {
    let bind = bind_address.trim();
    if bind.is_empty() || bind == "*" {
        return Ok(());
    }
    let host = bind.trim_start_matches('[').trim_end_matches(']');
    if host.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    Err(AppError::from(
        "监听地址无效：请留空、填 *，或输入合法 IP 地址（如 127.0.0.1 / 0.0.0.0）",
    ))
}

/// Validate that configured ports are non-zero where required and mutually distinct.
pub fn validate_ports_distinct(settings: &AppSettings) -> AppResult<()> {
    if settings.mixed_port == 0 {
        return Err(AppError::from("混合端口不能为空"));
    }
    let ctrl = controller_port_strict(settings)
        .ok_or_else(|| AppError::from("控制地址/端口格式无效（例如 127.0.0.1:9090）"))?;
    let mut seen: Vec<(&str, u16)> = vec![("混合端口", settings.mixed_port), ("控制端口", ctrl)];
    if settings.socks_port > 0 {
        seen.push(("Socks 端口", settings.socks_port));
    }
    if settings.http_port > 0 {
        seen.push(("Http 端口", settings.http_port));
    }
    for i in 0..seen.len() {
        for j in (i + 1)..seen.len() {
            if seen[i].1 == seen[j].1 {
                return Err(AppError::from(format!(
                    "{}与{}不能相同（{}）",
                    seen[i].0, seen[j].0, seen[i].1
                )));
            }
        }
    }
    Ok(())
}

fn describe_pids(pids: &[u32]) -> String {
    pids.first()
        .map(|p| {
            let name = process_image_name(*p).unwrap_or_else(|| "unknown".into());
            format!("PID {p} ({name})")
        })
        .unwrap_or_else(|| "未知进程".into())
}

/// Resolve the actual bind address mihomo will use for listeners.
/// When `allow_lan` is false, mihomo restricts listeners to loopback even if `bind-address: "*"`.
fn effective_bind_addr(bind_address: &str, allow_lan: bool, port: u16) -> Result<SocketAddr, String> {
    let bind = bind_address.trim();
    if !allow_lan {
        if !bind.is_empty() && bind != "*" {
            let host = bind.trim_start_matches('[').trim_end_matches(']');
            if let Ok(ip) = host.parse::<IpAddr>() {
                if ip.is_loopback() {
                    return Ok(SocketAddr::new(ip, port));
                }
            }
        }
        return Ok(SocketAddr::from(([127, 0, 0, 1], port)));
    }
    if bind.is_empty() || bind == "*" {
        return Ok(SocketAddr::from(([0, 0, 0, 0], port)));
    }
    let host = bind.trim_start_matches('[').trim_end_matches(']');
    match host.parse::<IpAddr>() {
        Ok(ip) => Ok(SocketAddr::new(ip, port)),
        Err(_) => Err(format!("监听地址 {bind} 无效")),
    }
}

/// Probe real OS socket bindability (catches Hyper-V/WSL excluded port ranges,
/// IPv6 listeners, non-local bind addresses, and UDP collisions on mixed/socks ports).
fn probe_port_bindable(
    bind_address: &str,
    allow_lan: bool,
    port: u16,
    check_udp: bool,
) -> Result<(), String> {
    let addr = effective_bind_addr(bind_address, allow_lan, port)?;
    match TcpListener::bind(addr) {
        Ok(listener) => drop(listener),
        Err(err) => {
            if err.kind() == std::io::ErrorKind::PermissionDenied {
                return Err(format!(
                    "端口 {port} 已被系统保留（如 Hyper-V / WSL 动态保留端口），请换一个端口"
                ));
            }
            if err.kind() == std::io::ErrorKind::AddrNotAvailable {
                return Err(format!(
                    "监听地址 {} 在本机不可用，请留空或填 * / 127.0.0.1",
                    addr.ip()
                ));
            }
            return Err(format!("端口 {port} 无法绑定（{err}）"));
        }
    }
    if check_udp {
        match UdpSocket::bind(addr) {
            Ok(sock) => drop(sock),
            Err(err) => {
                if err.kind() == std::io::ErrorKind::PermissionDenied {
                    return Err(format!("端口 {port} (UDP) 已被系统保留，请换一个端口"));
                }
                return Err(format!("端口 {port} (UDP) 已被占用（{err}）"));
            }
        }
    }
    Ok(())
}

fn port_is_free_for(
    bind_address: &str,
    allow_lan: bool,
    port: u16,
    check_udp: bool,
) -> Result<(), String> {
    let pids = listening_pids(port);
    if !pids.is_empty() {
        return Err(format!(
            "端口 {port} 已被 {} 占用，请关闭占用方或换一个端口",
            describe_pids(&pids)
        ));
    }
    probe_port_bindable(bind_address, allow_lan, port, check_udp)
}

fn find_free_port(
    preferred: u16,
    candidates: &[u16],
    bind_address: &str,
    allow_lan: bool,
    check_udp: bool,
    avoid: &[u16],
) -> AppResult<u16> {
    if !avoid.contains(&preferred)
        && port_is_free_for(bind_address, allow_lan, preferred, check_udp).is_ok()
    {
        return Ok(preferred);
    }
    for &port in candidates {
        if avoid.contains(&port) {
            continue;
        }
        if port_is_free_for(bind_address, allow_lan, port, check_udp).is_ok() {
            return Ok(port);
        }
    }
    // Dynamic fallback: ask the OS for an ephemeral port if all presets are taken.
    if let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) {
        if let Ok(addr) = listener.local_addr() {
            let p = addr.port();
            drop(listener);
            if !avoid.contains(&p)
                && port_is_free_for(bind_address, allow_lan, p, check_udp).is_ok()
            {
                return Ok(p);
            }
        }
    }
    Err(AppError::from(format!(
        "找不到可用端口（首选 {preferred} 已被占用）"
    )))
}

/// Kill leftover mihomo processes belonging strictly to THIS app's data dir.
/// Never kill unrelated mihomo.exe instances (e.g. another Clash client).
fn cleanup_stale_cores_sync(keep_pid: Option<u32>) {
    let Ok(data_dir) = paths::data_dir() else {
        return;
    };
    let data_key = data_dir.to_string_lossy().to_ascii_lowercase();
    let doomed = mihomo_pids_using_data_dir(&data_key);
    let mut attempted = false;
    for pid in doomed {
        if Some(pid) != keep_pid {
            attempted = true;
            let _ = kill_pid(pid);
        }
    }
    if !attempted {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let left = mihomo_pids_using_data_dir(&data_key)
            .into_iter()
            .any(|pid| Some(pid) != keep_pid);
        if !left {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

async fn cleanup_stale_cores_async(keep_pid: Option<u32>) {
    let _ = tokio::task::spawn_blocking(move || cleanup_stale_cores_sync(keep_pid)).await;
}

fn claim_port(
    label: &str,
    preferred: u16,
    candidates: &[u16],
    bind_address: &str,
    allow_lan: bool,
    check_udp: bool,
    allow_relocate: bool,
    avoid: &[u16],
) -> AppResult<u16> {
    if !avoid.contains(&preferred) {
        match port_is_free_for(bind_address, allow_lan, preferred, check_udp) {
            Ok(()) => return Ok(preferred),
            Err(reason) if !allow_relocate => {
                return Err(AppError::from(format!("{label}{reason}")));
            }
            Err(_) => {}
        }
    } else if !allow_relocate {
        return Err(AppError::from(format!(
            "{label}端口 {preferred} 与其他端口冲突"
        )));
    }

    find_free_port(preferred, candidates, bind_address, allow_lan, check_udp, avoid)
}

/// Ensure mixed / API / optional ports can bind.
/// When `allow_relocate` is true (startup/auto-heal), busy ports move to a free fallback.
/// When false (user clicked apply), keep the chosen ports or return a detailed error.
async fn prepare_ports_inner(
    settings: &mut AppSettings,
    allow_relocate: bool,
    cleanup_stale: bool,
) -> AppResult<bool> {
    if cleanup_stale {
        cleanup_stale_cores_async(None).await;
    }
    let mut snapshot = settings.clone();
    let result = tokio::task::spawn_blocking(move || {
        validate_bind_address(&snapshot.bind_address)?;
        let mut changed = false;
        let mut claimed: Vec<u16> = Vec::new();

        let mixed = claim_port(
            "混合",
            snapshot.mixed_port,
            &[17890, 17891, 17892, 7893, 7894, 7895, 10808, 10809],
            &snapshot.bind_address,
            snapshot.allow_lan,
            true,
            allow_relocate,
            &claimed,
        )?;
        if mixed != snapshot.mixed_port {
            snapshot.mixed_port = mixed;
            changed = true;
        }
        claimed.push(mixed);

        let api = claim_port(
            "控制",
            controller_port(&snapshot),
            &[19090, 19091, 19092, 9091, 9092, 9093, 9097],
            "127.0.0.1",
            false,
            false,
            allow_relocate,
            &claimed,
        )?;
        let want_ctrl = format!("127.0.0.1:{api}");
        if snapshot.external_controller.trim() != want_ctrl {
            snapshot.external_controller = want_ctrl;
            changed = true;
        }
        claimed.push(api);

        if snapshot.socks_port > 0 {
            let socks = claim_port(
                "Socks ",
                snapshot.socks_port,
                &[17891, 17893, 7891, 10808, 10810],
                &snapshot.bind_address,
                snapshot.allow_lan,
                true,
                allow_relocate,
                &claimed,
            )?;
            if socks != snapshot.socks_port {
                snapshot.socks_port = socks;
                changed = true;
            }
            claimed.push(socks);
        }
        if snapshot.http_port > 0 {
            let http = claim_port(
                "Http ",
                snapshot.http_port,
                &[17892, 17894, 7892, 10809, 10811],
                &snapshot.bind_address,
                snapshot.allow_lan,
                false,
                allow_relocate,
                &claimed,
            )?;
            if http != snapshot.http_port {
                snapshot.http_port = http;
                changed = true;
            }
        }
        Ok::<(AppSettings, bool), AppError>((snapshot, changed))
    })
    .await
    .map_err(|e| AppError::from(format!("端口检查任务失败：{e}")))??;

    *settings = result.0;
    Ok(result.1)
}

pub async fn mixed_port_owned_by_core_async(app: &AppHandle, mixed_port: u16) -> bool {
    let Some(pid) = current_pid(app) else {
        return false;
    };
    tokio::task::spawn_blocking(move || listening_pids(mixed_port).iter().any(|p| *p == pid))
        .await
        .unwrap_or(false)
}

/// Return PIDs listening on `port` across BOTH IPv4 TCP and IPv6 TCP.
/// Note: On Windows, `netstat -ano -p tcp` omits IPv6 (`[::]:port`) sockets,
/// so we run `netstat -ano` and parse every TCP LISTENING line (IPv4 + IPv6).
fn listening_pids(port: u16) -> Vec<u32> {
    let mut cmd = Command::new("netstat");
    cmd.args(["-ano"]);
    hide_console(&mut cmd);
    let Some(output) = cmd.output().ok() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    parse_netstat_listening_pids(&text, port)
}

async fn listening_pids_async(port: u16) -> Vec<u32> {
    tokio::task::spawn_blocking(move || listening_pids(port))
        .await
        .unwrap_or_default()
}

fn parse_netstat_listening_pids(text: &str, port: u16) -> Vec<u32> {
    let mut pids = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let cols: Vec<_> = line.split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        if !cols[0].eq_ignore_ascii_case("TCP") {
            continue;
        }
        if !cols[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        // Local address examples: 127.0.0.1:7890, 0.0.0.0:7890, [::]:7890, [::1]:7890
        let local = cols[1];
        let Some((_, port_str)) = local.rsplit_once(':') else {
            continue;
        };
        let Ok(local_port) = port_str.parse::<u16>() else {
            continue;
        };
        if local_port != port {
            continue;
        }
        if let Ok(pid) = cols[cols.len() - 1].parse::<u32>() {
            if pid > 0 && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }
    pids
}

fn mihomo_pids_using_data_dir(data_key: &str) -> Vec<u32> {
    let text = process_list_mihomo();
    let mut pids = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Some((pid_s, cmd)) = line.split_once('|') else {
            continue;
        };
        let Ok(pid) = pid_s.trim().parse::<u32>() else {
            continue;
        };
        if cmd.to_ascii_lowercase().contains(data_key) && !pids.contains(&pid) {
            pids.push(pid);
        }
    }
    pids
}

fn process_list_mihomo() -> String {
    let mut ps = Command::new("powershell");
    ps.args([
        "-NoProfile",
        "-Command",
        "Get-CimInstance Win32_Process -Filter \"Name='mihomo.exe'\" | ForEach-Object { '{0}|{1}' -f $_.ProcessId, $_.CommandLine }",
    ]);
    hide_console(&mut ps);
    if let Some(output) = ps.output().ok() {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout).to_string();
            if !text.trim().is_empty() {
                return text;
            }
        }
    }

    let mut cmd = Command::new("wmic");
    cmd.args([
        "process",
        "where",
        "name='mihomo.exe'",
        "get",
        "ProcessId,CommandLine",
        "/FORMAT:LIST",
    ]);
    hide_console(&mut cmd);
    let Some(output) = cmd.output().ok() else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out = String::new();
    let mut cmdline = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("CommandLine=") {
            cmdline = rest.to_string();
            continue;
        }
        if let Some(rest) = line.strip_prefix("ProcessId=") {
            if let Ok(pid) = rest.trim().parse::<u32>() {
                if !cmdline.is_empty() {
                    out.push_str(&format!("{pid}|{cmdline}\n"));
                }
            }
            cmdline.clear();
        }
    }
    out
}

fn port_accepts_host(host: &str, port: u16) -> bool {
    let mut candidates: Vec<SocketAddr> = Vec::new();
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        candidates.push(SocketAddr::new(ip, port));
    }
    for fallback in [
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
    ] {
        if !candidates.contains(&fallback) {
            candidates.push(fallback);
        }
    }
    for addr in candidates {
        if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(200))
            .is_ok()
        {
            return true;
        }
    }
    false
}

const GEODATA_FILES: &[&str] = &["GeoSite.dat", "GeoIP.dat", "Country.mmdb", "geoip.metadb"];
const BUNDLED_GEODATA_FILES: &[&str] = &["GeoSite.dat", "GeoIP.dat"];

/// Copy bundled GeoSite.dat / GeoIP.dat from alongside `mihomo.exe` into `data_dir`
/// when missing or empty, so first-run core startup works offline without waiting
/// for a ~21 MB download from CDN.
fn seed_bundled_geodata(binary: &std::path::Path, data_dir: &std::path::Path) {
    let Some(res_dir) = binary.parent() else {
        return;
    };
    for name in BUNDLED_GEODATA_FILES {
        let target = data_dir.join(name);
        let exists_non_empty = std::fs::metadata(&target)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if exists_non_empty {
            continue;
        }
        let bundled = res_dir.join(name);
        let bundled_ok = std::fs::metadata(&bundled)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if !bundled_ok {
            continue;
        }
        let tmp = data_dir.join(format!("{name}.seed.tmp"));
        if std::fs::copy(&bundled, &tmp).is_ok() {
            if std::fs::rename(&tmp, &target).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn geodata_total_bytes(data_dir: &std::path::Path) -> u64 {
    GEODATA_FILES
        .iter()
        .filter_map(|name| std::fs::metadata(data_dir.join(name)).ok())
        .map(|m| m.len())
        .sum()
}

fn missing_geodata_files(data_dir: &std::path::Path) -> Vec<&'static str> {
    ["GeoSite.dat", "GeoIP.dat"]
        .into_iter()
        .filter(|name| {
            std::fs::metadata(data_dir.join(name))
                .map(|m| m.len() == 0)
                .unwrap_or(true)
        })
        .collect()
}

fn corrupted_geodata_from_log(log_snippet: &str) -> Vec<&'static str> {
    let lower = log_snippet.to_ascii_lowercase();
    let is_geodata_err = lower.contains("failed to decode geodata file")
        || lower.contains("load geosite data error")
        || lower.contains("load geoip data error")
        || lower.contains("invalid mmdb")
        || (lower.contains("not found in geosite.dat"))
        || (lower.contains("not found in geoip.dat"));
    if !is_geodata_err {
        return Vec::new();
    }
    let mut bad: Vec<&'static str> = GEODATA_FILES
        .iter()
        .copied()
        .filter(|name| lower.contains(&name.to_ascii_lowercase()))
        .collect();
    if bad.is_empty() {
        bad.push("GeoSite.dat");
        bad.push("GeoIP.dat");
    }
    bad
}

fn recent_core_log() -> String {
    recent_core_log_since(None)
}

fn recent_core_log_since(offset: Option<u64>) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(path) = paths::log_path() else {
        return String::new();
    };
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return String::new();
    };
    let start = match offset {
        Some(off) if off < len => off.max(len.saturating_sub(16 * 1024)),
        _ => len.saturating_sub(16 * 1024),
    };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut text = String::new();
    if file.read_to_string(&mut text).is_err() {
        return String::new();
    }
    let interesting: Vec<&str> = text
        .lines()
        .rev()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("level=error")
                || lower.contains("level=fatal")
                || lower.contains("listen")
                || lower.contains("already")
        })
        .take(3)
        .collect();
    interesting.into_iter().rev().collect::<Vec<_>>().join(" | ")
}

fn process_image_name(pid: u32) -> Option<String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::ProcessStatus::K32GetModuleBaseNameW;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
        };

        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
            if !handle.is_null() {
                let mut buf = [0u16; 260];
                let len = K32GetModuleBaseNameW(
                    handle,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                );
                CloseHandle(handle);
                if len > 0 {
                    return Some(String::from_utf16_lossy(&buf[..len as usize]));
                }
            }
        }
        // Fallback when OpenProcess is denied (elevated foreign cores, etc.).
        let mut cmd = Command::new("tasklist");
        cmd.args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]);
        hide_console(&mut cmd);
        let output = cmd.output().ok()?;
        let line = String::from_utf8_lossy(&output.stdout);
        let name = line.split(',').next()?.trim().trim_matches('"');
        if name.is_empty() || name.starts_with("INFO:") {
            None
        } else {
            Some(name.to_string())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        None
    }
}

fn kill_pid(pid: u32) -> bool {
    let mut cmd = Command::new("taskkill");
    cmd.args(["/F", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_console(&mut cmd);
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

fn stop_child_only(app: &AppHandle) -> AppResult<()> {
    let state = app.state::<CoreState>();
    let mut guard = state
        .child
        .lock()
        .map_err(|_| AppError::from("lock poisoned"))?;
    if let Some(mut child) = guard.take() {
        let pid = child.id();
        let _ = child.kill();
        let _ = child.wait();
        let _ = kill_pid(pid);
    }
    Ok(())
}

async fn stop_core_inner(app: &AppHandle, cleanup_stale: bool) -> AppResult<()> {
    stop_child_only(app)?;
    if cleanup_stale {
        cleanup_stale_cores_async(None).await;
    }
    Ok(())
}

/// Synchronous stop for tray quit / app exit hooks.
/// Runs at most once per process exit to avoid invoking PowerShell twice.
pub fn stop_core_sync(app: &AppHandle) -> AppResult<()> {
    let state = app.state::<CoreState>();
    if state.exit_cleaned.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    stop_child_only(app)?;
    cleanup_stale_cores_sync(None);
    Ok(())
}

pub async fn stop_core(app: &AppHandle) -> AppResult<()> {
    let state = app.state::<CoreState>();
    state.intentional_stop.store(true, Ordering::SeqCst);
    let _guard = state.lifecycle.lock().await;
    stop_core_inner(app, true).await
}

async fn wait_ports_released(ports: &[u16], our_pid: Option<u32>) {
    let Some(pid) = our_pid else {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        return;
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let mut still_held = false;
        for &p in ports.iter().filter(|&&p| p > 0) {
            if listening_pids_async(p)
                .await
                .iter()
                .any(|&holder| holder == pid)
            {
                still_held = true;
                break;
            }
        }
        if !still_held {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
}

enum StartAttempt {
    Started,
    CorruptedGeodata {
        files: Vec<&'static str>,
        err: AppError,
    },
    Failed(AppError),
}

async fn start_core_inner(
    app: &AppHandle,
    settings: &AppSettings,
    cleanup_stale: bool,
) -> AppResult<()> {
    match start_core_attempt(app, settings, cleanup_stale).await? {
        StartAttempt::Started => Ok(()),
        StartAttempt::Failed(err) => Err(err),
        StartAttempt::CorruptedGeodata { files, .. } => {
            if let Ok(data_dir) = paths::data_dir() {
                for name in files {
                    let _ = std::fs::remove_file(data_dir.join(name));
                }
            }
            match start_core_attempt(app, settings, false).await? {
                StartAttempt::Started => Ok(()),
                StartAttempt::CorruptedGeodata { err, .. } | StartAttempt::Failed(err) => Err(err),
            }
        }
    }
}

async fn start_core_attempt(
    app: &AppHandle,
    settings: &AppSettings,
    cleanup_stale: bool,
) -> AppResult<StartAttempt> {
    let state = app.state::<CoreState>();
    if is_running(&state) {
        return Ok(StartAttempt::Started);
    }

    let _starting = StartingGuard::enter(&state.starting);
    state.intentional_stop.store(false, Ordering::SeqCst);

    let binary = {
        let guard = state
            .binary
            .lock()
            .map_err(|_| AppError::from("lock poisoned"))?;
        guard
            .clone()
            .ok_or_else(|| AppError::from("mihomo binary path not initialized"))?
    };

    if !binary.exists() {
        return Err(AppError::from(format!(
            "mihomo binary missing: {}",
            binary.display()
        )));
    }

    if cleanup_stale {
        cleanup_stale_cores_async(None).await;
    }
    crate::config::regenerate(settings)?;

    let data_dir = paths::data_dir()?;
    seed_bundled_geodata(&binary, &data_dir);
    let config = paths::config_path()?;
    let log_path = paths::log_path()?;
    // Rotate log file before spawning if it exceeds 5 MB so it never grows unbounded.
    const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
    if let Ok(meta) = std::fs::metadata(&log_path) {
        if meta.len() >= MAX_LOG_BYTES {
            let old_log = log_path.with_extension("log.old");
            let _ = std::fs::remove_file(&old_log);
            let _ = std::fs::rename(&log_path, &old_log);
        }
    }
    let log_offset = std::fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
    let missing_before = missing_geodata_files(&data_dir);
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;

    let mut cmd = Command::new(&binary);
    cmd.arg("-d")
        .arg(&data_dir)
        .arg("-f")
        .arg(&config)
        .stdout(Stdio::from(log_file.try_clone()?))
        .stderr(Stdio::from(log_file))
        .current_dir(&data_dir);

    hide_console(&mut cmd);

    let child = cmd.spawn().map_err(|e| {
        AppError::from(format!(
            "启动 mihomo 失败（{}）。若已开启 TUN，请以管理员身份运行。详情：{e}",
            binary.display()
        ))
    })?;
    let child_pid = child.id();

    {
        let mut guard = state
            .child
            .lock()
            .map_err(|_| AppError::from("lock poisoned"))?;
        *guard = Some(child);
    }

    // Cold starts download ~21 MB of GeoSite.dat + GeoIP.dat; avoid killing mid-download.
    let now = std::time::Instant::now();
    let cold_geodata = !missing_before.is_empty();
    let mut deadline = now
        + std::time::Duration::from_secs(if cold_geodata { 180 } else { 45 });
    let hard_cap = now + std::time::Duration::from_secs(300);
    let mut last_geo_bytes = geodata_total_bytes(&data_dir);

    let probe_host = settings.local_proxy_host();
    let mut exited = false;
    loop {
        let listeners = listening_pids_async(settings.mixed_port).await;
        let ours = listeners.iter().any(|p| *p == child_pid);
        let foreign = listeners.iter().any(|p| *p != child_pid);
        let alive = is_running(&state);
        if ours || (alive && !foreign && port_accepts_host(&probe_host, settings.mixed_port)) {
            return Ok(StartAttempt::Started);
        }
        if !alive {
            exited = true;
            break;
        }
        let tick = std::time::Instant::now();
        if cold_geodata {
            let cur_bytes = geodata_total_bytes(&data_dir);
            if cur_bytes > last_geo_bytes {
                last_geo_bytes = cur_bytes;
                let extended = tick + std::time::Duration::from_secs(60);
                if extended > deadline {
                    deadline = extended.min(hard_cap);
                }
            }
        }
        if tick >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }

    let mixed_pids = listening_pids_async(settings.mixed_port).await;
    let _ = stop_core_inner(app, false).await;

    // Never leave half-downloaded geodata files behind after killing mihomo on timeout.
    if !exited && !missing_before.is_empty() {
        for name in &missing_before {
            let _ = std::fs::remove_file(data_dir.join(name));
        }
    }

    let extra = recent_core_log_since(Some(log_offset));
    let log_hint = if extra.is_empty() {
        String::new()
    } else {
        format!(" 日志：{extra}")
    };

    if exited {
        let bad_geo = corrupted_geodata_from_log(&extra);
        if !bad_geo.is_empty() {
            return Ok(StartAttempt::CorruptedGeodata {
                files: bad_geo,
                err: AppError::from(format!(
                    "地理规则库文件损坏或下载不完整，请重试启动。{log_hint}"
                )),
            });
        }
        if mixed_pids.is_empty() && !extra.is_empty() {
            return Ok(StartAttempt::Failed(AppError::from(format!(
                "内核启动后异常退出。{log_hint}"
            ))));
        }
    }

    let holder = if mixed_pids.is_empty() {
        "未监听".into()
    } else {
        describe_pids(&mixed_pids)
    };
    let why = if exited {
        "内核进程已退出"
    } else if cold_geodata {
        "首次下载规则库（GeoSite/GeoIP）超时，请检查网络后重试"
    } else {
        "内核仍在启动，超时内没有开始监听"
    };
    Ok(StartAttempt::Failed(AppError::from(format!(
        "mixed-port {} 未能由当前内核占用（{}，现占用者：{}）。{log_hint}",
        settings.mixed_port, why, holder
    ))))
}

fn local_api_client(timeout_secs: u64) -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .build()
        .map_err(AppError::from)
}

pub async fn wait_until_ready(
    app: &AppHandle,
    settings: &AppSettings,
    attempts: u32,
) -> AppResult<()> {
    let state = app.state::<CoreState>();
    let client = local_api_client(3)?;
    let url = format!("{}/version", settings.api_base().trim_end_matches('/'));
    for _ in 0..attempts {
        if !is_running(&state) {
            let extra = recent_core_log();
            let log_hint = if extra.is_empty() {
                String::new()
            } else {
                format!(" 日志：{extra}")
            };
            return Err(AppError::from(format!("mihomo 进程已提前退出。{log_hint}")));
        }
        let mut req = client.get(&url);
        if !settings.secret.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", settings.secret));
        }
        if let Ok(resp) = req.send().await {
            if resp.status().is_success() {
                return Ok(());
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    Err(AppError::from("mihomo 已启动但控制 API 未就绪，请查看日志"))
}

pub async fn start_core_locked(
    app: &AppHandle,
    settings: &AppSettings,
    _lock: &MutexGuard<'_, ()>,
) -> AppResult<()> {
    let state = app.state::<CoreState>();
    let _starting = StartingGuard::enter(&state.starting);
    state.intentional_stop.store(false, Ordering::SeqCst);
    let res: AppResult<()> = async {
        start_core_inner(app, settings, true).await?;
        wait_until_ready(app, settings, 40).await?;
        let _ = restore_runtime_selections(settings).await;
        Ok(())
    }
    .await;
    match &res {
        Ok(()) => set_last_error(&state, None),
        Err(e) => {
            let _ = stop_core_inner(app, false).await;
            set_last_error(&state, Some(e.to_string()));
        }
    }
    res
}

pub async fn start_core_with_ports_locked(
    app: &AppHandle,
    settings: &mut AppSettings,
    allow_relocate: bool,
    _lock: &MutexGuard<'_, ()>,
) -> AppResult<bool> {
    let state = app.state::<CoreState>();
    if is_running(&state) {
        return Ok(false);
    }
    let _starting = StartingGuard::enter(&state.starting);
    state.intentional_stop.store(false, Ordering::SeqCst);
    let res: AppResult<bool> = async {
        let changed = prepare_ports_inner(settings, allow_relocate, true).await?;
        start_core_inner(app, settings, false).await?;
        wait_until_ready(app, settings, 40).await?;
        let _ = restore_runtime_selections(settings).await;
        Ok(changed)
    }
    .await;
    match &res {
        Ok(_) => set_last_error(&state, None),
        Err(e) => {
            let _ = stop_core_inner(app, false).await;
            set_last_error(&state, Some(e.to_string()));
        }
    }
    res
}

/// Restart core with optional rollback to `fallback` if starting `target` fails.
pub async fn restart_core_locked(
    app: &AppHandle,
    target: &AppSettings,
    fallback: Option<&AppSettings>,
    _lock: &MutexGuard<'_, ()>,
) -> AppResult<()> {
    let state = app.state::<CoreState>();
    let _starting = StartingGuard::enter(&state.starting);
    state.intentional_stop.store(false, Ordering::SeqCst);

    let old_pid = current_pid(app);
    let old_ports = fallback
        .map(settings_ports)
        .unwrap_or_else(|| settings_ports(target));

    stop_core_inner(app, true).await?;
    wait_ports_released(&old_ports, old_pid).await;

    let attempt: AppResult<()> = async {
        start_core_inner(app, target, false).await?;
        wait_until_ready(app, target, 40).await?;
        let _ = restore_runtime_selections(target).await;
        Ok(())
    }
    .await;

    match attempt {
        Ok(()) => {
            set_last_error(&state, None);
            Ok(())
        }
        Err(err) => {
            restore_fallback_after_failure(app, target, fallback).await;
            set_last_error(&state, Some(err.to_string()));
            Err(err)
        }
    }
}

fn settings_ports(s: &AppSettings) -> [u16; 4] {
    [s.mixed_port, controller_port(s), s.socks_port, s.http_port]
}

async fn restore_fallback_after_failure(
    app: &AppHandle,
    failed_target: &AppSettings,
    fallback: Option<&AppSettings>,
) {
    // Always stop any leftover process from the failed target (e.g. mixed-port bound
    // but controller wait_until_ready timed out) before attempting to bring `fallback` back.
    let target_pid = current_pid(app);
    let target_ports = settings_ports(failed_target);
    let _ = stop_core_inner(app, false).await;
    wait_ports_released(&target_ports, target_pid).await;

    if let Some(prev) = fallback {
        if start_core_inner(app, prev, false).await.is_ok() {
            let _ = wait_until_ready(app, prev, 30).await;
            let _ = restore_runtime_selections(prev).await;
        }
    }
}

fn foreign_holders(port: u16, our_pid: Option<u32>) -> Vec<u32> {
    listening_pids(port)
        .into_iter()
        .filter(|pid| Some(*pid) != our_pid)
        .collect()
}

fn port_held_by_us(port: u16, our_pid: Option<u32>) -> bool {
    let Some(pid) = our_pid else {
        return false;
    };
    listening_pids(port).into_iter().any(|p| p == pid)
}

fn validate_target_ports_before_stop(
    target: &AppSettings,
    our_pid: Option<u32>,
) -> AppResult<()> {
    validate_bind_address(&target.bind_address)?;
    validate_ports_distinct(target)?;

    let checks: [(&str, u16, &str, bool, bool); 4] = [
        (
            "混合",
            target.mixed_port,
            &target.bind_address,
            target.allow_lan,
            true,
        ),
        ("控制", controller_port(target), "127.0.0.1", false, false),
        (
            "Socks ",
            target.socks_port,
            &target.bind_address,
            target.allow_lan,
            true,
        ),
        (
            "Http ",
            target.http_port,
            &target.bind_address,
            target.allow_lan,
            false,
        ),
    ];

    for (label, port, bind, allow_lan, check_udp) in checks {
        if port == 0 {
            continue;
        }
        let foreign = foreign_holders(port, our_pid);
        if !foreign.is_empty() {
            return Err(AppError::from(format!(
                "{label}端口 {port} 已被 {} 占用，请关闭占用方或换一个端口",
                describe_pids(&foreign)
            )));
        }
        // Only probe OS bind on the exact port when not currently held by our own core.
        // Still probe ephemeral port 0 on the effective IP so an unavailable bind_address fails fast
        // without stopping the running core first.
        if !port_held_by_us(port, our_pid) {
            if let Err(reason) = probe_port_bindable(bind, allow_lan, port, check_udp) {
                return Err(AppError::from(format!("{label}{reason}")));
            }
        } else {
            let eff = effective_bind_addr(bind, allow_lan, 0).map_err(AppError::from)?;
            if let Err(err) = TcpListener::bind(eff) {
                if err.kind() == std::io::ErrorKind::AddrNotAvailable {
                    return Err(AppError::from(format!(
                        "监听地址 {} 在本机不可用，请留空或填 * / 127.0.0.1",
                        eff.ip()
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Transactional stop -> claim/check ports -> regenerate -> start.
/// Caller must hold `CoreState::lifecycle`.
/// If `fallback` is supplied and starting with `target` fails after stopping the old core,
/// stops any partially-started target process and restores the previous working config.
pub async fn restart_core_with_ports_locked(
    app: &AppHandle,
    target: &mut AppSettings,
    fallback: Option<&AppSettings>,
    allow_relocate: bool,
    _lock: &MutexGuard<'_, ()>,
) -> AppResult<bool> {
    let state = app.state::<CoreState>();
    let _starting = StartingGuard::enter(&state.starting);
    state.intentional_stop.store(false, Ordering::SeqCst);

    let our_pid = current_pid(app);

    if !allow_relocate {
        // Fail fast without touching the running core if target ports/bind-address are unusable.
        let target_clone = target.clone();
        tokio::task::spawn_blocking(move || {
            validate_target_ports_before_stop(&target_clone, our_pid)
        })
        .await
        .map_err(|e| AppError::from(format!("端口校验失败：{e}")))??;
    }

    let old_ports = fallback
        .map(settings_ports)
        .unwrap_or_else(|| settings_ports(target));

    stop_core_inner(app, true).await?;
    wait_ports_released(&old_ports, our_pid).await;

    let attempt: AppResult<bool> = async {
        // Already cleaned stale cores in stop_core_inner above; avoid running PowerShell again.
        let changed = prepare_ports_inner(target, allow_relocate, false).await?;
        start_core_inner(app, target, false).await?;
        wait_until_ready(app, target, 40).await?;
        let _ = restore_runtime_selections(target).await;
        Ok(changed)
    }
    .await;

    match attempt {
        Ok(changed) => {
            set_last_error(&state, None);
            Ok(changed)
        }
        Err(err) => {
            restore_fallback_after_failure(app, target, fallback).await;
            set_last_error(&state, Some(err.to_string()));
            Err(err)
        }
    }
}

pub async fn reload_config_locked(
    app: &AppHandle,
    settings: &AppSettings,
    _lock: &MutexGuard<'_, ()>,
) -> AppResult<()> {
    let state = app.state::<CoreState>();
    crate::config::regenerate(settings)?;
    if !is_running(&state) {
        if settings.tun_enabled && !crate::elevated::is_elevated() {
            return Err(AppError::from(
                "开启 TUN 需要管理员权限，请以管理员身份重新启动 AClash。",
            ));
        }
        let _starting = StartingGuard::enter(&state.starting);
    state.intentional_stop.store(false, Ordering::SeqCst);
        let res: AppResult<()> = async {
            start_core_inner(app, settings, true).await?;
            wait_until_ready(app, settings, 40).await?;
            let _ = restore_runtime_selections(settings).await;
            Ok(())
        }
        .await;
        match &res {
            Ok(()) => set_last_error(&state, None),
            Err(e) => {
                let _ = stop_core_inner(app, false).await;
                set_last_error(&state, Some(e.to_string()));
            }
        }
        return res;
    }

    let client = local_api_client(8)?;
    let path = paths::config_path()?;
    let url = format!(
        "{}/configs?force=true",
        settings.api_base().trim_end_matches('/')
    );
    let body = serde_json::json!({ "path": path.to_string_lossy() });
    let mut req = client.put(url).json(&body);
    if !settings.secret.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", settings.secret));
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            let _ = restore_runtime_selections(settings).await;
            set_last_error(&state, None);
            Ok(())
        }
        _ => {
            if settings.tun_enabled && !crate::elevated::is_elevated() {
                return Err(AppError::from(
                    "开启 TUN 需要管理员权限，请以管理员身份重新启动 AClash。",
                ));
            }
            let _starting = StartingGuard::enter(&state.starting);
    state.intentional_stop.store(false, Ordering::SeqCst);
            let old_pid = current_pid(app);
            let old_ports = settings_ports(settings);
            stop_core_inner(app, true).await?;
            wait_ports_released(&old_ports, old_pid).await;
            let res: AppResult<()> = async {
                start_core_inner(app, settings, false).await?;
                wait_until_ready(app, settings, 40).await?;
                let _ = restore_runtime_selections(settings).await;
                Ok(())
            }
            .await;
            match &res {
                Ok(()) => set_last_error(&state, None),
                Err(e) => {
                    let _ = stop_core_inner(app, false).await;
                    set_last_error(&state, Some(e.to_string()));
                }
            }
            res
        }
    }
}

pub async fn reload_config(app: &AppHandle, settings: &AppSettings) -> AppResult<()> {
    let state = app.state::<CoreState>();
    let lock = state.lifecycle.lock().await;
    reload_config_locked(app, settings, &lock).await
}

pub async fn restore_runtime_selections(settings: &AppSettings) -> AppResult<()> {
    use crate::settings::{POLICY_COMPANY, POLICY_DOMESTIC, POLICY_FINAL, POLICY_FOREIGN};

    if let Ok(Some(company)) = crate::company::load_enabled() {
        let selected = if settings.policy_company.trim().is_empty() {
            company.name.as_str()
        } else {
            settings.policy_company.as_str()
        };
        let _ = crate::api::select_proxy(settings, POLICY_COMPANY, selected).await;
    }
    let pairs = [
        (POLICY_DOMESTIC, settings.policy_domestic.as_str()),
        (POLICY_FOREIGN, settings.policy_foreign.as_str()),
        (POLICY_FINAL, settings.policy_final.as_str()),
    ];
    for (group, selected) in pairs {
        let _ = crate::api::select_proxy(settings, group, selected).await;
    }
    if let Some(node) = settings.selected_proxy.as_deref().filter(|s| !s.is_empty()) {
        let _ = crate::api::select_proxy(settings, "PROXY", node).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        corrupted_geodata_from_log, effective_bind_addr, parse_netstat_listening_pids,
        seed_bundled_geodata, validate_bind_address, validate_ports_distinct,
    };
    use crate::settings::AppSettings;
    use std::net::SocketAddr;

    #[test]
    fn parses_ipv4_and_ipv6_tcp_listeners() {
        let sample = r#"
Active Connections

  Proto  Local Address          Foreign Address        State           PID
  TCP    127.0.0.1:7890         0.0.0.0:0              LISTENING       1111
  TCP    0.0.0.0:17890          0.0.0.0:0              LISTENING       2222
  TCP    [::]:7890              [::]:0                 LISTENING       3333
  TCP    [::1]:7890             [::]:0                 ESTABLISHED     4444
  UDP    127.0.0.1:7890         *:*                                    5555
"#;
        assert_eq!(parse_netstat_listening_pids(sample, 7890), vec![1111, 3333]);
        assert_eq!(parse_netstat_listening_pids(sample, 17890), vec![2222]);
    }

    #[test]
    fn validates_bind_address_and_allow_lan_behavior() {
        assert!(validate_bind_address("").is_ok());
        assert!(validate_bind_address("*").is_ok());
        assert!(validate_bind_address("127.0.0.1").is_ok());
        assert!(validate_bind_address("[::1]").is_ok());
        assert!(validate_bind_address("localhost").is_err());
        assert!(validate_bind_address("127.0.0.1:7890").is_err());

        // When allow_lan is false, `*` still probes loopback to match mihomo.
        assert_eq!(
            effective_bind_addr("*", false, 7890).unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 7890))
        );
        assert_eq!(
            effective_bind_addr("", true, 7890).unwrap(),
            SocketAddr::from(([0, 0, 0, 0], 7890))
        );
    }

    #[test]
    fn rejects_duplicate_ports() {
        let mut s = AppSettings::default();
        s.mixed_port = 7890;
        s.external_controller = "127.0.0.1:7890".into();
        assert!(validate_ports_distinct(&s).is_err());

        s.external_controller = "127.0.0.1:9090".into();
        s.socks_port = 7890;
        assert!(validate_ports_distinct(&s).is_err());

        s.socks_port = 7891;
        assert!(validate_ports_distinct(&s).is_ok());
    }

    #[test]
    fn detects_corrupted_geodata_from_mihomo_log() {
        let log = r#"time="2026-12-03T16:56:54+08:00" level=fatal msg="Parse config error: rules[18] [GEOSITE,discord,国外] error: load GeoSite data error, failed to decode geodata file: GeoSite.dat, base error: list discord not found in GeoSite.dat""#;
        assert_eq!(corrupted_geodata_from_log(log), vec!["GeoSite.dat"]);

        let geoip_log = r#"level=fatal msg="load GeoIP data error, failed to decode geodata file: GeoIP.dat""#;
        assert_eq!(corrupted_geodata_from_log(geoip_log), vec!["GeoIP.dat"]);

        let unrelated = r#"level=fatal msg="Start Mixed(http+socks) server error: listen tcp 127.0.0.1:7890: bind""#;
        assert!(corrupted_geodata_from_log(unrelated).is_empty());
    }

    #[test]
    fn seeds_missing_geodata_without_overwriting_existing() {
        let base = std::env::temp_dir().join(format!(
            "aclash-seed-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let res = base.join("resources");
        let data = base.join("data");
        std::fs::create_dir_all(&res).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let fake_bin = res.join("mihomo.exe");
        std::fs::write(&fake_bin, b"bin").unwrap();
        std::fs::write(res.join("GeoSite.dat"), b"bundled-site").unwrap();
        std::fs::write(res.join("GeoIP.dat"), b"bundled-ip").unwrap();
        // Existing non-empty GeoIP.dat must be preserved; empty GeoSite.dat must be replaced.
        std::fs::write(data.join("GeoIP.dat"), b"newer-user-ip").unwrap();
        std::fs::write(data.join("GeoSite.dat"), b"").unwrap();

        seed_bundled_geodata(&fake_bin, &data);

        assert_eq!(std::fs::read(data.join("GeoSite.dat")).unwrap(), b"bundled-site");
        assert_eq!(std::fs::read(data.join("GeoIP.dat")).unwrap(), b"newer-user-ip");
        let _ = std::fs::remove_dir_all(&base);
    }
}

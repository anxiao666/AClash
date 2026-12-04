use std::path::Path;
use std::process::Command;

use crate::error::{AppError, AppResult};

const RUN_VALUE: &str = "AClash";
const TASK_NAME: &str = "AClash";

#[cfg(windows)]
fn set_run_key() -> AppResult<()> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
    };

    let exe = std::env::current_exe().map_err(|e| AppError::from(e.to_string()))?;
    let cmd = format!("\"{}\"", exe.display());

    unsafe {
        let mut hkey = std::ptr::null_mut();
        let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
            .encode_utf16()
            .collect();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if status != ERROR_SUCCESS {
            return Err(AppError::from(format!("打开开机自启注册表失败：{status}")));
        }
        let name: Vec<u16> = format!("{RUN_VALUE}\0").encode_utf16().collect();
        let mut value: Vec<u16> = cmd.encode_utf16().collect();
        value.push(0);
        let bytes = (value.len() * 2) as u32;
        let write_status = RegSetValueExW(
            hkey,
            name.as_ptr(),
            0,
            REG_SZ,
            value.as_ptr() as *const u8,
            bytes,
        );
        RegCloseKey(hkey);
        if write_status != ERROR_SUCCESS {
            return Err(AppError::from(format!(
                "写入开机自启注册表失败：{write_status}"
            )));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn clear_run_key() {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };

    unsafe {
        let mut hkey = std::ptr::null_mut();
        let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
            .encode_utf16()
            .collect();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if status != ERROR_SUCCESS {
            return;
        }
        let name: Vec<u16> = format!("{RUN_VALUE}\0").encode_utf16().collect();
        let _ = RegDeleteValueW(hkey, name.as_ptr());
        RegCloseKey(hkey);
    }
}

#[cfg(windows)]
fn run_key_enabled() -> bool {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ, REG_SZ,
    };

    unsafe {
        let mut hkey = std::ptr::null_mut();
        let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
            .encode_utf16()
            .collect();
        let status = RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey);
        if status != ERROR_SUCCESS {
            return false;
        }
        let name: Vec<u16> = format!("{RUN_VALUE}\0").encode_utf16().collect();
        let mut typ = 0u32;
        let mut size = 0u32;
        let query = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut typ,
            std::ptr::null_mut(),
            &mut size,
        );
        RegCloseKey(hkey);
        query == ERROR_SUCCESS && typ == REG_SZ
    }
}

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(windows)]
fn task_exists() -> bool {
    let mut cmd = Command::new("schtasks");
    cmd.args(["/Query", "/TN", TASK_NAME]);
    hide_console(&mut cmd);
    let Ok(output) = cmd.output() else {
        return false;
    };
    if output.status.success() {
        return true;
    }
    // Non-elevated queries against an elevated task can fail with "Access is denied"
    // rather than "cannot find the file specified"; treat access-denied as existing.
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    stderr.contains("access is denied") || stderr.contains("拒绝访问")
}

#[cfg(windows)]
fn delete_task() -> AppResult<()> {
    if !task_exists() {
        return Ok(());
    }
    let mut cmd = Command::new("schtasks");
    cmd.args(["/Delete", "/TN", TASK_NAME, "/F"]);
    hide_console(&mut cmd);
    let output = cmd
        .output()
        .map_err(|e| AppError::from(format!("删除开机自启计划任务失败：{e}")))?;
    if !output.status.success() {
        if !crate::elevated::is_elevated() {
            return Err(AppError::from(
                "关闭管理员开机自启需要以管理员身份运行 AClash",
            ));
        }
        let err = String::from_utf8_lossy(&output.stderr);
        let out = String::from_utf8_lossy(&output.stdout);
        let detail = if !err.trim().is_empty() {
            err.trim().to_string()
        } else {
            out.trim().to_string()
        };
        return Err(AppError::from(format!(
            "关闭管理员开机自启失败：{detail}"
        )));
    }
    Ok(())
}

#[cfg(windows)]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Logon task with highest privileges — required for TUN after reboot.
#[cfg(windows)]
fn task_xml(exe: &Path) -> String {
    let command = xml_escape(&exe.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Start AClash elevated at user logon</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
    </Exec>
  </Actions>
</Task>
"#
    )
}

#[cfg(windows)]
fn create_elevated_logon_task() -> AppResult<()> {
    use crate::elevated;

    if !elevated::is_elevated() {
        return Err(AppError::from(
            "设置管理员开机自启需要以管理员身份运行 AClash",
        ));
    }

    let exe = std::env::current_exe().map_err(|e| AppError::from(e.to_string()))?;
    let xml = task_xml(&exe);
    let tmp = std::env::temp_dir().join("aclash-autostart-task.xml");
    // schtasks expects UTF-16 LE with BOM for /XML
    let mut utf16: Vec<u8> = vec![0xFF, 0xFE];
    for unit in xml.encode_utf16() {
        utf16.push((unit & 0xFF) as u8);
        utf16.push((unit >> 8) as u8);
    }
    std::fs::write(&tmp, utf16).map_err(|e| AppError::from(e.to_string()))?;

    let _ = delete_task();
    let mut cmd = Command::new("schtasks");
    cmd.args([
        "/Create",
        "/TN",
        TASK_NAME,
        "/XML",
        &tmp.to_string_lossy(),
        "/F",
    ]);
    hide_console(&mut cmd);
    let status = cmd
        .output()
        .map_err(|e| AppError::from(format!("创建计划任务失败：{e}")))?;
    let _ = std::fs::remove_file(&tmp);

    if !status.status.success() {
        let err = String::from_utf8_lossy(&status.stderr);
        let out = String::from_utf8_lossy(&status.stdout);
        let detail = if !err.trim().is_empty() {
            err.trim().to_string()
        } else {
            out.trim().to_string()
        };
        return Err(AppError::from(format!(
            "创建管理员开机自启失败：{detail}"
        )));
    }
    Ok(())
}

#[cfg(windows)]
pub fn is_enabled() -> bool {
    task_exists() || run_key_enabled()
}

#[cfg(not(windows))]
pub fn is_enabled() -> bool {
    false
}

#[cfg(windows)]
pub fn set_enabled(enabled: bool) -> AppResult<()> {
    if enabled {
        if crate::elevated::is_elevated() {
            create_elevated_logon_task()?;
            // Drop the non-elevated Run key so only the elevated task remains.
            clear_run_key();
        } else {
            // Non-elevated users can still enable standard logon autostart (System Proxy mode).
            set_run_key()?;
        }
    } else {
        clear_run_key();
        delete_task()?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_enabled(_enabled: bool) -> AppResult<()> {
    Err(AppError::from("当前平台不支持开机自启"))
}

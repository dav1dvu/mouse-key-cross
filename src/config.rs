use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::transport::{DEFAULT_DATA_PORT, DEFAULT_DISCOVERY_PORT};

pub const DEFAULT_SYNC_PORT: u16 = 24802;
pub const DEFAULT_AUDIO_PORT: u16 = 24803;
pub const AUTOSTART_SEARCH_TIMEOUT_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    Vi,
    En,
}

impl Default for Language {
    fn default() -> Self {
        Self::Vi
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub language: Language,
    pub autostart_with_windows: bool,
    pub peer_offset: (i32, i32),
    /// Canonical offset of Machine B relative to Machine A (synced & saved on both PCs).
    #[serde(default)]
    pub b_offset_from_a: Option<(i32, i32)>,
    /// Unix epoch milliseconds when the user last changed the display arrangement.
    #[serde(default)]
    pub layout_updated_at_ms: u64,
    pub download_dir: String,
    pub clipboard_sync_enabled: bool,
    pub manual_peer_ip: String,
    /// `None` means all local mice are shared; `Some(ids)` restricts sharing to those device IDs.
    pub shared_mouse_ids: Option<Vec<String>>,
    /// `None` means all local keyboards are shared; `Some(ids)` restricts sharing to those device IDs.
    pub shared_keyboard_ids: Option<Vec<String>>,
    pub data_port: u16,
    pub discovery_port: u16,
    pub sync_port: u16,
    pub audio_port: u16,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: Language::Vi,
            autostart_with_windows: false,
            peer_offset: (1920, 0),
            b_offset_from_a: None,
            layout_updated_at_ms: 0,
            download_dir: default_download_dir().to_string_lossy().into_owned(),
            clipboard_sync_enabled: true,
            manual_peer_ip: String::new(),
            shared_mouse_ids: None,
            shared_keyboard_ids: None,
            data_port: DEFAULT_DATA_PORT,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            sync_port: DEFAULT_SYNC_PORT,
            audio_port: DEFAULT_AUDIO_PORT,
        }
    }
}

pub fn default_download_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        PathBuf::from(profile)
            .join("Downloads")
            .join("MouseKeyCross")
    } else {
        PathBuf::from("MouseKeyCross_Downloads")
    }
}

pub fn config_file_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        PathBuf::from(appdata)
            .join("MouseKeyCross")
            .join("config.json")
    } else {
        PathBuf::from("mouse-key-cross-config.json")
    }
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_file_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            let mut cfg = Self::default();
            cfg.autostart_with_windows = is_windows_autostart_enabled();
            return cfg;
        };
        let mut cfg: Self = serde_json::from_str(&raw).unwrap_or_default();
        cfg.autostart_with_windows = is_windows_autostart_enabled();
        cfg
    }

    pub fn save(&self) -> Result<()> {
        let path = config_file_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create config dir {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self).context("failed to serialize config")?;
        std::fs::write(&path, json)
            .with_context(|| format!("failed to write config to {}", path.display()))?;
        Ok(())
    }

    pub fn is_mouse_shared(&self, device_id: &str) -> bool {
        match &self.shared_mouse_ids {
            None => true,
            Some(list) => list.iter().any(|id| id == device_id),
        }
    }

    pub fn is_keyboard_shared(&self, device_id: &str) -> bool {
        match &self.shared_keyboard_ids {
            None => true,
            Some(list) => list.iter().any(|id| id == device_id),
        }
    }
}

const AUTOSTART_TASK_NAME: &str = "MouseKeyCross";

/// Builds a Task Scheduler XML definition that launches `exe_path --autostart` at logon
/// with `HighestAvailable` (Administrator) privileges and ZERO UAC prompt, even on laptop battery.
pub fn build_autostart_task_xml(exe_path: &str) -> String {
    let escaped = exe_path
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>MouseKeyCross Elevated Autostart</Description>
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
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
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
      <Command>{escaped}</Command>
      <Arguments>--autostart</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

#[cfg(windows)]
fn delete_legacy_run_registry_entry() {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };

    let subkey = wide_null("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let value_name = wide_null("MouseKeyCross");
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        ) == 0
        {
            let _ = RegDeleteValueW(hkey, value_name.as_ptr());
            RegCloseKey(hkey);
        }
    }
}

/// Checks whether MouseKeyCross is registered in Windows Task Scheduler (elevated autostart)
/// or legacy `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
#[cfg(windows)]
pub fn is_windows_autostart_enabled() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let task_exists = std::process::Command::new("schtasks.exe")
        .args(["/Query", "/TN", AUTOSTART_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if task_exists {
        return true;
    }

    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    let subkey = wide_null("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let value_name = wide_null("MouseKeyCross");
    let mut hkey: HKEY = std::ptr::null_mut();

    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut data_len: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            value_name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut data_len,
        );
        RegCloseKey(hkey);
        status == 0 && data_len > 0
    }
}

#[cfg(not(windows))]
pub fn is_windows_autostart_enabled() -> bool {
    false
}

/// Enables or disables starting MouseKeyCross with Windows via Task Scheduler (`HighestAvailable`),
/// so elevated (`requireAdministrator`) autostart runs silently on login with ZERO UAC prompt.
#[cfg(windows)]
pub fn set_windows_autostart(enable: bool) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Always clean up legacy HKCU Run entry (Windows silently blocks requireAdministrator apps in HKCU\Run).
    delete_legacy_run_registry_entry();

    if enable {
        let exe_path = std::env::current_exe()
            .context("failed to determine current executable path")?;
        let xml = build_autostart_task_xml(&exe_path.to_string_lossy());
        // Task Scheduler XML expects UTF-16LE with BOM
        let mut utf16_bytes = Vec::with_capacity(2 + xml.len() * 2);
        utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
        for u in xml.encode_utf16() {
            utf16_bytes.extend_from_slice(&u.to_le_bytes());
        }

        let tmp_xml = std::env::temp_dir().join("mouse_key_cross_autostart.xml");
        std::fs::write(&tmp_xml, &utf16_bytes)
            .with_context(|| format!("failed to write temp task XML {}", tmp_xml.display()))?;

        let output = std::process::Command::new("schtasks.exe")
            .args([
                "/Create",
                "/TN",
                AUTOSTART_TASK_NAME,
                "/XML",
                &tmp_xml.to_string_lossy(),
                "/F",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .context("failed to execute schtasks.exe")?;
        let _ = std::fs::remove_file(&tmp_xml);

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("failed to create elevated autostart task: {}", stderr.trim());
        }
    } else {
        let _ = std::process::Command::new("schtasks.exe")
            .args(["/Delete", "/TN", AUTOSTART_TASK_NAME, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_windows_autostart(_enable: bool) -> Result<()> {
    Ok(())
}

#[cfg(windows)]
fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_and_device_filter_defaults() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.language, Language::Vi);
        assert!(cfg.is_mouse_shared("any-mouse"));
        assert!(cfg.is_keyboard_shared("any-kb"));

        cfg.shared_mouse_ids = Some(vec!["mouse-1".to_string()]);
        assert!(cfg.is_mouse_shared("mouse-1"));
        assert!(!cfg.is_mouse_shared("mouse-2"));

        let json = serde_json::to_string(&cfg).expect("serialize");
        let parsed: AppConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed.peer_offset, cfg.peer_offset);
        assert_eq!(parsed.shared_mouse_ids, cfg.shared_mouse_ids);
    }

    #[test]
    fn autostart_task_xml_requests_highest_and_escapes_path() {
        let xml = build_autostart_task_xml(r#"C:\Apps\A&B\mouse-key-cross.exe"#);
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains("<Arguments>--autostart</Arguments>"));
        assert!(xml.contains(r#"C:\Apps\A&amp;B\mouse-key-cross.exe"#));
    }
}

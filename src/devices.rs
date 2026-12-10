use serde::{Deserialize, Serialize};

use crate::topology::{enumerate_local_monitors, MonitorRect};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputDeviceKind {
    Mouse,
    Keyboard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputDeviceInfo {
    /// Persistent device path / ID (used for config persistence).
    pub id: String,
    /// Runtime Win32 HANDLE value (used on the hot path for O(1) Raw Input matching).
    pub handle_raw: u64,
    /// Human-readable device name.
    pub name: String,
    pub kind: InputDeviceKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostInventory {
    pub hostname: String,
    pub ip: String,
    pub monitors: Vec<MonitorRect>,
    pub mice: Vec<InputDeviceInfo>,
    pub keyboards: Vec<InputDeviceInfo>,
    pub speakers: Vec<AudioDeviceInfo>,
}

impl HostInventory {
    pub fn collect_local(primary_ip: String) -> Self {
        let hostname = get_hostname();
        let monitors = enumerate_local_monitors();
        let (mice, keyboards) = enumerate_input_devices();
        let speakers = enumerate_audio_outputs();
        Self {
            hostname,
            ip: primary_ip,
            monitors,
            mice,
            keyboards,
            speakers,
        }
    }
}

pub fn get_hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Windows-PC".to_string())
}

/// Enumerates all physical mice and keyboards via Win32 Raw Input API,
/// resolving friendly names from the Windows registry when available.
#[cfg(windows)]
pub fn enumerate_input_devices() -> (Vec<InputDeviceInfo>, Vec<InputDeviceInfo>) {
    use std::mem::size_of;
    use windows_sys::Win32::UI::Input::{
        GetRawInputDeviceInfoW, GetRawInputDeviceList, RAWINPUTDEVICELIST, RIDI_DEVICENAME,
        RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    };

    let mut num_devices: u32 = 0;
    let item_size = size_of::<RAWINPUTDEVICELIST>() as u32;
    unsafe {
        if GetRawInputDeviceList(std::ptr::null_mut(), &mut num_devices, item_size) != 0
            || num_devices == 0
        {
            return (Vec::new(), Vec::new());
        }
    }

    let mut list: Vec<RAWINPUTDEVICELIST> = vec![
        RAWINPUTDEVICELIST {
            hDevice: std::ptr::null_mut(),
            dwType: 0,
        };
        num_devices as usize
    ];
    let count = unsafe { GetRawInputDeviceList(list.as_mut_ptr(), &mut num_devices, item_size) };
    if count == u32::MAX {
        return (Vec::new(), Vec::new());
    }

    let mut mice = Vec::new();
    let mut keyboards = Vec::new();

    for dev in list.into_iter().take(count as usize) {
        let kind = if dev.dwType == RIM_TYPEMOUSE {
            InputDeviceKind::Mouse
        } else if dev.dwType == RIM_TYPEKEYBOARD {
            InputDeviceKind::Keyboard
        } else {
            continue;
        };

        let mut name_len: u32 = 0;
        unsafe {
            GetRawInputDeviceInfoW(
                dev.hDevice,
                RIDI_DEVICENAME,
                std::ptr::null_mut(),
                &mut name_len,
            );
        }
        let device_path = if name_len > 0 && name_len < 4096 {
            let mut buf = vec![0u16; name_len as usize];
            let got = unsafe {
                GetRawInputDeviceInfoW(
                    dev.hDevice,
                    RIDI_DEVICENAME,
                    buf.as_mut_ptr() as *mut _,
                    &mut name_len,
                )
            };
            if got != u32::MAX {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                String::from_utf16_lossy(&buf[..end])
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        // Skip virtual RDP / terminal service phantom devices
        if device_path.contains("ROOT#RDP_") {
            continue;
        }

        let handle_raw = dev.hDevice as usize as u64;
        let friendly = resolve_friendly_name(&device_path, kind, match kind {
            InputDeviceKind::Mouse => mice.len() + 1,
            InputDeviceKind::Keyboard => keyboards.len() + 1,
        });

        let id = if device_path.is_empty() {
            format!("{:?}-{}", kind, handle_raw)
        } else {
            device_path
        };

        let info = InputDeviceInfo {
            id,
            handle_raw,
            name: friendly,
            kind,
        };

        match kind {
            InputDeviceKind::Mouse => mice.push(info),
            InputDeviceKind::Keyboard => keyboards.push(info),
        }
    }

    (mice, keyboards)
}

#[cfg(windows)]
fn resolve_friendly_name(device_path: &str, kind: InputDeviceKind, index: usize) -> String {
    // Device path looks like: \\?\HID#VID_046D&PID_C077#7&12345&0&0000#{guid}
    let trimmed = device_path.trim_start_matches("\\\\?\\");
    let parts: Vec<&str> = trimmed.split('#').collect();
    if parts.len() >= 3 {
        let reg_path = format!(
            "SYSTEM\\CurrentControlSet\\Enum\\{}\\{}\\{}",
            parts[0], parts[1], parts[2]
        );
        if let Some(desc) = read_hklm_string(&reg_path, "FriendlyName")
            .or_else(|| read_hklm_string(&reg_path, "DeviceDesc"))
        {
            // DeviceDesc often has format "@msmouse.inf,%hid.mousedevice%;HID-compliant mouse"
            let clean = desc
                .rsplit(';')
                .next()
                .unwrap_or(&desc)
                .trim()
                .to_string();
            if !clean.is_empty() {
                return format!("{clean} (#{index})");
            }
        }
    }

    match kind {
        InputDeviceKind::Mouse => format!("Mouse #{index}"),
        InputDeviceKind::Keyboard => format!("Keyboard #{index}"),
    }
}

#[cfg(windows)]
fn read_hklm_string(subkey: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    };

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let value_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey: HKEY = std::ptr::null_mut();

    unsafe {
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey_w.as_ptr(),
            0,
            KEY_READ,
            &mut hkey,
        ) != 0
        {
            return None;
        }
        let mut size: u32 = 0;
        if RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        ) != 0
            || size == 0
            || size > 4096
        {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (size as usize + 1) / 2];
        let res = RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut u8,
            &mut size,
        );
        RegCloseKey(hkey);
        if res != 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

#[cfg(not(windows))]
pub fn enumerate_input_devices() -> (Vec<InputDeviceInfo>, Vec<InputDeviceInfo>) {
    (Vec::new(), Vec::new())
}

/// Enumerates all available audio output speakers/headphones via `cpal` (WASAPI on Windows).
pub fn enumerate_audio_outputs() -> Vec<AudioDeviceInfo> {
    use cpal::traits::{DeviceTrait, HostTrait};

    let host = cpal::default_host();
    let default_name = host
        .default_output_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();

    let mut out = Vec::new();
    if let Ok(devices) = host.output_devices() {
        for (idx, dev) in devices.enumerate() {
            if let Ok(name) = dev.name() {
                let is_default = !default_name.is_empty() && name == default_name;
                out.push(AudioDeviceInfo {
                    id: format!("spk-{idx}-{name}"),
                    name,
                    is_default,
                });
            }
        }
    }
    out
}

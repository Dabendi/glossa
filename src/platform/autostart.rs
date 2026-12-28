//! Windows HKCU Run registry helper for launch-at-login support.

use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};

const REG_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const APP_VALUE_NAME: &str = "Glossa";

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// Build a quoted launch command for the current executable or an explicit override path.
/// Appends `--background` so Windows startup launches silently into the system tray.
pub fn build_launch_command(exe_override: Option<&Path>) -> String {
    let exe_path: PathBuf = match exe_override {
        Some(path) => path.to_path_buf(),
        None => std::env::current_exe().unwrap_or_else(|_| PathBuf::from("glossa-rs.exe")),
    };
    format!("\"{}\" --background", exe_path.display())
}

/// Return the registered HKCU Run command string, or `None` if not present or blank.
pub fn get_autostart_command(value_name: Option<&str>) -> Option<String> {
    let name = value_name.unwrap_or(APP_VALUE_NAME);
    let subkey = to_wide(REG_PATH);
    let val_name = to_wide(name);

    let mut hkey = HKEY::default();
    let open_status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if open_status != ERROR_SUCCESS || hkey.is_invalid() {
        return None;
    }
    let _guard = RegKeyGuard(hkey);

    let mut reg_type = REG_VALUE_TYPE(0);
    let mut byte_len: u32 = 0;
    let query_size_status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        )
    };
    if query_size_status != ERROR_SUCCESS || byte_len == 0 {
        return None;
    }
    if reg_type != REG_SZ && reg_type != REG_EXPAND_SZ {
        return None;
    }

    let mut buf = vec![0u8; byte_len as usize];
    let query_val_status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        )
    };
    if query_val_status != ERROR_SUCCESS {
        return None;
    }

    let usable = (byte_len as usize).min(buf.len());
    let u16_units: Vec<u16> = buf[..usable]
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    let end = u16_units
        .iter()
        .position(|&ch| ch == 0)
        .unwrap_or(u16_units.len());
    let decoded = String::from_utf16_lossy(&u16_units[..end]);
    if decoded.trim().is_empty() {
        None
    } else {
        Some(decoded)
    }
}

/// Return `true` if the HKCU Run value exists and is non-empty.
pub fn is_autostart_enabled(value_name: Option<&str>) -> bool {
    get_autostart_command(value_name).is_some()
}

/// Enable or disable the HKCU Run startup entry and return the resulting state.
pub fn set_autostart(
    enabled: bool,
    exe_override: Option<&Path>,
    value_name: Option<&str>,
) -> bool {
    let name = value_name.unwrap_or(APP_VALUE_NAME);
    let subkey = to_wide(REG_PATH);
    let val_name = to_wide(name);

    if enabled {
        let command = build_launch_command(exe_override);
        let wide_cmd = to_wide(&command);
        let bytes: Vec<u8> = wide_cmd
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();

        let mut hkey = HKEY::default();
        let create_status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
        };
        if create_status == ERROR_SUCCESS && !hkey.is_invalid() {
            let _guard = RegKeyGuard(hkey);
            unsafe {
                let _ = RegSetValueExW(
                    hkey,
                    PCWSTR(val_name.as_ptr()),
                    0,
                    REG_SZ,
                    Some(&bytes),
                );
            }
        }
    } else {
        let mut hkey = HKEY::default();
        let open_status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if open_status == ERROR_SUCCESS && !hkey.is_invalid() {
            let _guard = RegKeyGuard(hkey);
            unsafe {
                let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
            }
        }
    }

    is_autostart_enabled(Some(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    struct CleanupRegistryValue(String);

    impl Drop for CleanupRegistryValue {
        fn drop(&mut self) {
            let _ = set_autostart(false, None, Some(&self.0));
        }
    }

    #[test]
    fn build_launch_command_quotes_override_and_default() {
        let override_path = Path::new(r"C:\Program Files\Glossa\glossa-rs.exe");
        assert_eq!(
            build_launch_command(Some(override_path)),
            r#""C:\Program Files\Glossa\glossa-rs.exe" --background"#
        );

        let default_cmd = build_launch_command(None);
        assert!(default_cmd.starts_with('"'));
        assert!(default_cmd.ends_with("\" --background"));
        assert!(default_cmd.len() > 16);
    }

    #[test]
    fn enable_query_and_disable_temp_registry_entry() {
        let value_name = format!("GlossaRs_UnitTest_{}", Uuid::new_v4().simple());
        let _cleanup = CleanupRegistryValue(value_name.clone());

        assert!(!set_autostart(false, None, Some(&value_name)));
        assert!(!is_autostart_enabled(Some(&value_name)));
        assert_eq!(get_autostart_command(Some(&value_name)), None);

        let custom_exe = Path::new(r"C:\Tools\Glossa\glossa-rs.exe");
        assert!(set_autostart(true, Some(custom_exe), Some(&value_name)));
        assert!(is_autostart_enabled(Some(&value_name)));
        assert_eq!(
            get_autostart_command(Some(&value_name)),
            Some(build_launch_command(Some(custom_exe)))
        );

        assert!(!set_autostart(false, None, Some(&value_name)));
        assert!(!is_autostart_enabled(Some(&value_name)));
        assert_eq!(get_autostart_command(Some(&value_name)), None);
    }
}

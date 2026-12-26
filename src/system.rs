//! Windows features: efficiency cores, display power, start with Windows.
use std::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HANDLE},
        System::{
            Power::{DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWERBROADCAST_SETTING, PowerSettingRegisterNotification},
            Registry::*,
            SystemInformation::GetSystemCpuSetInformation,
            Threading::{GetCurrentProcess, GetProcessAffinityMask, SetProcessAffinityMask},
        },
        UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_POWERSETTINGCHANGE},
    },
    core::{GUID, HSTRING, PCWSTR, w},
};

/// Affinity mask of the efficiency cores, None if all cores are alike.
pub fn efficiency_cores() -> Option<usize> {
    let mut size = 0;
    unsafe {
        let _ = GetSystemCpuSetInformation(None, 0, &mut size, None, None);
        let mut buffer = vec![0u8; size as usize];
        if !GetSystemCpuSetInformation(Some(buffer.as_mut_ptr().cast()), size, &mut size, None, None).as_bool() {
            return None;
        }
        cores_by_efficiency(&buffer)
    }
}

/// Reads SYSTEM_CPU_SET_INFORMATION entries, which state their own size.
fn cores_by_efficiency(buffer: &[u8]) -> Option<usize> {
    let mut cores = Vec::new();
    let mut rest = buffer;
    while rest.len() >= 19 {
        let length = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        // shortcut: first processor group only, enough up to 64 threads
        if rest[12] == 0 && rest[14] < 64 {
            cores.push((rest[18], 1usize << rest[14]));
        }
        rest = rest.get(length.max(19)..).unwrap_or_default();
    }
    let slowest = cores.iter().map(|core| core.0).min()?;
    let mask = cores.iter().filter(|core| core.0 == slowest).map(|core| core.1).sum();
    cores.iter().any(|core| core.0 != slowest).then_some(mask)
}

/// Keep this program on the efficiency cores, or let it use every core again.
pub fn use_efficiency_cores(only: bool) {
    unsafe {
        let (mut process, mut all) = (0, 0);
        if GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut all).is_ok() {
            let mask = only.then(efficiency_cores).flatten().unwrap_or(all);
            let _ = SetProcessAffinityMask(GetCurrentProcess(), mask);
        }
    }
}

static DISPLAY_ON: AtomicBool = AtomicBool::new(true);

pub fn display_is_on() -> bool {
    DISPLAY_ON.load(Ordering::Relaxed)
}

/// Keep `display_is_on` up to date for as long as the program runs.
pub fn watch_display() {
    unsafe extern "system" fn changed(_context: *const c_void, event: u32, setting: *const c_void) -> u32 {
        if event == PBT_POWERSETTINGCHANGE && !setting.is_null() {
            let state = unsafe { (*setting.cast::<POWERBROADCAST_SETTING>()).Data[0] };
            DISPLAY_ON.store(state != 0, Ordering::Relaxed);
        }
        0
    }
    const CONSOLE_DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);
    let parameters = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS { Callback: Some(changed), Context: std::ptr::null_mut() }));
    let mut registration = std::ptr::null_mut();
    unsafe {
        let _ = PowerSettingRegisterNotification(&CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_CALLBACK, HANDLE((parameters as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast()), &mut registration);
    }
}

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_NAME: PCWSTR = w!("Goviaty");

pub fn starts_with_windows() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

/// Also call this at start, so that the entry follows the program if it was moved.
pub fn start_with_windows(enable: bool) -> bool {
    let result = unsafe {
        if enable {
            let command = HSTRING::from(format!("\"{}\" --background", std::env::current_exe().unwrap_or_default().display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, REG_SZ.0, Some(command.as_ptr().cast()), (command.len() as u32 + 1) * 2)
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME)
        }
    };
    result == ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_the_slower_kind_of_core() {
        let entry = |logical: u8, efficiency: u8| {
            let mut bytes = [0u8; 32];
            (bytes[0], bytes[14], bytes[18]) = (32, logical, efficiency);
            bytes
        };
        assert_eq!(cores_by_efficiency(&[entry(0, 1), entry(1, 0), entry(2, 0)].concat()), Some(0b110));
        assert_eq!(cores_by_efficiency(&[entry(0, 0), entry(1, 0)].concat()), None);
    }
}

use std::ffi::c_void;
use std::mem::size_of;
use tokio::sync::mpsc;
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothDevice};
use windows::Win32::Devices::Bluetooth::{
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_FIND_RADIO_PARAMS,
    BLUETOOTH_SERVICE_ENABLE, BluetoothEnumerateInstalledServices, BluetoothFindDeviceClose,
    BluetoothFindFirstDevice, BluetoothFindFirstRadio, BluetoothFindNextDevice,
    BluetoothFindRadioClose, BluetoothGetDeviceInfo, BluetoothSetServiceState,
    HBLUETOOTH_DEVICE_FIND,
};
use windows::Win32::Foundation::{BOOL, CloseHandle, ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::GUID;

use crate::model::{Device, DeviceUpdate, default_status};

// IOCTL_BTH_DISCONNECT_DEVICE (bthioctl.h)
const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x0041_000C;

const AUDIO_SERVICE_GUIDS: &[GUID] = &[
    GUID::from_u128(0x0000_110b_0000_1000_8000_0080_5f9b_34fb), // Audio Sink (A2DP)
    GUID::from_u128(0x0000_110a_0000_1000_8000_0080_5f9b_34fb), // Audio Source (A2DP)
    GUID::from_u128(0x0000_110d_0000_1000_8000_0080_5f9b_34fb), // Advanced Audio Distribution
    GUID::from_u128(0x0000_110e_0000_1000_8000_0080_5f9b_34fb), // AVRCP
    GUID::from_u128(0x0000_111e_0000_1000_8000_0080_5f9b_34fb), // Handsfree (HFP)
    GUID::from_u128(0x0000_1108_0000_1000_8000_0080_5f9b_34fb), // Headset (HSP)
    GUID::from_u128(0x0000_1131_0000_1000_8000_0080_5f9b_34fb), // Headset HS
];

const CONNECT_AUDIO_GUIDS: &[GUID] = &[
    GUID::from_u128(0x0000_110b_0000_1000_8000_0080_5f9b_34fb), // Audio Sink (A2DP)
    GUID::from_u128(0x0000_111e_0000_1000_8000_0080_5f9b_34fb), // Handsfree (HFP)
    GUID::from_u128(0x0000_1108_0000_1000_8000_0080_5f9b_34fb), // Headset (HSP)
];

struct RadioHandle(HANDLE);

impl Drop for RadioHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct DeviceFindGuard(HBLUETOOTH_DEVICE_FIND);

impl Drop for DeviceFindGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = BluetoothFindDeviceClose(self.0);
            }
        }
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr.is_ok(),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn open_first_radio() -> Option<RadioHandle> {
    let params = BLUETOOTH_FIND_RADIO_PARAMS {
        dwSize: size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
    };
    let mut radio = HANDLE::default();
    let find_handle = unsafe { BluetoothFindFirstRadio(&params, &mut radio) }.ok()?;
    unsafe {
        let _ = BluetoothFindRadioClose(find_handle);
    }
    if radio.is_invalid() {
        None
    } else {
        Some(RadioHandle(radio))
    }
}

pub fn has_bluetooth_radio() -> bool {
    open_first_radio().is_some()
}

pub fn list_devices(issue_inquiry: bool) -> Result<Vec<Device>, String> {
    let radio = open_first_radio()
        .ok_or_else(|| "Nessun adattatore Bluetooth disponibile".to_string())?;

    let search_params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: BOOL(1),
        fReturnRemembered: BOOL(1),
        fReturnUnknown: BOOL(i32::from(issue_inquiry)),
        fReturnConnected: BOOL(1),
        fIssueInquiry: BOOL(i32::from(issue_inquiry)),
        cTimeoutMultiplier: if issue_inquiry { 4 } else { 0 },
        hRadio: radio.0,
    };

    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..Default::default()
    };

    let Ok(find_handle) = (unsafe { BluetoothFindFirstDevice(&search_params, &mut info) }) else {
        return Ok(Vec::new());
    };
    let _guard = DeviceFindGuard(find_handle);

    let mut devices = Vec::new();
    loop {
        devices.push(device_from_win32_info(radio.0, &info));

        info = BLUETOOTH_DEVICE_INFO {
            dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        if unsafe { BluetoothFindNextDevice(find_handle, &mut info) }.is_err() {
            break;
        }
    }

    Ok(devices)
}

pub async fn toggle_connect(tx: mpsc::Sender<DeviceUpdate>, addr_str: String) {
    let Some(bt_addr) = parse_bt_address(&addr_str) else {
        send_status(
            &tx,
            &addr_str,
            "Invalid Address",
            false,
            None,
            None,
            "Indirizzo MAC non valido".to_string(),
        )
        .await;
        return;
    };

    let current = tokio::task::spawn_blocking(move || read_single_device_info(bt_addr))
        .await
        .ok()
        .flatten();

    let Some(info) = current else {
        send_status(
            &tx,
            &addr_str,
            "Error",
            false,
            None,
            None,
            format!("Dispositivo {} non disponibile", addr_str),
        )
        .await;
        return;
    };

    if info.fConnected.as_bool() {
        send_status(
            &tx,
            &addr_str,
            "Disconnecting...",
            true,
            None,
            None,
            format!("Disconnessione da {}...", addr_str),
        )
        .await;

        let res = tokio::task::spawn_blocking(move || disconnect_device_blocking(bt_addr)).await;
        match res {
            Ok(Ok((paired, trusted))) => {
                let status = default_status(false, paired, trusted);
                send_status(
                    &tx,
                    &addr_str,
                    &status,
                    false,
                    Some(paired),
                    Some(trusted),
                    format!("Disconnesso da {}", addr_str),
                )
                .await;
            }
            Ok(Err(e)) => {
                let still_connected =
                    tokio::task::spawn_blocking(move || read_single_device_info(bt_addr))
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|d| d.fConnected.as_bool());
                send_status(
                    &tx,
                    &addr_str,
                    "Error",
                    still_connected,
                    None,
                    None,
                    format!("Errore disconnessione {}: {}", addr_str, e),
                )
                .await;
            }
            Err(_) => {
                send_status(
                    &tx,
                    &addr_str,
                    "Error",
                    true,
                    None,
                    None,
                    format!("Errore interno disconnessione {}", addr_str),
                )
                .await;
            }
        }
    } else {
        send_status(
            &tx,
            &addr_str,
            "Connecting...",
            false,
            None,
            None,
            format!("Connessione a {}...", addr_str),
        )
        .await;

        let res = tokio::task::spawn_blocking(move || connect_device_blocking(bt_addr)).await;
        match res {
            Ok(Ok((connected, paired, trusted))) => {
                if connected {
                    send_status(
                        &tx,
                        &addr_str,
                        "Connected",
                        true,
                        Some(paired),
                        Some(trusted),
                        format!("Connesso a {}", addr_str),
                    )
                    .await;
                } else {
                    send_status(
                        &tx,
                        &addr_str,
                        "Error",
                        false,
                        Some(paired),
                        Some(trusted),
                        format!(
                            "Impossibile connettere {} (verifica che sia acceso e accoppiato)",
                            addr_str
                        ),
                    )
                    .await;
                }
            }
            Ok(Err(e)) => {
                send_status(
                    &tx,
                    &addr_str,
                    "Error",
                    false,
                    None,
                    None,
                    format!("Errore connessione {}: {}", addr_str, e),
                )
                .await;
            }
            Err(_) => {
                send_status(
                    &tx,
                    &addr_str,
                    "Error",
                    false,
                    None,
                    None,
                    format!("Errore interno connessione {}", addr_str),
                )
                .await;
            }
        }
    }
}

fn read_single_device_info(bt_addr: u64) -> Option<BLUETOOTH_DEVICE_INFO> {
    let radio = open_first_radio()?;
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    info.Address.Anonymous.ullLong = bt_addr;
    let err = unsafe { BluetoothGetDeviceInfo(radio.0, &mut info) };
    if err == ERROR_SUCCESS.0 {
        Some(info)
    } else {
        None
    }
}

fn connect_device_blocking(bt_addr: u64) -> Result<(bool, bool, bool), String> {
    let _com = ComGuard::init();
    let radio = open_first_radio()
        .ok_or_else(|| "Nessun adattatore Bluetooth disponibile".to_string())?;

    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    info.Address.Anonymous.ullLong = bt_addr;

    let get_res = unsafe { BluetoothGetDeviceInfo(radio.0, &mut info) };
    if get_res != ERROR_SUCCESS.0 {
        return Err(format!("Dispositivo non trovato (codice {})", get_res));
    }

    if !info.fAuthenticated.as_bool() {
        return Err("Dispositivo non accoppiato: abbinalo dalle impostazioni di Windows".to_string());
    }

    // Assicura che i profili audio principali siano abilitati e avvia la riconnessione
    if is_audio_cod(info.ulClassofDevice) {
        for guid in CONNECT_AUDIO_GUIDS {
            unsafe {
                let _ = BluetoothSetServiceState(radio.0, &info, guid, BLUETOOTH_SERVICE_ENABLE);
            }
        }
    }

    // Interroga i servizi RFCOMM uncached tramite WinRT per forzare il collegamento ACL/profili
    if let Ok(op) = BluetoothDevice::FromBluetoothAddressAsync(bt_addr)
        && let Ok(bt_dev) = op.get()
        && let Ok(svc_op) = bt_dev.GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)
    {
        let _ = svc_op.get();
    }

    // Attende brevemente che Windows aggiorni lo stato di connessione
    for _ in 0..8 {
        if unsafe { BluetoothGetDeviceInfo(radio.0, &mut info) } == ERROR_SUCCESS.0
            && info.fConnected.as_bool()
        {
            return Ok((
                true,
                info.fAuthenticated.as_bool(),
                info.fRemembered.as_bool(),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }

    let _ = unsafe { BluetoothGetDeviceInfo(radio.0, &mut info) };
    Ok((
        info.fConnected.as_bool(),
        info.fAuthenticated.as_bool(),
        info.fRemembered.as_bool(),
    ))
}

fn disconnect_device_blocking(bt_addr: u64) -> Result<(bool, bool), String> {
    let radio = open_first_radio()
        .ok_or_else(|| "Nessun adattatore Bluetooth disponibile".to_string())?;

    let mut addr = bt_addr;
    let mut bytes_returned: u32 = 0;

    unsafe {
        DeviceIoControl(
            radio.0,
            IOCTL_BTH_DISCONNECT_DEVICE,
            Some((&raw mut addr).cast::<c_void>()),
            size_of::<u64>() as u32,
            None,
            0,
            Some(&raw mut bytes_returned),
            None,
        )
    }
    .map_err(|e| format!("IOCTL disconnect fallito: {}", e))?;

    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    info.Address.Anonymous.ullLong = bt_addr;
    let _ = unsafe { BluetoothGetDeviceInfo(radio.0, &mut info) };

    Ok((info.fAuthenticated.as_bool(), info.fRemembered.as_bool()))
}

fn device_from_win32_info(radio: HANDLE, info: &BLUETOOTH_DEVICE_INFO) -> Device {
    let bt_addr = unsafe { info.Address.Anonymous.ullLong };
    let address = format_bt_address(bt_addr);

    let name_len = info
        .szName
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szName.len());
    let decoded_name = String::from_utf16_lossy(&info.szName[..name_len])
        .trim()
        .to_string();
    let name = if decoded_name.is_empty() {
        "Unknown".to_string()
    } else {
        decoded_name
    };

    let connected = info.fConnected.as_bool();
    let paired = info.fAuthenticated.as_bool();
    let trusted = info.fRemembered.as_bool();
    let is_audio = is_audio_cod(info.ulClassofDevice) || has_audio_service(radio, info);

    Device {
        name,
        address,
        connected,
        paired,
        trusted,
        rssi: None,
        status: default_status(connected, paired, trusted),
        is_audio,
        audio_info: None,
    }
}

fn has_audio_service(radio: HANDLE, info: &BLUETOOTH_DEVICE_INFO) -> bool {
    let mut count: u32 = 32;
    let mut guids = vec![GUID::zeroed(); count as usize];
    let err = unsafe {
        BluetoothEnumerateInstalledServices(radio, info, &mut count, Some(guids.as_mut_ptr()))
    };
    if err != ERROR_SUCCESS.0 {
        return false;
    }
    guids.truncate(count as usize);
    guids.iter().any(|g| AUDIO_SERVICE_GUIDS.contains(g))
}

fn is_audio_cod(cod: u32) -> bool {
    let major_device_class = (cod >> 8) & 0x1F;
    let has_audio_service_bit = (cod & (1 << 21)) != 0;
    major_device_class == 0x04 || has_audio_service_bit
}

fn format_bt_address(addr: u64) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        (addr >> 40) & 0xFF,
        (addr >> 32) & 0xFF,
        (addr >> 24) & 0xFF,
        (addr >> 16) & 0xFF,
        (addr >> 8) & 0xFF,
        addr & 0xFF,
    )
}

fn parse_bt_address(addr: &str) -> Option<u64> {
    let parts: Vec<&str> = addr.split(':').collect();
    if parts.len() != 6 {
        return None;
    }
    let mut value: u64 = 0;
    for part in parts {
        if part.len() != 2 {
            return None;
        }
        let byte = u8::from_str_radix(part, 16).ok()?;
        value = (value << 8) | u64::from(byte);
    }
    Some(value)
}

async fn send_status(
    tx: &mpsc::Sender<DeviceUpdate>,
    address: &str,
    status: &str,
    connected: bool,
    paired: Option<bool>,
    trusted: Option<bool>,
    message: String,
) {
    let _ = tx
        .send(DeviceUpdate::StatusUpdate {
            address: address.to_string(),
            status: status.to_string(),
            connected,
            paired,
            trusted,
            message: Some(message),
        })
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_bt_address() {
        let addr = parse_bt_address("00:11:22:AA:BB:CC").unwrap();
        assert_eq!(format_bt_address(addr), "00:11:22:AA:BB:CC");
        assert!(parse_bt_address("invalid").is_none());
    }

    #[test]
    fn detects_audio_by_class_of_device() {
        assert!(is_audio_cod(0x24_0404));
        assert!(!is_audio_cod(0x00_2580));
    }
}

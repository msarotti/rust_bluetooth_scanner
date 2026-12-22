use std::collections::HashMap;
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
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPROP_TYPE_BYTE, DEVPROP_TYPE_STRING, DEVPROPKEY, DEVPROPTYPE,
};
use windows::Win32::Foundation::{BOOL, CloseHandle, ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::{GUID, PCWSTR};

use crate::model::{
    Device, DeviceType, DeviceUpdate, PhoneInfo, default_status, is_audio_cod, is_phone_cod,
    phone_profile_from_uuid16,
};

// IOCTL_BTH_DISCONNECT_DEVICE (bthioctl.h)
const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x0041_000C;

// DEVPKEY_Bluetooth_Battery: {104EA319-6EE2-4701-BD47-8DDBF425BBE5}, pid 2
const DEVPKEY_BLUETOOTH_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104e_a319_6ee2_4701_bd47_8ddb_f425_bbe5),
    pid: 2,
};

// DEVPKEY_Bluetooth_DeviceAddress: {2BD67D8B-8BEB-48D5-87E0-6CDA3428040A}, pid 1
const DEVPKEY_BLUETOOTH_DEVICE_ADDRESS: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x2bd6_7d8b_8beb_48d5_87e0_6cda_3428_040a),
    pid: 1,
};

const BT_BASE_UUID_TAIL: [u8; 8] = [0x80, 0x00, 0x00, 0x80, 0x5f, 0x9b, 0x34, 0xfb];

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

struct DevInfoGuard(HDEVINFO);

impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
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
    let radio =
        open_first_radio().ok_or_else(|| "Nessun adattatore Bluetooth disponibile".to_string())?;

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

    let battery_levels = read_bluetooth_battery_levels();

    let mut devices = Vec::new();
    loop {
        devices.push(device_from_win32_info(radio.0, &info, &battery_levels));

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
    let radio =
        open_first_radio().ok_or_else(|| "Nessun adattatore Bluetooth disponibile".to_string())?;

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
        return Err(
            "Dispositivo non accoppiato: abbinalo dalle impostazioni di Windows".to_string(),
        );
    }

    // Assicura che i profili audio principali siano abilitati e avvia la riconnessione
    if !is_phone_cod(info.ulClassofDevice) && is_audio_cod(info.ulClassofDevice) {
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
    let radio =
        open_first_radio().ok_or_else(|| "Nessun adattatore Bluetooth disponibile".to_string())?;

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

fn device_from_win32_info(
    radio: HANDLE,
    info: &BLUETOOTH_DEVICE_INFO,
    battery_levels: &HashMap<String, u8>,
) -> Device {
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

    let services = enumerate_installed_services(radio, info);
    let device_type = classify_windows_device(info.ulClassofDevice, &services);

    let phone_info = if device_type == DeviceType::Phone {
        let battery_level = if connected {
            battery_levels.get(&address).copied()
        } else {
            None
        };
        Some(PhoneInfo {
            battery_level,
            battery_status: None,
            storage_capacity: None,
            notifications: None,
            profiles: extract_phone_profiles_from_guids(&services),
        })
    } else {
        None
    };

    Device {
        name,
        address,
        connected,
        paired,
        trusted,
        rssi: None,
        status: default_status(connected, paired, trusted),
        device_type,
        audio_info: None,
        phone_info,
    }
}

fn enumerate_installed_services(radio: HANDLE, info: &BLUETOOTH_DEVICE_INFO) -> Vec<GUID> {
    let mut count: u32 = 32;
    let mut guids = vec![GUID::zeroed(); count as usize];
    let err = unsafe {
        BluetoothEnumerateInstalledServices(radio, info, &mut count, Some(guids.as_mut_ptr()))
    };
    if err != ERROR_SUCCESS.0 {
        return Vec::new();
    }
    guids.truncate(count as usize);
    guids
}

fn classify_windows_device(cod: u32, services: &[GUID]) -> DeviceType {
    // Controlla prima Telefono: molti smartphone espongono anche profili audio (A2DP/HFP)
    if is_phone_cod(cod) {
        return DeviceType::Phone;
    }

    if is_audio_cod(cod) || services.iter().any(|g| AUDIO_SERVICE_GUIDS.contains(g)) {
        return DeviceType::Audio;
    }

    DeviceType::Unknown
}

fn extract_phone_profiles_from_guids(services: &[GUID]) -> Vec<String> {
    let mut profiles = Vec::new();
    for g in services {
        if g.data2 == 0x0000
            && g.data3 == 0x1000
            && g.data4 == BT_BASE_UUID_TAIL
            && let Ok(uuid16) = u16::try_from(g.data1)
            && let Some(label) = phone_profile_from_uuid16(uuid16)
        {
            profiles.push(label.to_string());
        }
    }
    profiles.sort_unstable();
    profiles.dedup();
    profiles
}

fn read_bluetooth_battery_levels() -> HashMap<String, u8> {
    let mut result = HashMap::new();
    let enumerators = ["BTHENUM\0", "BTHLE\0", "BTHLEDEVICE\0"];

    for enumerator in enumerators {
        let wide: Vec<u16> = enumerator.encode_utf16().collect();
        let Ok(dev_info) = (unsafe {
            SetupDiGetClassDevsW(
                None,
                PCWSTR::from_raw(wide.as_ptr()),
                None,
                DIGCF_ALLCLASSES | DIGCF_PRESENT,
            )
        }) else {
            continue;
        };
        let _guard = DevInfoGuard(dev_info);

        let mut index: u32 = 0;
        loop {
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if unsafe { SetupDiEnumDeviceInfo(dev_info, index, &mut dev_data) }.is_err() {
                break;
            }
            index = index.saturating_add(1);

            let Some(battery) = read_dev_battery_byte(dev_info, &dev_data) else {
                continue;
            };

            let mac = read_dev_bt_address(dev_info, &dev_data).or_else(|| {
                read_dev_instance_id(dev_info, &dev_data)
                    .and_then(|id| extract_mac_from_pnp_id(&id))
            });

            if let Some(addr) = mac {
                result.entry(addr).or_insert(battery);
            }
        }
    }

    result
}

fn read_dev_battery_byte(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA) -> Option<u8> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 4];
    let mut required_size: u32 = 0;
    let res = unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            &DEVPKEY_BLUETOOTH_BATTERY,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut required_size),
            0,
        )
    };
    if res.is_ok() && prop_type == DEVPROP_TYPE_BYTE && required_size >= 1 && buf[0] <= 100 {
        Some(buf[0])
    } else {
        None
    }
}

fn read_dev_bt_address(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA) -> Option<String> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 64];
    let mut required_size: u32 = 0;
    let res = unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            &DEVPKEY_BLUETOOTH_DEVICE_ADDRESS,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut required_size),
            0,
        )
    };
    if res.is_err() || prop_type != DEVPROP_TYPE_STRING || required_size < 2 {
        return None;
    }

    let len_bytes = (required_size as usize).min(buf.len());
    let wide: Vec<u16> = buf[..len_bytes]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&c| c != 0)
        .collect();
    let raw = String::from_utf16_lossy(&wide);
    normalize_hex_mac(&raw)
}

fn read_dev_instance_id(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut required_len: u32 = 0;
    let res = unsafe {
        SetupDiGetDeviceInstanceIdW(dev_info, dev_data, Some(&mut buf), Some(&mut required_len))
    };
    if res.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

fn normalize_hex_mac(raw: &str) -> Option<String> {
    let hex: String = raw
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if hex.len() != 12 {
        return None;
    }
    Some(format!(
        "{}:{}:{}:{}:{}:{}",
        &hex[0..2],
        &hex[2..4],
        &hex[4..6],
        &hex[6..8],
        &hex[8..10],
        &hex[10..12]
    ))
}

fn extract_mac_from_pnp_id(instance_id: &str) -> Option<String> {
    // Esempi tipici:
    // BTHENUM\{0000111E-...}_VID&00010075_PID&0100\7&123456&0&AABBCCDDEEFF_C00000000
    // BTHLE\DEV_AABBCCDDEEFF\8&123456&0&AABBCCDDEEFF
    for segment in instance_id.split(['\\', '&', '_']) {
        if segment.len() == 12
            && segment.chars().all(|c| c.is_ascii_hexdigit())
            && !segment.chars().all(|c| c == '0')
        {
            return normalize_hex_mac(segment);
        }
    }
    None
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
        assert_eq!(classify_windows_device(0x24_0404, &[]), DeviceType::Audio);
        assert_eq!(classify_windows_device(0x00_2580, &[]), DeviceType::Unknown);
    }

    #[test]
    fn detects_phone_before_audio_even_with_audio_services() {
        let services = vec![
            GUID::from_u128(0x0000_111e_0000_1000_8000_0080_5f9b_34fb), // HFP
            GUID::from_u128(0x0000_110a_0000_1000_8000_0080_5f9b_34fb), // A2DP
            GUID::from_u128(0x0000_1132_0000_1000_8000_0080_5f9b_34fb), // MAP
        ];
        // Smartphone CoD 0x5A020C (Major 0x02 Phone + Audio service bit)
        assert_eq!(
            classify_windows_device(0x5A_020C, &services),
            DeviceType::Phone
        );

        let profiles = extract_phone_profiles_from_guids(&services);
        assert_eq!(
            profiles,
            vec!["A2DP (Audio)", "HFP (Vivavoce)", "MAP (Messaggi)"]
        );
    }

    #[test]
    fn extracts_mac_from_pnp_instance_ids() {
        assert_eq!(
            extract_mac_from_pnp_id(
                r"BTHENUM\{0000111E-0000-1000-8000-00805F9B34FB}_VID&00010075\7&123456&0&AABBCCDDEEFF_C00000000"
            ),
            Some("AA:BB:CC:DD:EE:FF".to_string())
        );
        assert_eq!(
            extract_mac_from_pnp_id(r"BTHLE\DEV_112233445566\8&998877&0&112233445566"),
            Some("11:22:33:44:55:66".to_string())
        );
        assert_eq!(
            normalize_hex_mac("aa:bb:cc:dd:ee:ff"),
            Some("AA:BB:CC:DD:EE:FF".to_string())
        );
        assert_eq!(
            extract_mac_from_pnp_id("USB\\VID_046D&PID_C52B\\1234"),
            None
        );
    }
}

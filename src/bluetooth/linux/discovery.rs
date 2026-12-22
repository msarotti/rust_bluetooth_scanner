use bluer::{Adapter, AdapterEvent, Address, Session, Uuid};
use futures::StreamExt;
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot};

use crate::model::{
    Device, DeviceType, DeviceUpdate, PhoneInfo, default_status, is_audio_cod, is_phone_cod,
    phone_profile_from_uuid16,
};

const AUDIO_UUID16_PREFIXES: &[&str] = &[
    "00001108", // Headset (HSP)
    "0000110a", // Audio Source (A2DP)
    "0000110b", // Audio Sink (A2DP)
    "0000110c", // A/V Remote Control Target
    "0000110d", // Advanced Audio Distribution (A2DP)
    "0000110e", // A/V Remote Control (AVRCP)
    "00001112", // Headset Audio Gateway
    "0000111e", // Handsfree (HFP)
    "0000111f", // Handsfree Audio Gateway
    "00001131", // Headset HS
    "0000184e", // Audio Stream Control Service (LE Audio)
    "0000184f", // Broadcast Audio Scan Service (LE Audio)
    "00001850", // Published Audio Capabilities Service (LE Audio)
    "00001853", // Common Audio Service (LE Audio)
    "00001855", // Telephony and Media Audio Service (LE Audio)
];

pub async fn init_adapter(tx: &mpsc::Sender<DeviceUpdate>) -> Option<(Session, Arc<Adapter>)> {
    let session = match Session::new().await {
        Ok(s) => s,
        Err(e) => {
            notify_fatal(tx, format!("Errore D-Bus Bluetooth: {}", e)).await;
            return None;
        }
    };

    let adapter = match session.default_adapter().await {
        Ok(a) => Arc::new(a),
        Err(e) => {
            notify_fatal(tx, format!("Nessun adattatore Bluetooth trovato: {}", e)).await;
            return None;
        }
    };

    if let Err(e) = adapter.set_powered(true).await {
        notify_fatal(
            tx,
            format!("Impossibile accendere l'adattatore Bluetooth: {}", e),
        )
        .await;
        return None;
    }

    Some((session, adapter))
}

pub fn spawn_periodic_sync(adapter: Arc<Adapter>, tx: mpsc::Sender<DeviceUpdate>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        interval.tick().await;
        loop {
            interval.tick().await;
            if tx.is_closed() {
                break;
            }
            emit_known_devices(&adapter, &tx, false).await;
        }
    });
}

pub fn spawn_discovery(
    adapter: Arc<Adapter>,
    tx: mpsc::Sender<DeviceUpdate>,
    mut stop_rx: oneshot::Receiver<()>,
) {
    tokio::spawn(async move {
        match adapter.discover_devices().await {
            Ok(mut events) => {
                let _ = tx.send(DeviceUpdate::ScanStateChanged(true)).await;
                let _ = tx
                    .send(DeviceUpdate::SystemMessage(
                        "Ricerca Bluetooth avviata".to_string(),
                    ))
                    .await;

                loop {
                    tokio::select! {
                        _ = &mut stop_rx => {
                            let _ = tx
                                .send(DeviceUpdate::SystemMessage(
                                    "Ricerca Bluetooth fermata".to_string(),
                                ))
                                .await;
                            break;
                        }
                        maybe_event = events.next() => {
                            let Some(event) = maybe_event else {
                                break;
                            };
                            match event {
                                AdapterEvent::DeviceAdded(addr) => {
                                    if let Some(dev) = read_device_info(&adapter, addr).await {
                                        let is_unknown = dev.name == "Unknown";
                                        let _ = tx
                                            .send(DeviceUpdate::DeviceUpsert {
                                                device: Box::new(dev),
                                                force_status: false,
                                            })
                                            .await;

                                        if is_unknown {
                                            schedule_name_recheck(
                                                Arc::clone(&adapter),
                                                tx.clone(),
                                                addr,
                                            );
                                        }
                                    }
                                }
                                AdapterEvent::DeviceRemoved(addr) => {
                                    let _ = tx
                                        .send(DeviceUpdate::DeviceRemoved(addr.to_string()))
                                        .await;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            Err(e) => {
                let _ = tx
                    .send(DeviceUpdate::SystemMessage(format!(
                        "Avviso scansione: {}",
                        e
                    )))
                    .await;
            }
        }
        let _ = tx.send(DeviceUpdate::ScanStateChanged(false)).await;
    });
}

pub async fn emit_known_devices(
    adapter: &Adapter,
    tx: &mpsc::Sender<DeviceUpdate>,
    force_status: bool,
) {
    if let Ok(addrs) = adapter.device_addresses().await {
        for addr in addrs {
            if let Some(device) = read_device_info(adapter, addr).await {
                let _ = tx
                    .send(DeviceUpdate::DeviceUpsert {
                        device: Box::new(device),
                        force_status,
                    })
                    .await;
            }
        }
    }
}

async fn notify_fatal(tx: &mpsc::Sender<DeviceUpdate>, msg: String) {
    let _ = tx.send(DeviceUpdate::SystemMessage(msg)).await;
    let _ = tx.send(DeviceUpdate::ScanStateChanged(false)).await;
}

fn schedule_name_recheck(adapter: Arc<Adapter>, tx: mpsc::Sender<DeviceUpdate>, addr: Address) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if let Some(updated) = read_device_info(&adapter, addr).await
            && updated.name != "Unknown"
        {
            let _ = tx
                .send(DeviceUpdate::DeviceUpsert {
                    device: Box::new(updated),
                    force_status: false,
                })
                .await;
        }
    });
}

async fn read_device_info(adapter: &Adapter, addr: Address) -> Option<Device> {
    let device = adapter.device(addr).ok()?;
    let addr_str = addr.to_string();
    let addr_dashed = addr_str.replace(':', "-");

    let name = match device.name().await.ok().flatten() {
        Some(n) if !n.trim().is_empty() => n,
        _ => match device.alias().await.ok() {
            Some(alias)
                if !alias.trim().is_empty() && alias != addr_dashed && alias != addr_str =>
            {
                alias
            }
            _ => "Unknown".to_string(),
        },
    };

    let connected = device.is_connected().await.unwrap_or(false);
    let paired = device.is_paired().await.unwrap_or(false);
    let trusted = device.is_trusted().await.unwrap_or(false);
    let rssi = device.rssi().await.ok().flatten();

    let icon = device.icon().await.ok().flatten();
    let class = device.class().await.ok().flatten();
    let appearance = device.appearance().await.ok().flatten();
    let uuids = device.uuids().await.ok().flatten();
    let device_type = classify_device(icon.as_deref(), class, appearance, uuids.as_ref());

    let phone_info = if device_type == DeviceType::Phone {
        let battery_level = if connected {
            device.battery_percentage().await.ok().flatten()
        } else {
            None
        };
        Some(PhoneInfo {
            battery_level,
            battery_status: None,
            storage_capacity: None,
            notifications: None,
            profiles: extract_phone_profiles(uuids.as_ref()),
        })
    } else {
        None
    };

    Some(Device {
        name,
        address: addr_str,
        connected,
        paired,
        trusted,
        rssi,
        status: default_status(connected, paired, trusted),
        device_type,
        audio_info: None,
        phone_info,
    })
}

pub fn classify_device(
    icon: Option<&str>,
    class: Option<u32>,
    appearance: Option<u16>,
    uuids: Option<&HashSet<Uuid>>,
) -> DeviceType {
    // Controlla prima Telefono: molti smartphone espongono anche profili audio (A2DP/HFP)
    if icon == Some("phone") {
        return DeviceType::Phone;
    }

    if class.is_some_and(is_phone_cod) {
        return DeviceType::Phone;
    }

    if let Some(app) = appearance
        && (app >> 6) == 0x01
    {
        return DeviceType::Phone;
    }

    if let Some(ic) = icon
        && ic.starts_with("audio-")
    {
        return DeviceType::Audio;
    }

    if class.is_some_and(is_audio_cod) {
        return DeviceType::Audio;
    }

    if let Some(app) = appearance {
        let category = app >> 6;
        if matches!(category, 0x21 | 0x22 | 0x24) {
            return DeviceType::Audio;
        }
    }

    if let Some(set) = uuids {
        for uuid in set {
            let s = uuid.to_string().to_ascii_lowercase();
            if s.ends_with("-0000-1000-8000-00805f9b34fb")
                && AUDIO_UUID16_PREFIXES.iter().any(|p| s.starts_with(p))
            {
                return DeviceType::Audio;
            }
        }
    }

    DeviceType::Unknown
}

pub fn extract_phone_profiles(uuids: Option<&HashSet<Uuid>>) -> Vec<String> {
    let Some(set) = uuids else {
        return Vec::new();
    };

    let mut profiles = Vec::new();
    for uuid in set {
        let s = uuid.to_string().to_ascii_lowercase();
        if let Some(prefix) = s.strip_suffix("-0000-1000-8000-00805f9b34fb")
            && let Ok(val) = u32::from_str_radix(prefix, 16)
            && let Ok(uuid16) = u16::try_from(val)
            && let Some(label) = phone_profile_from_uuid16(uuid16)
        {
            profiles.push(label.to_string());
        }
    }

    profiles.sort_unstable();
    profiles.dedup();
    profiles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_audio_by_icon() {
        assert_eq!(
            classify_device(Some("audio-headphones"), None, None, None),
            DeviceType::Audio
        );
        assert_eq!(
            classify_device(Some("audio-headset"), None, None, None),
            DeviceType::Audio
        );
        assert_eq!(
            classify_device(Some("input-mouse"), None, None, None),
            DeviceType::Unknown
        );
    }

    #[test]
    fn detects_audio_by_class() {
        // Major Device Class 0x04 (Audio/Video) -> 0x240404 (Wearable Headset)
        assert_eq!(
            classify_device(None, Some(0x24_0404), None, None),
            DeviceType::Audio
        );
        // Input mouse: 0x002580 -> Major Device Class 0x05 (Peripheral)
        assert_eq!(
            classify_device(None, Some(0x00_2580), None, None),
            DeviceType::Unknown
        );
    }

    #[test]
    fn detects_audio_by_uuid() {
        let mut uuids = HashSet::new();
        uuids.insert("0000110b-0000-1000-8000-00805f9b34fb".parse().unwrap());
        assert_eq!(
            classify_device(None, None, None, Some(&uuids)),
            DeviceType::Audio
        );

        let mut hid = HashSet::new();
        hid.insert("00001124-0000-1000-8000-00805f9b34fb".parse().unwrap());
        assert_eq!(
            classify_device(None, None, None, Some(&hid)),
            DeviceType::Unknown
        );
    }

    #[test]
    fn detects_phone_before_audio_even_with_audio_uuids() {
        let mut uuids = HashSet::new();
        uuids.insert("0000110a-0000-1000-8000-00805f9b34fb".parse().unwrap()); // A2DP Source
        uuids.insert("0000111f-0000-1000-8000-00805f9b34fb".parse().unwrap()); // HFP AG
        uuids.insert("0000112f-0000-1000-8000-00805f9b34fb".parse().unwrap()); // PBAP

        // Smartphone CoD 0x5A020C (Major 0x02 Phone + Audio service bit 21)
        assert_eq!(
            classify_device(None, Some(0x5A_020C), None, Some(&uuids)),
            DeviceType::Phone
        );
        assert_eq!(
            classify_device(Some("phone"), None, None, Some(&uuids)),
            DeviceType::Phone
        );

        let profiles = extract_phone_profiles(Some(&uuids));
        assert_eq!(
            profiles,
            vec!["A2DP (Audio)", "HFP (Vivavoce)", "PBAP (Rubrica)"]
        );
    }
}

use bluer::{Adapter, AdapterEvent, Address, Session};
use futures::StreamExt;
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;

use crate::model::{Device, DeviceUpdate, default_status};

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

pub fn spawn_discovery(session: Session, adapter: Arc<Adapter>, tx: mpsc::Sender<DeviceUpdate>) {
    tokio::spawn(async move {
        let _keep_session_alive = session;
        match adapter.discover_devices().await {
            Ok(mut events) => {
                while let Some(event) = events.next().await {
                    match event {
                        AdapterEvent::DeviceAdded(addr) => {
                            if let Some(dev) = read_device_info(&adapter, addr).await {
                                let is_unknown = dev.name == "Unknown";
                                let _ = tx
                                    .send(DeviceUpdate::DeviceUpsert {
                                        device: dev,
                                        force_status: false,
                                    })
                                    .await;

                                if is_unknown {
                                    schedule_name_recheck(Arc::clone(&adapter), tx.clone(), addr);
                                }
                            }
                        }
                        AdapterEvent::DeviceRemoved(addr) => {
                            let _ = tx.send(DeviceUpdate::DeviceRemoved(addr.to_string())).await;
                        }
                        _ => {}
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
        let _ = tx.send(DeviceUpdate::ScanFinished).await;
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
                        device,
                        force_status,
                    })
                    .await;
            }
        }
    }
}

async fn notify_fatal(tx: &mpsc::Sender<DeviceUpdate>, msg: String) {
    let _ = tx.send(DeviceUpdate::SystemMessage(msg)).await;
    let _ = tx.send(DeviceUpdate::ScanFinished).await;
}

fn schedule_name_recheck(adapter: Arc<Adapter>, tx: mpsc::Sender<DeviceUpdate>, addr: Address) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if let Some(updated) = read_device_info(&adapter, addr).await
            && updated.name != "Unknown"
        {
            let _ = tx
                .send(DeviceUpdate::DeviceUpsert {
                    device: updated,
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

    Some(Device {
        name,
        address: addr_str,
        connected,
        paired,
        trusted,
        rssi,
        status: default_status(connected, paired, trusted),
    })
}

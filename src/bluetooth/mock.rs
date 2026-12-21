use std::{collections::HashSet, time::Duration};
use tokio::sync::mpsc;

use crate::model::{BluetoothCommand, Device, DeviceUpdate, default_status};

pub async fn run(
    tx: mpsc::Sender<DeviceUpdate>,
    mut cmd_rx: mpsc::Receiver<BluetoothCommand>,
) {
    let scan_tx = tx.clone();
    tokio::spawn(async move {
        let dummy_devices = [
            ("Sony WH-1000XM4", "00:11:22:33:44:55", true, true, Some(-48)),
            ("MX Master 3S", "22:33:44:55:66:77", false, true, None),
            ("AirPods Pro", "AA:BB:CC:DD:EE:FF", false, true, Some(-62)),
            ("Bose QC35", "11:22:33:44:55:66", false, false, Some(-55)),
            ("JBL Flip 6", "33:44:55:66:77:88", false, false, Some(-71)),
        ];

        for (name, addr, connected, paired, rssi) in dummy_devices {
            tokio::time::sleep(Duration::from_millis(350)).await;
            let _ = scan_tx
                .send(DeviceUpdate::DeviceUpsert {
                    device: Device {
                        name: name.to_string(),
                        address: addr.to_string(),
                        connected,
                        paired,
                        trusted: false,
                        rssi,
                        status: default_status(connected, paired, false),
                    },
                    force_status: false,
                })
                .await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _ = scan_tx.send(DeviceUpdate::ScanFinished).await;
    });

    let mut connected = HashSet::from(["00:11:22:33:44:55".to_string()]);
    let mut paired = HashSet::from([
        "00:11:22:33:44:55".to_string(),
        "22:33:44:55:66:77".to_string(),
        "AA:BB:CC:DD:EE:FF".to_string(),
    ]);

    while let Some(cmd) = cmd_rx.recv().await {
        if let BluetoothCommand::ToggleConnect(addr) = cmd {
            if connected.contains(&addr) {
                send_status(&tx, &addr, "Disconnecting...", true, None, format!("Disconnessione da {}...", addr)).await;
                tokio::time::sleep(Duration::from_millis(700)).await;
                connected.remove(&addr);
                let is_paired = paired.contains(&addr);
                let status = default_status(false, is_paired, false);
                send_status(&tx, &addr, &status, false, Some(is_paired), format!("Disconnesso da {}", addr)).await;
            } else {
                send_status(&tx, &addr, "Connecting...", false, None, format!("Connessione a {}...", addr)).await;
                tokio::time::sleep(Duration::from_secs(1)).await;
                connected.insert(addr.clone());
                paired.insert(addr.clone());
                send_status(&tx, &addr, "Connected", true, Some(true), format!("Connesso a {}", addr)).await;
            }
        }
    }
}

async fn send_status(
    tx: &mpsc::Sender<DeviceUpdate>,
    address: &str,
    status: &str,
    connected: bool,
    paired: Option<bool>,
    message: String,
) {
    let _ = tx
        .send(DeviceUpdate::StatusUpdate {
            address: address.to_string(),
            status: status.to_string(),
            connected,
            paired,
            trusted: None,
            message: Some(message),
        })
        .await;
}

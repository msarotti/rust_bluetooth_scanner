mod devices;
mod media;

use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

use crate::model::{BluetoothCommand, DeviceUpdate};

const SYNC_INTERVAL: Duration = Duration::from_secs(5);

pub async fn run_real(
    tx: mpsc::Sender<DeviceUpdate>,
    mut cmd_rx: mpsc::Receiver<BluetoothCommand>,
) {
    let has_radio = tokio::task::spawn_blocking(devices::has_bluetooth_radio)
        .await
        .unwrap_or(false);

    if !has_radio {
        let _ = tx
            .send(DeviceUpdate::SystemMessage(
                "Nessun adattatore Bluetooth trovato su Windows".to_string(),
            ))
            .await;
        let _ = tx.send(DeviceUpdate::ScanStateChanged(false)).await;
        return;
    }

    // Carica subito i dispositivi già connessi o conosciuti
    let initial_known = emit_known_devices(&tx, true).await;

    spawn_periodic_sync(tx.clone(), initial_known);
    media::spawn_media_monitor(tx.clone());

    let mut scan_stop_tx: Option<oneshot::Sender<()>> = None;

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            BluetoothCommand::ToggleScan => {
                if let Some(stop_tx) = scan_stop_tx.take().filter(|s| !s.is_closed()) {
                    let _ = stop_tx.send(());
                } else {
                    let (stop_tx, stop_rx) = oneshot::channel();
                    spawn_inquiry_scan(tx.clone(), stop_rx);
                    scan_stop_tx = Some(stop_tx);
                }
            }
            BluetoothCommand::Refresh => {
                emit_known_devices(&tx, true).await;
                let system_now_playing = media::collect_now_playing().await;
                let _ = tx
                    .send(DeviceUpdate::AudioTelemetry {
                        devices: HashMap::new(),
                        system_now_playing,
                    })
                    .await;
                let _ = tx
                    .send(DeviceUpdate::SystemMessage(
                        "Lista dispositivi aggiornata".to_string(),
                    ))
                    .await;
            }
            BluetoothCommand::ToggleConnect(addr_str) => {
                let conn_tx = tx.clone();
                tokio::spawn(async move {
                    devices::toggle_connect(conn_tx, addr_str).await;
                });
            }
        }
    }
}

fn spawn_periodic_sync(tx: mpsc::Sender<DeviceUpdate>, mut known_addrs: HashSet<String>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(SYNC_INTERVAL);
        interval.tick().await;
        loop {
            interval.tick().await;
            if tx.is_closed() {
                break;
            }
            let current = emit_known_devices(&tx, false).await;
            for removed in known_addrs.difference(&current) {
                let _ = tx.send(DeviceUpdate::DeviceRemoved(removed.clone())).await;
            }
            known_addrs = current;
        }
    });
}

fn spawn_inquiry_scan(tx: mpsc::Sender<DeviceUpdate>, mut stop_rx: oneshot::Receiver<()>) {
    tokio::spawn(async move {
        let _ = tx.send(DeviceUpdate::ScanStateChanged(true)).await;
        let _ = tx
            .send(DeviceUpdate::SystemMessage(
                "Ricerca Bluetooth avviata".to_string(),
            ))
            .await;

        loop {
            let scan_fut = tokio::task::spawn_blocking(|| devices::list_devices(true));
            tokio::select! {
                _ = &mut stop_rx => {
                    let _ = tx
                        .send(DeviceUpdate::SystemMessage(
                            "Ricerca Bluetooth fermata".to_string(),
                        ))
                        .await;
                    break;
                }
                res = scan_fut => {
                    if let Ok(Ok(found)) = res {
                        for device in found {
                            if tx
                                .send(DeviceUpdate::DeviceUpsert {
                                    device: Box::new(device),
                                    force_status: false,
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    } else if let Ok(Err(e)) = res {
                        let _ = tx
                            .send(DeviceUpdate::SystemMessage(format!("Avviso scansione: {}", e)))
                            .await;
                        break;
                    }
                }
            }

            // Breve pausa prima del ciclo di inquiry successivo, interrompibile subito
            tokio::select! {
                _ = &mut stop_rx => {
                    let _ = tx
                        .send(DeviceUpdate::SystemMessage(
                            "Ricerca Bluetooth fermata".to_string(),
                        ))
                        .await;
                    break;
                }
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }

        let _ = tx.send(DeviceUpdate::ScanStateChanged(false)).await;
    });
}

async fn emit_known_devices(
    tx: &mpsc::Sender<DeviceUpdate>,
    force_status: bool,
) -> HashSet<String> {
    let mut seen = HashSet::new();
    if let Ok(Ok(list)) = tokio::task::spawn_blocking(|| devices::list_devices(false)).await {
        for device in list {
            seen.insert(device.address.clone());
            let _ = tx
                .send(DeviceUpdate::DeviceUpsert {
                    device: Box::new(device),
                    force_status,
                })
                .await;
        }
    }
    seen
}

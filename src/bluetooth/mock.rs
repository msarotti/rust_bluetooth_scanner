use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

use crate::model::{
    AudioInfo, BluetoothCommand, Device, DeviceUpdate, NowPlaying, PlaybackStatus, default_status,
};

pub async fn run(
    tx: mpsc::Sender<DeviceUpdate>,
    mut cmd_rx: mpsc::Receiver<BluetoothCommand>,
) {
    let initial_devices = [
        ("Sony WH-1000XM4", "00:11:22:33:44:55", true, true, Some(-48), true),
        ("MX Master 3S", "22:33:44:55:66:77", false, true, None, false),
        ("AirPods Pro", "AA:BB:CC:DD:EE:FF", false, true, Some(-62), true),
    ];

    for (name, addr, connected, paired, rssi, is_audio) in initial_devices {
        let _ = tx
            .send(DeviceUpdate::DeviceUpsert {
                device: Device {
                    name: name.to_string(),
                    address: addr.to_string(),
                    connected,
                    paired,
                    trusted: false,
                    rssi,
                    status: default_status(connected, paired, false),
                    is_audio,
                    audio_info: None,
                },
                force_status: false,
            })
            .await;
    }

    let mut connected = HashSet::from(["00:11:22:33:44:55".to_string()]);
    let mut paired = HashSet::from([
        "00:11:22:33:44:55".to_string(),
        "22:33:44:55:66:77".to_string(),
        "AA:BB:CC:DD:EE:FF".to_string(),
    ]);

    emit_mock_telemetry(&tx, &connected).await;

    let mut scan_stop_tx: Option<oneshot::Sender<()>> = None;

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            BluetoothCommand::ToggleScan => {
                if let Some(stop_tx) = scan_stop_tx.take().filter(|s| !s.is_closed()) {
                    let _ = stop_tx.send(());
                } else {
                    let (stop_tx, mut stop_rx) = oneshot::channel();
                    let scan_tx = tx.clone();
                    tokio::spawn(async move {
                        let _ = scan_tx.send(DeviceUpdate::ScanStateChanged(true)).await;
                        let _ = scan_tx
                            .send(DeviceUpdate::SystemMessage(
                                "Ricerca Bluetooth avviata".to_string(),
                            ))
                            .await;

                        let discovered = [
                            ("Bose QC35", "11:22:33:44:55:66", Some(-55), true),
                            ("JBL Flip 6", "33:44:55:66:77:88", Some(-71), true),
                        ];

                        for (name, addr, rssi, is_audio) in discovered {
                            tokio::select! {
                                _ = &mut stop_rx => {
                                    let _ = scan_tx
                                        .send(DeviceUpdate::SystemMessage(
                                            "Ricerca Bluetooth fermata".to_string(),
                                        ))
                                        .await;
                                    let _ = scan_tx.send(DeviceUpdate::ScanStateChanged(false)).await;
                                    return;
                                }
                                _ = tokio::time::sleep(Duration::from_millis(450)) => {
                                    let _ = scan_tx
                                        .send(DeviceUpdate::DeviceUpsert {
                                            device: Device {
                                                name: name.to_string(),
                                                address: addr.to_string(),
                                                connected: false,
                                                paired: false,
                                                trusted: false,
                                                rssi,
                                                status: default_status(false, false, false),
                                                is_audio,
                                                audio_info: None,
                                            },
                                            force_status: false,
                                        })
                                        .await;
                                }
                            }
                        }

                        // Resta in ascolto fino allo stop manuale
                        let _ = stop_rx.await;
                        let _ = scan_tx
                            .send(DeviceUpdate::SystemMessage(
                                "Ricerca Bluetooth fermata".to_string(),
                            ))
                            .await;
                        let _ = scan_tx.send(DeviceUpdate::ScanStateChanged(false)).await;
                    });
                    scan_stop_tx = Some(stop_tx);
                }
            }
            BluetoothCommand::Refresh => {
                emit_mock_telemetry(&tx, &connected).await;
                let _ = tx
                    .send(DeviceUpdate::SystemMessage(
                        "Lista dispositivi aggiornata".to_string(),
                    ))
                    .await;
            }
            BluetoothCommand::ToggleConnect(addr) => {
                if connected.contains(&addr) {
                    send_status(
                        &tx,
                        &addr,
                        "Disconnecting...",
                        true,
                        None,
                        format!("Disconnessione da {}...", addr),
                    )
                    .await;
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    connected.remove(&addr);
                    let is_paired = paired.contains(&addr);
                    let status = default_status(false, is_paired, false);
                    send_status(
                        &tx,
                        &addr,
                        &status,
                        false,
                        Some(is_paired),
                        format!("Disconnesso da {}", addr),
                    )
                    .await;
                    emit_mock_telemetry(&tx, &connected).await;
                } else {
                    send_status(
                        &tx,
                        &addr,
                        "Connecting...",
                        false,
                        None,
                        format!("Connessione a {}...", addr),
                    )
                    .await;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    connected.insert(addr.clone());
                    paired.insert(addr.clone());
                    send_status(
                        &tx,
                        &addr,
                        "Connected",
                        true,
                        Some(true),
                        format!("Connesso a {}", addr),
                    )
                    .await;
                    emit_mock_telemetry(&tx, &connected).await;
                }
            }
        }
    }
}

async fn emit_mock_telemetry(tx: &mpsc::Sender<DeviceUpdate>, connected: &HashSet<String>) {
    let mut devices = HashMap::new();
    if cfg!(not(target_os = "windows")) {
        if connected.contains("00:11:22:33:44:55") {
            devices.insert(
                "00:11:22:33:44:55".to_string(),
                AudioInfo {
                    codec: Some("LDAC".to_string()),
                    bitrate: Some("990 kbps (HQ)".to_string()),
                    sample_rate_hz: Some(96_000),
                    profile: Some("A2DP Sink".to_string()),
                    transport_state: Some("Attivo".to_string()),
                    now_playing: None,
                },
            );
        }
        if connected.contains("AA:BB:CC:DD:EE:FF") {
            devices.insert(
                "AA:BB:CC:DD:EE:FF".to_string(),
                AudioInfo {
                    codec: Some("AAC".to_string()),
                    bitrate: Some("256 kbps (VBR)".to_string()),
                    sample_rate_hz: Some(44_100),
                    profile: Some("A2DP Sink".to_string()),
                    transport_state: Some("Attivo".to_string()),
                    now_playing: None,
                },
            );
        }
    }

    let _ = tx
        .send(DeviceUpdate::AudioTelemetry {
            devices,
            system_now_playing: Some(NowPlaying {
                title: "Bohemian Rhapsody".to_string(),
                artist: Some("Queen".to_string()),
                album: Some("A Night at the Opera".to_string()),
                status: PlaybackStatus::Playing,
                player: Some("Spotify".to_string()),
            }),
        })
        .await;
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

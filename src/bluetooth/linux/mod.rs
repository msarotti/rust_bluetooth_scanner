mod audio;
mod connection;
mod discovery;

use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

use crate::model::{BluetoothCommand, DeviceUpdate};

pub async fn run_real(
    tx: mpsc::Sender<DeviceUpdate>,
    mut cmd_rx: mpsc::Receiver<BluetoothCommand>,
) {
    let (_session, adapter) = match discovery::init_adapter(&tx).await {
        Some(pair) => pair,
        None => return,
    };

    // Carica subito tutti i dispositivi già noti (connessi, accoppiati, conosciuti)
    discovery::emit_known_devices(&adapter, &tx, true).await;

    discovery::spawn_periodic_sync(Arc::clone(&adapter), tx.clone());
    audio::spawn_audio_monitor(tx.clone());

    let mut scan_stop_tx: Option<oneshot::Sender<()>> = None;

    // Gestore comandi utente (Connessione / Disconnessione / Ricerca / Refresh)
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            BluetoothCommand::ToggleScan => {
                if let Some(stop_tx) = scan_stop_tx.take().filter(|s| !s.is_closed()) {
                    let _ = stop_tx.send(());
                } else {
                    let (stop_tx, stop_rx) = oneshot::channel();
                    discovery::spawn_discovery(Arc::clone(&adapter), tx.clone(), stop_rx);
                    scan_stop_tx = Some(stop_tx);
                }
            }
            BluetoothCommand::Refresh => {
                discovery::emit_known_devices(&adapter, &tx, true).await;
                let (devices, system_now_playing) = audio::collect_audio_telemetry().await;
                let _ = tx
                    .send(DeviceUpdate::AudioTelemetry {
                        devices,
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
                let conn_adapter = Arc::clone(&adapter);
                let conn_tx = tx.clone();
                tokio::spawn(async move {
                    connection::toggle(conn_adapter, conn_tx, addr_str).await;
                });
            }
        }
    }
}

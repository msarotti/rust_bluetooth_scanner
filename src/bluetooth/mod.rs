#[cfg(target_os = "linux")]
mod linux;
mod mock;
#[cfg(target_os = "windows")]
mod windows;

use tokio::sync::mpsc;

use crate::model::{BluetoothCommand, DeviceUpdate};

// Imposta a `true` per testare la TUI senza hardware Bluetooth
const MOCK_MODE: bool = false;

pub fn spawn_tasks(
    tx: mpsc::Sender<DeviceUpdate>,
    cmd_rx: mpsc::Receiver<BluetoothCommand>,
) {
    tokio::spawn(async move {
        if MOCK_MODE {
            mock::run(tx, cmd_rx).await;
        } else {
            run_platform(tx, cmd_rx).await;
        }
    });
}

#[cfg(target_os = "linux")]
async fn run_platform(
    tx: mpsc::Sender<DeviceUpdate>,
    cmd_rx: mpsc::Receiver<BluetoothCommand>,
) {
    linux::run_real(tx, cmd_rx).await;
}

#[cfg(target_os = "windows")]
async fn run_platform(
    tx: mpsc::Sender<DeviceUpdate>,
    cmd_rx: mpsc::Receiver<BluetoothCommand>,
) {
    windows::run_real(tx, cmd_rx).await;
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
async fn run_platform(
    tx: mpsc::Sender<DeviceUpdate>,
    _cmd_rx: mpsc::Receiver<BluetoothCommand>,
) {
    let _ = tx
        .send(DeviceUpdate::SystemMessage(
            "Backend Bluetooth nativo non supportato su questo sistema operativo".to_string(),
        ))
        .await;
}

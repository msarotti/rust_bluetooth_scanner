use bluer::{Adapter, Address};
use std::{str::FromStr, sync::Arc};
use tokio::sync::mpsc;

use crate::model::{DeviceUpdate, default_status};

pub async fn toggle(adapter: Arc<Adapter>, tx: mpsc::Sender<DeviceUpdate>, addr_str: String) {
    let addr = match Address::from_str(&addr_str) {
        Ok(a) => a,
        Err(_) => {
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
        }
    };

    let device = match adapter.device(addr) {
        Ok(d) => d,
        Err(e) => {
            send_status(
                &tx,
                &addr_str,
                "Error",
                false,
                None,
                None,
                format!("Dispositivo non disponibile: {}", e),
            )
            .await;
            return;
        }
    };

    if device.is_connected().await.unwrap_or(false) {
        disconnect(&device, &tx, &addr_str).await;
    } else {
        connect(&device, &tx, &addr_str).await;
    }
}

async fn connect(device: &bluer::Device, tx: &mpsc::Sender<DeviceUpdate>, addr_str: &str) {
    send_status(
        tx,
        addr_str,
        "Connecting...",
        false,
        None,
        None,
        format!("Connessione a {}...", addr_str),
    )
    .await;

    match device.connect().await {
        Ok(_) => {
            let paired = device.is_paired().await.unwrap_or(false);
            let trusted = device.is_trusted().await.unwrap_or(false);
            send_status(
                tx,
                addr_str,
                "Connected",
                true,
                Some(paired),
                Some(trusted),
                format!("Connesso a {}", addr_str),
            )
            .await;
        }
        Err(e) => {
            send_status(
                tx,
                addr_str,
                "Error",
                false,
                None,
                None,
                format!("Errore connessione {}: {}", addr_str, e),
            )
            .await;
        }
    }
}

async fn disconnect(device: &bluer::Device, tx: &mpsc::Sender<DeviceUpdate>, addr_str: &str) {
    send_status(
        tx,
        addr_str,
        "Disconnecting...",
        true,
        None,
        None,
        format!("Disconnessione da {}...", addr_str),
    )
    .await;

    match device.disconnect().await {
        Ok(_) => {
            let paired = device.is_paired().await.unwrap_or(false);
            let trusted = device.is_trusted().await.unwrap_or(false);
            let status = default_status(false, paired, trusted);
            send_status(
                tx,
                addr_str,
                &status,
                false,
                Some(paired),
                Some(trusted),
                format!("Disconnesso da {}", addr_str),
            )
            .await;
        }
        Err(e) => {
            let still_connected = device.is_connected().await.unwrap_or(true);
            send_status(
                tx,
                addr_str,
                "Error",
                still_connected,
                None,
                None,
                format!("Errore disconnessione {}: {}", addr_str, e),
            )
            .await;
        }
    }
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

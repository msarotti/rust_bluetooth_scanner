use ratatui::widgets::ListState;

use crate::model::{Device, DeviceCategory, DeviceUpdate, NowPlaying, devices_in_category};

const ALL_CATEGORIES: [DeviceCategory; 3] = [
    DeviceCategory::Connected,
    DeviceCategory::Known,
    DeviceCategory::Discovered,
];

pub struct App {
    pub devices: Vec<Device>,
    pub selected_address: Option<String>,
    pub connected_state: ListState,
    pub known_state: ListState,
    pub discovered_state: ListState,
    pub is_scanning: bool,
    pub status_message: Option<String>,
    pub now_playing: Option<NowPlaying>,
}

impl App {
    pub fn new() -> Self {
        Self {
            devices: Vec::new(),
            selected_address: None,
            connected_state: ListState::default(),
            known_state: ListState::default(),
            discovered_state: ListState::default(),
            is_scanning: false,
            status_message: None,
            now_playing: None,
        }
    }

    pub fn selected_device(&self) -> Option<&Device> {
        let addr = self.selected_address.as_ref()?;
        self.devices.iter().find(|d| &d.address == addr)
    }

    pub fn select_previous(&mut self) {
        let ordered = self.ordered_addresses();
        if ordered.is_empty() {
            self.selected_address = None;
            return;
        }
        let next_idx = self
            .selected_position(&ordered)
            .map_or(0, |i| i.saturating_sub(1));
        self.selected_address = Some(ordered[next_idx].clone());
    }

    pub fn select_next(&mut self) {
        let ordered = self.ordered_addresses();
        if ordered.is_empty() {
            self.selected_address = None;
            return;
        }
        let max_idx = ordered.len() - 1;
        let next_idx = self
            .selected_position(&ordered)
            .map_or(0, |i| (i + 1).min(max_idx));
        self.selected_address = Some(ordered[next_idx].clone());
    }

    pub fn select_next_section(&mut self) {
        let start_idx = match self.selected_device().map(Device::category) {
            Some(DeviceCategory::Connected) => 1,
            Some(DeviceCategory::Known) => 2,
            Some(DeviceCategory::Discovered) | None => 0,
        };

        for offset in 0..ALL_CATEGORIES.len() {
            let category = ALL_CATEGORIES[(start_idx + offset) % ALL_CATEGORIES.len()];
            let list = devices_in_category(&self.devices, category);
            if let Some(first) = list.first() {
                self.selected_address = Some(first.address.clone());
                return;
            }
        }
    }

    pub fn update(&mut self, msg: DeviceUpdate) {
        match msg {
            DeviceUpdate::DeviceUpsert {
                device,
                force_status,
            } => self.upsert_device(device, force_status),
            DeviceUpdate::DeviceRemoved(addr) => self.remove_device(&addr),
            DeviceUpdate::StatusUpdate {
                address,
                status,
                connected,
                paired,
                trusted,
                message,
            } => {
                if let Some(device) = self.devices.iter_mut().find(|d| d.address == address) {
                    device.status = status;
                    device.connected = connected;
                    if !connected {
                        device.audio_info = None;
                    }
                    if let Some(p) = paired {
                        device.paired = p;
                    }
                    if let Some(t) = trusted {
                        device.trusted = t;
                    }
                }
                if message.is_some() {
                    self.status_message = message;
                }
                self.ensure_valid_selection();
            }
            DeviceUpdate::AudioTelemetry {
                devices,
                system_now_playing,
            } => {
                self.now_playing = system_now_playing;
                for device in &mut self.devices {
                    let key = device.address.to_ascii_uppercase();
                    if let Some(info) = devices.get(&key) {
                        device.is_audio = true;
                        device.audio_info = if device.connected {
                            Some(info.clone())
                        } else {
                            None
                        };
                    } else {
                        device.audio_info = None;
                    }
                }
            }
            DeviceUpdate::ScanStateChanged(is_scanning) => {
                self.is_scanning = is_scanning;
            }
            DeviceUpdate::SystemMessage(message) => {
                self.status_message = Some(message);
            }
        }
    }

    fn ordered_addresses(&self) -> Vec<String> {
        let mut result = Vec::with_capacity(self.devices.len());
        for category in ALL_CATEGORIES {
            for dev in devices_in_category(&self.devices, category) {
                result.push(dev.address.clone());
            }
        }
        result
    }

    fn selected_position(&self, ordered: &[String]) -> Option<usize> {
        let addr = self.selected_address.as_ref()?;
        ordered.iter().position(|a| a == addr)
    }

    fn ensure_valid_selection(&mut self) {
        let ordered = self.ordered_addresses();
        if ordered.is_empty() {
            self.selected_address = None;
            return;
        }
        let still_present = self
            .selected_address
            .as_ref()
            .is_some_and(|addr| ordered.contains(addr));
        if !still_present {
            self.selected_address = Some(ordered[0].clone());
        }
    }

    fn upsert_device(&mut self, device: Device, force_status: bool) {
        if let Some(existing) = self
            .devices
            .iter_mut()
            .find(|d| d.address == device.address)
        {
            if device.name != "Unknown" {
                existing.name = device.name;
            }
            if device.rssi.is_some() {
                existing.rssi = device.rssi;
            }
            if device.is_audio {
                existing.is_audio = true;
            }

            let keep_error = !force_status && existing.status == "Error" && !device.connected;
            if !existing.is_busy() {
                existing.connected = device.connected;
                if !device.connected {
                    existing.audio_info = None;
                }
                existing.paired = device.paired;
                existing.trusted = device.trusted;
                if !keep_error {
                    existing.status = device.status;
                }
            }
        } else {
            self.devices.push(device);
        }
        self.ensure_valid_selection();
    }

    fn remove_device(&mut self, addr: &str) {
        let ordered_before = self.ordered_addresses();
        let prev_pos = self.selected_position(&ordered_before);

        self.devices.retain(|d| d.address != addr);

        if self.selected_address.as_deref() == Some(addr) {
            let ordered_after = self.ordered_addresses();
            if ordered_after.is_empty() {
                self.selected_address = None;
            } else {
                let idx = prev_pos.unwrap_or(0).min(ordered_after.len() - 1);
                self.selected_address = Some(ordered_after[idx].clone());
            }
        } else {
            self.ensure_valid_selection();
        }
    }
}

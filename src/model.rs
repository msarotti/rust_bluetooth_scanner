use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeviceCategory {
    Connected,
    Known,
    Discovered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackStatus {
    Playing,
    Paused,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NowPlaying {
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub status: PlaybackStatus,
    pub player: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioInfo {
    pub codec: Option<String>,
    pub bitrate: Option<String>,
    pub sample_rate_hz: Option<u32>,
    pub profile: Option<String>,
    pub transport_state: Option<String>,
    pub now_playing: Option<NowPlaying>,
}

pub struct Device {
    pub name: String,
    pub address: String,
    pub connected: bool,
    pub paired: bool,
    pub trusted: bool,
    pub rssi: Option<i16>,
    pub status: String,
    pub is_audio: bool,
    pub audio_info: Option<AudioInfo>,
}

impl Device {
    pub fn category(&self) -> DeviceCategory {
        if self.connected {
            DeviceCategory::Connected
        } else if self.paired || self.trusted {
            DeviceCategory::Known
        } else {
            DeviceCategory::Discovered
        }
    }

    pub fn sort_key(&self) -> (bool, String, &str) {
        (
            self.name == "Unknown",
            self.name.to_lowercase(),
            self.address.as_str(),
        )
    }

    pub fn is_busy(&self) -> bool {
        self.status == "Connecting..." || self.status == "Disconnecting..."
    }
}

pub fn default_status(connected: bool, paired: bool, trusted: bool) -> String {
    if connected {
        "Connected".to_string()
    } else if paired {
        "Paired".to_string()
    } else if trusted {
        "Known".to_string()
    } else {
        "Ready".to_string()
    }
}

pub fn devices_in_category(devices: &[Device], category: DeviceCategory) -> Vec<&Device> {
    let mut list: Vec<&Device> = devices
        .iter()
        .filter(|d| d.category() == category)
        .collect();
    list.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    list
}

pub enum DeviceUpdate {
    DeviceUpsert {
        device: Device,
        force_status: bool,
    },
    DeviceRemoved(String),
    StatusUpdate {
        address: String,
        status: String,
        connected: bool,
        paired: Option<bool>,
        trusted: Option<bool>,
        message: Option<String>,
    },
    AudioTelemetry {
        devices: HashMap<String, AudioInfo>,
        system_now_playing: Option<NowPlaying>,
    },
    ScanStateChanged(bool),
    SystemMessage(String),
}

pub enum BluetoothCommand {
    ToggleConnect(String),
    ToggleScan,
    Refresh,
}

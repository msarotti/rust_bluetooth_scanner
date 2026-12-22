use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeviceCategory {
    Connected,
    Known,
    Discovered,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceType {
    Audio,
    Phone,
    #[default]
    Unknown,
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhoneInfo {
    pub battery_level: Option<u8>,      // Percentuale (0-100)
    pub battery_status: Option<String>, // "In carica", "Carico", ecc.
    pub storage_capacity: Option<u64>,  // GB (non esposto via BT standard)
    pub notifications: Option<usize>,   // Numero di notifiche (se disponibile)
    pub profiles: Vec<String>,          // Profili/servizi Bluetooth rilevati
}

impl PhoneInfo {
    pub fn clear_live_data(&mut self) {
        self.battery_level = None;
        self.battery_status = None;
        self.storage_capacity = None;
        self.notifications = None;
    }
}

pub struct Device {
    pub name: String,
    pub address: String,
    pub connected: bool,
    pub paired: bool,
    pub trusted: bool,
    pub rssi: Option<i16>,
    pub status: String,
    pub device_type: DeviceType,
    pub audio_info: Option<AudioInfo>,
    pub phone_info: Option<PhoneInfo>,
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

    pub fn is_audio(&self) -> bool {
        self.device_type == DeviceType::Audio
    }

    pub fn is_phone(&self) -> bool {
        self.device_type == DeviceType::Phone
    }
}

pub fn is_phone_cod(cod: u32) -> bool {
    let major_device_class = (cod >> 8) & 0x1F;
    major_device_class == 0x02
}

pub fn is_audio_cod(cod: u32) -> bool {
    let major_device_class = (cod >> 8) & 0x1F;
    let has_audio_service_bit = (cod & (1 << 21)) != 0;
    major_device_class == 0x04 || has_audio_service_bit
}

pub fn phone_profile_from_uuid16(uuid16: u16) -> Option<&'static str> {
    match uuid16 {
        0x111E | 0x111F => Some("HFP (Vivavoce)"),
        0x110A | 0x110B | 0x110D => Some("A2DP (Audio)"),
        0x110C | 0x110E => Some("AVRCP (Media)"),
        0x112F | 0x1130 => Some("PBAP (Rubrica)"),
        0x1132..=0x1134 => Some("MAP (Messaggi)"),
        0x1115..=0x1117 => Some("PAN (Tethering)"),
        0x1105 | 0x1106 => Some("OBEX (File)"),
        0x180F => Some("Battery Service"),
        _ => None,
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
        device: Box<Device>,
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

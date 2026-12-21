#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeviceCategory {
    Connected,
    Known,
    Discovered,
}

pub struct Device {
    pub name: String,
    pub address: String,
    pub connected: bool,
    pub paired: bool,
    pub trusted: bool,
    pub rssi: Option<i16>,
    pub status: String,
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
    ScanFinished,
    SystemMessage(String),
}

pub enum BluetoothCommand {
    ToggleConnect(String),
    Refresh,
}

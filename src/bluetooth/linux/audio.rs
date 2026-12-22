use std::{collections::HashMap, time::Duration};

use dbus::{
    arg::{ArgType, PropMap, RefArg, prop_cast},
    blocking::{
        Connection,
        stdintf::org_freedesktop_dbus::{ObjectManager, Properties},
    },
};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::model::{AudioInfo, DeviceUpdate, NowPlaying, PlaybackStatus};

const DBUS_TIMEOUT: Duration = Duration::from_millis(800);
const POLL_INTERVAL: Duration = Duration::from_secs(2);

pub fn spawn_audio_monitor(tx: mpsc::Sender<DeviceUpdate>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(POLL_INTERVAL);
        loop {
            interval.tick().await;
            if tx.is_closed() {
                break;
            }
            let (devices, system_now_playing) = collect_audio_telemetry().await;
            if tx
                .send(DeviceUpdate::AudioTelemetry {
                    devices,
                    system_now_playing,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    });
}

pub async fn collect_audio_telemetry() -> (HashMap<String, AudioInfo>, Option<NowPlaying>) {
    let bluez_task = tokio::task::spawn_blocking(query_bluez_audio);
    let mpris_task = tokio::task::spawn_blocking(query_mpris_now_playing);
    let pipewire_task = query_pipewire_audio();

    let (bluez_res, mpris_res, pipewire_map) = tokio::join!(bluez_task, mpris_task, pipewire_task);

    let bluez_map = bluez_res.unwrap_or_default();
    let system_now_playing = mpris_res.unwrap_or(None);

    let merged = merge_audio_sources(bluez_map, pipewire_map);
    (merged, system_now_playing)
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct DecodedCodec {
    codec: String,
    bitrate: Option<String>,
    sample_rate_hz: Option<u32>,
}

#[derive(Debug, Default, Clone)]
struct PipeWireDeviceAudio {
    codec_raw: Option<String>,
    profile_raw: Option<String>,
    ldac_quality: Option<String>,
    sample_rate_hz: Option<u32>,
    state: Option<String>,
}

fn merge_audio_sources(
    bluez: HashMap<String, AudioInfo>,
    pipewire: HashMap<String, PipeWireDeviceAudio>,
) -> HashMap<String, AudioInfo> {
    let mut merged = bluez;

    for (addr, pw) in pipewire {
        let entry = merged.entry(addr).or_default();

        if entry.sample_rate_hz.is_none() {
            entry.sample_rate_hz = pw.sample_rate_hz;
        }

        if let Some(pw_codec_raw) = pw.codec_raw.as_deref() {
            let pw_codec_name = format_pipewire_codec_name(pw_codec_raw);
            let should_override = match entry.codec.as_deref() {
                None => true,
                Some("SBC") if pw_codec_name == "SBC-XQ" => true,
                Some(c) if c.starts_with("Vendor ") => true,
                _ => false,
            };
            if should_override {
                entry.codec = Some(pw_codec_name);
            }
        }

        if entry.profile.is_none() {
            entry.profile = pw.profile_raw.as_deref().map(format_pipewire_profile);
        }

        if entry.transport_state.is_none() {
            entry.transport_state = pw.state.as_deref().map(format_transport_state);
        }

        if entry.bitrate.is_none() {
            entry.bitrate = estimate_bitrate_from_pipewire(
                entry.codec.as_deref(),
                pw.codec_raw.as_deref(),
                pw.ldac_quality.as_deref(),
                entry.sample_rate_hz,
            );
        }
    }

    for entry in merged.values_mut() {
        if entry.bitrate.is_none() {
            entry.bitrate = estimate_bitrate_from_pipewire(
                entry.codec.as_deref(),
                None,
                None,
                entry.sample_rate_hz,
            );
        }
    }

    merged
}

fn query_bluez_audio() -> HashMap<String, AudioInfo> {
    let Ok(conn) = Connection::new_system() else {
        return HashMap::new();
    };

    let proxy = conn.with_proxy("org.bluez", "/", DBUS_TIMEOUT);
    let Ok(objects) = proxy.get_managed_objects() else {
        return HashMap::new();
    };

    let mut best_transports: HashMap<String, (u8, AudioInfo)> = HashMap::new();
    let mut device_players: HashMap<String, NowPlaying> = HashMap::new();

    for (path, interfaces) in &objects {
        if let Some(props) = interfaces.get("org.bluez.MediaTransport1") {
            let dev_addr = prop_cast::<dbus::Path<'static>>(props, "Device")
                .and_then(|p| mac_from_bluez_path(p))
                .or_else(|| mac_from_bluez_path(path));

            let Some(addr) = dev_addr else {
                continue;
            };

            let codec_id = prop_cast::<u8>(props, "Codec").copied();
            let config = extract_bytes(props, "Configuration").unwrap_or_default();
            let uuid = prop_cast::<String>(props, "UUID").map(String::as_str);
            let state = prop_cast::<String>(props, "State").map(String::as_str);

            let mut score: u8 = match state {
                Some("active") => 100,
                Some("pending") => 50,
                Some("idle") => 10,
                _ => 5,
            };
            if let Some(u) = uuid {
                let u_lower = u.to_ascii_lowercase();
                if u_lower.starts_with("0000110b") || u_lower.starts_with("00002bc9") {
                    score = score.saturating_add(20);
                }
            }

            let decoded = codec_id.map(|id| decode_bluez_codec(id, &config, uuid));
            let profile = uuid.and_then(profile_from_uuid);
            let info = AudioInfo {
                codec: decoded.as_ref().map(|d| d.codec.clone()),
                bitrate: decoded.as_ref().and_then(|d| d.bitrate.clone()),
                sample_rate_hz: decoded.as_ref().and_then(|d| d.sample_rate_hz),
                profile,
                transport_state: state.map(format_transport_state),
                now_playing: None,
            };

            let replace = best_transports
                .get(&addr)
                .is_none_or(|(prev_score, _)| score > *prev_score);
            if replace {
                best_transports.insert(addr, (score, info));
            }
        }

        if let Some(props) = interfaces.get("org.bluez.MediaPlayer1")
            && let Some(addr) = mac_from_bluez_path(path)
            && let Some(np) = parse_bluez_media_player(props)
        {
            let replace = device_players
                .get(&addr)
                .is_none_or(|existing| now_playing_rank(&np) > now_playing_rank(existing));
            if replace {
                device_players.insert(addr, np);
            }
        }
    }

    let mut result: HashMap<String, AudioInfo> = best_transports
        .into_iter()
        .map(|(addr, (_, info))| (addr, info))
        .collect();

    for (addr, np) in device_players {
        result.entry(addr).or_default().now_playing = Some(np);
    }

    result
}

fn parse_bluez_media_player(props: &PropMap) -> Option<NowPlaying> {
    let status = match prop_cast::<String>(props, "Status").map(|s| s.to_ascii_lowercase()) {
        Some(ref s) if s == "playing" => PlaybackStatus::Playing,
        Some(ref s) if s == "paused" => PlaybackStatus::Paused,
        _ => PlaybackStatus::Stopped,
    };

    let player = prop_cast::<String>(props, "Name")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let track_variant = props.get("Track")?;
    let track = extract_dict_strings(track_variant);

    let title = track
        .get("Title")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let artist = track
        .get("Artist")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let album = track
        .get("Album")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Some(NowPlaying {
        title,
        artist,
        album,
        status,
        player,
    })
}

fn query_mpris_now_playing() -> Option<NowPlaying> {
    let conn = Connection::new_session().ok()?;
    let dbus_proxy = conn.with_proxy(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        DBUS_TIMEOUT,
    );
    let (names,): (Vec<String>,) = dbus_proxy
        .method_call("org.freedesktop.DBus", "ListNames", ())
        .ok()?;

    let mut best: Option<NowPlaying> = None;

    for bus_name in names
        .into_iter()
        .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
    {
        let proxy = conn.with_proxy(&bus_name, "/org/mpris/MediaPlayer2", DBUS_TIMEOUT);
        let Ok(props) = proxy.get_all("org.mpris.MediaPlayer2.Player") else {
            continue;
        };

        let status = match prop_cast::<String>(&props, "PlaybackStatus")
            .map(|s| s.to_ascii_lowercase())
        {
            Some(ref s) if s == "playing" => PlaybackStatus::Playing,
            Some(ref s) if s == "paused" => PlaybackStatus::Paused,
            _ => PlaybackStatus::Stopped,
        };

        let Some(metadata_var) = props.get("Metadata") else {
            continue;
        };
        let meta = extract_dict_strings(metadata_var);

        let title = meta
            .get("xesam:title")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let Some(title) = title else {
            continue;
        };

        let artist = meta
            .get("xesam:artist")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let album = meta
            .get("xesam:album")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let identity: Option<String> = proxy
            .get::<String>("org.mpris.MediaPlayer2", "Identity")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                bus_name
                    .strip_prefix("org.mpris.MediaPlayer2.")
                    .map(|s| s.split('.').next().unwrap_or(s).to_string())
            });

        let candidate = NowPlaying {
            title,
            artist,
            album,
            status,
            player: identity,
        };

        if best
            .as_ref()
            .is_none_or(|curr| now_playing_rank(&candidate) > now_playing_rank(curr))
        {
            best = Some(candidate);
        }
    }

    best
}

fn now_playing_rank(np: &NowPlaying) -> u8 {
    let status_score = match np.status {
        PlaybackStatus::Playing => 30,
        PlaybackStatus::Paused => 20,
        PlaybackStatus::Stopped => 5,
    };
    let meta_score = if np.artist.is_some() { 2 } else { 0 };
    status_score + meta_score
}

async fn query_pipewire_audio() -> HashMap<String, PipeWireDeviceAudio> {
    let fut = tokio::process::Command::new("pw-dump").output();
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_millis(1200), fut).await else {
        return HashMap::new();
    };
    if !output.status.success() {
        return HashMap::new();
    }
    parse_pipewire_dump(&output.stdout)
}

fn parse_pipewire_dump(json_bytes: &[u8]) -> HashMap<String, PipeWireDeviceAudio> {
    let Ok(Value::Array(objects)) = serde_json::from_slice::<Value>(json_bytes) else {
        return HashMap::new();
    };

    let mut device_id_to_mac: HashMap<u64, String> = HashMap::new();
    let mut devices: HashMap<String, PipeWireDeviceAudio> = HashMap::new();

    // First pass: PipeWire:Interface:Device for bluez5 device address, profile, codec
    for obj in &objects {
        if obj.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Device") {
            continue;
        }
        let Some(props) = obj.pointer("/info/props") else {
            continue;
        };
        let Some(mac) = props
            .get("api.bluez5.address")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_uppercase())
        else {
            continue;
        };

        if let Some(id) = obj.get("id").and_then(Value::as_u64) {
            device_id_to_mac.insert(id, mac.clone());
        }

        let entry = devices.entry(mac).or_default();
        if let Some(codec) = props.get("api.bluez5.codec").and_then(Value::as_str) {
            entry.codec_raw = Some(codec.to_string());
        }
        if let Some(profile) = props.get("api.bluez5.profile").and_then(Value::as_str) {
            entry.profile_raw = Some(profile.to_string());
        }
        if let Some(quality) = props
            .get("bluez5.a2dp.ldac.quality")
            .and_then(Value::as_str)
        {
            entry.ldac_quality = Some(quality.to_string());
        }
    }

    // Second pass: PipeWire:Interface:Node (usually has active codec, rate, LDAC quality, state)
    for obj in &objects {
        if obj.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let Some(props) = obj.pointer("/info/props") else {
            continue;
        };

        let mac = props
            .get("api.bluez5.address")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_uppercase())
            .or_else(|| {
                props
                    .get("device.id")
                    .and_then(Value::as_u64)
                    .and_then(|id| device_id_to_mac.get(&id).cloned())
            });

        let Some(mac) = mac else {
            continue;
        };

        let media_class = props
            .get("media.class")
            .and_then(Value::as_str)
            .unwrap_or("");
        let is_sink = media_class.contains("Sink");
        let node_state = obj.pointer("/info/state").and_then(Value::as_str);

        let entry = devices.entry(mac).or_default();

        // Prefer output sink node properties when both sink and source nodes exist
        let should_prefer = is_sink || entry.codec_raw.is_none();
        if should_prefer {
            if let Some(codec) = props.get("api.bluez5.codec").and_then(Value::as_str) {
                entry.codec_raw = Some(codec.to_string());
            }
            if let Some(profile) = props.get("api.bluez5.profile").and_then(Value::as_str) {
                entry.profile_raw = Some(profile.to_string());
            }
            if let Some(quality) = props
                .get("bluez5.a2dp.ldac.quality")
                .and_then(Value::as_str)
            {
                entry.ldac_quality = Some(quality.to_string());
            }
            if let Some(rate) = extract_pipewire_sample_rate(obj, props) {
                entry.sample_rate_hz = Some(rate);
            }
            if let Some(state) = node_state
                && (state == "running" || entry.state.is_none())
            {
                entry.state = Some(state.to_string());
            }
        }
    }

    devices
}

fn extract_pipewire_sample_rate(obj: &Value, props: &Value) -> Option<u32> {
    if let Some(rate) = props.get("audio.rate").and_then(json_as_u32) {
        return Some(rate);
    }
    if let Some(formats) = obj.pointer("/info/params/Format").and_then(Value::as_array) {
        for fmt in formats {
            if let Some(rate) = fmt.get("rate").and_then(json_as_u32) {
                return Some(rate);
            }
        }
    }
    None
}

fn json_as_u32(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| v.as_str().and_then(|s| s.parse::<u32>().ok()))
}

fn mac_from_bluez_path(path: &str) -> Option<String> {
    for segment in path.split('/') {
        if let Some(rest) = segment.strip_prefix("dev_")
            && rest.len() == 17
        {
            return Some(rest.replace('_', ":").to_ascii_uppercase());
        }
    }
    None
}

fn unwrap_variant(mut arg: &dyn RefArg) -> &dyn RefArg {
    while arg.arg_type() == ArgType::Variant {
        if let Some(inner) = arg.as_iter().and_then(|mut it| it.next()) {
            arg = inner;
        } else {
            break;
        }
    }
    arg
}

fn extract_bytes(props: &PropMap, key: &str) -> Option<Vec<u8>> {
    if let Some(bytes) = prop_cast::<Vec<u8>>(props, key) {
        return Some(bytes.clone());
    }
    let val = unwrap_variant(props.get(key)?);
    let iter = val.as_iter()?;
    let mut out = Vec::new();
    for item in iter {
        out.push(unwrap_variant(item).as_u64()? as u8);
    }
    Some(out)
}

fn extract_dict_strings(arg: &dyn RefArg) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let dict = unwrap_variant(arg);
    let Some(mut iter) = dict.as_iter() else {
        return out;
    };

    while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
        let Some(key) = unwrap_variant(k).as_str() else {
            continue;
        };
        let val = unwrap_variant(v);
        if let Some(s) = val.as_str() {
            out.insert(key.to_string(), s.to_string());
        } else if val.arg_type() == ArgType::Array
            && let Some(arr_iter) = val.as_iter()
        {
            let parts: Vec<String> = arr_iter
                .filter_map(|el| unwrap_variant(el).as_str().map(str::to_string))
                .filter(|s| !s.trim().is_empty())
                .collect();
            if !parts.is_empty() {
                out.insert(key.to_string(), parts.join(", "));
            }
        }
    }

    out
}

fn profile_from_uuid(uuid: &str) -> Option<String> {
    let u = uuid.to_ascii_lowercase();
    if u.starts_with("0000110b") {
        Some("A2DP Sink".to_string())
    } else if u.starts_with("0000110a") {
        Some("A2DP Source".to_string())
    } else if u.starts_with("00002bc9") || u.starts_with("00002bcb") {
        Some("LE Audio (BAP)".to_string())
    } else if u.starts_with("0000111e") || u.starts_with("00001108") {
        Some("HFP/HSP".to_string())
    } else {
        None
    }
}

fn format_pipewire_profile(profile: &str) -> String {
    let lower = profile.to_ascii_lowercase();
    if lower.starts_with("a2dp-sink") {
        "A2DP Sink".to_string()
    } else if lower.starts_with("a2dp-source") {
        "A2DP Source".to_string()
    } else if lower.starts_with("bap-sink") || lower.starts_with("bap-source") {
        "LE Audio (BAP)".to_string()
    } else if lower.starts_with("headset-head-unit") {
        "HFP/HSP".to_string()
    } else {
        profile.to_string()
    }
}

fn format_transport_state(state: &str) -> String {
    match state.to_ascii_lowercase().as_str() {
        "active" | "running" => "Attivo".to_string(),
        "pending" => "In avvio".to_string(),
        "idle" => "In attesa".to_string(),
        "suspended" => "Sospeso".to_string(),
        other => other.to_string(),
    }
}

fn format_pipewire_codec_name(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "ldac" => "LDAC".to_string(),
        "aac" => "AAC".to_string(),
        "sbc" => "SBC".to_string(),
        "sbc_xq" => "SBC-XQ".to_string(),
        "aptx" => "aptX".to_string(),
        "aptx_hd" => "aptX HD".to_string(),
        "aptx_ll" | "aptx_ll_duplex" => "aptX LL".to_string(),
        "aptx_adaptive" => "aptX Adaptive".to_string(),
        "aptx_lossless" => "aptX Lossless".to_string(),
        "lc3" => "LC3".to_string(),
        "lc3_swb" => "LC3-SWB".to_string(),
        "msbc" => "mSBC".to_string(),
        "cvsd" => "CVSD".to_string(),
        "faststream" | "faststream_duplex" => "FastStream".to_string(),
        s if s.starts_with("opus") => "Opus".to_string(),
        s if s.starts_with("lhdc") => "LHDC".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

fn estimate_bitrate_from_pipewire(
    codec_name: Option<&str>,
    codec_raw: Option<&str>,
    ldac_quality: Option<&str>,
    sample_rate_hz: Option<u32>,
) -> Option<String> {
    let codec = codec_raw
        .map(|s| s.to_ascii_lowercase())
        .or_else(|| codec_name.map(|s| s.to_ascii_lowercase()))?;

    let is_44k_family = matches!(sample_rate_hz, Some(44100 | 88200));

    match codec.as_str() {
        "ldac" => {
            let (hq, sq, mq) = if is_44k_family {
                (909, 606, 303)
            } else {
                (990, 660, 330)
            };
            match ldac_quality.map(|q| q.to_ascii_lowercase()).as_deref() {
                Some("hq") => Some(format!("{} kbps (HQ)", hq)),
                Some("sq") => Some(format!("{} kbps (SQ)", sq)),
                Some("mq") => Some(format!("{} kbps (MQ)", mq)),
                _ => Some(format!("Adattivo ({}-{} kbps)", mq, hq)),
            }
        }
        "sbc_xq" | "sbc-xq" => {
            let kbps = if is_44k_family { 452 } else { 551 };
            Some(format!("~{} kbps", kbps))
        }
        "aptx" | "aptx_ll" | "aptx_ll_duplex" | "aptx ll" => {
            let kbps = match sample_rate_hz {
                Some(44100) => 352,
                Some(48000) => 384,
                _ => 352,
            };
            Some(format!("{} kbps", kbps))
        }
        "aptx_hd" | "aptx hd" => {
            let kbps = match sample_rate_hz {
                Some(44100) => 529,
                Some(48000) => 576,
                _ => 576,
            };
            Some(format!("{} kbps", kbps))
        }
        "aptx_adaptive" | "aptx adaptive" => Some("Adattivo (279-420 kbps)".to_string()),
        "msbc" | "cvsd" | "lc3_swb" | "lc3-swb" => Some("64 kbps".to_string()),
        _ => None,
    }
}

fn decode_bluez_codec(codec_id: u8, config: &[u8], uuid: Option<&str>) -> DecodedCodec {
    let is_bap = uuid.is_some_and(|u| {
        let lower = u.to_ascii_lowercase();
        lower.starts_with("00002bc9") || lower.starts_with("00002bcb")
    });

    if is_bap && codec_id == 0x06 {
        return decode_lc3_config(config);
    }

    match codec_id {
        0x00 => decode_sbc_config(config),
        0x01 => DecodedCodec {
            codec: "MPEG-1,2 Audio".to_string(),
            bitrate: None,
            sample_rate_hz: None,
        },
        0x02 => decode_aac_config(config),
        0x04 => DecodedCodec {
            codec: "ATRAC".to_string(),
            bitrate: None,
            sample_rate_hz: None,
        },
        0x06 => decode_lc3_config(config),
        0xFF => decode_vendor_config(config),
        other => DecodedCodec {
            codec: format!("Codec 0x{:02x}", other),
            bitrate: None,
            sample_rate_hz: None,
        },
    }
}

fn decode_sbc_config(config: &[u8]) -> DecodedCodec {
    if config.len() < 4 {
        return DecodedCodec {
            codec: "SBC".to_string(),
            bitrate: None,
            sample_rate_hz: None,
        };
    }

    let freq_bits = config[0] & 0xF0;
    let sample_rate_hz = match freq_bits {
        0x80 => Some(16_000),
        0x40 => Some(32_000),
        0x20 => Some(44_100),
        0x10 => Some(48_000),
        _ => None,
    };

    let ch_mode = config[0] & 0x0F; // 0x08 Mono, 0x04 Dual, 0x02 Stereo, 0x01 Joint Stereo
    let blocks: u32 = match config[1] & 0xF0 {
        0x80 => 4,
        0x40 => 8,
        0x20 => 12,
        0x10 => 16,
        _ => 16,
    };
    let subbands: u32 = match config[1] & 0x0C {
        0x08 => 4,
        0x04 => 8,
        _ => 8,
    };
    let bitpool = u32::from(config[3]);

    let is_sbc_xq = ch_mode == 0x04 && bitpool >= 38 && subbands == 8 && blocks == 16;

    let bitrate = sample_rate_hz.and_then(|rate| {
        if bitpool == 0 {
            return None;
        }
        let frame_len = match ch_mode {
            0x08 => 4 + (4 * subbands) / 8 + (blocks * bitpool).div_ceil(8), // Mono
            0x04 => 4 + (4 * subbands * 2) / 8 + (blocks * 2 * bitpool).div_ceil(8), // Dual
            0x02 => 4 + (4 * subbands * 2) / 8 + (blocks * bitpool).div_ceil(8), // Stereo
            0x01 => 4 + (4 * subbands * 2) / 8 + (subbands + blocks * bitpool).div_ceil(8), // Joint Stereo
            _ => return None,
        };
        let bps = (8_u64 * u64::from(frame_len) * u64::from(rate))
            / (u64::from(subbands) * u64::from(blocks));
        Some(format!("{} kbps", (bps + 500) / 1000))
    });

    DecodedCodec {
        codec: if is_sbc_xq { "SBC-XQ" } else { "SBC" }.to_string(),
        bitrate,
        sample_rate_hz,
    }
}

fn decode_aac_config(config: &[u8]) -> DecodedCodec {
    if config.len() < 6 {
        return DecodedCodec {
            codec: "AAC".to_string(),
            bitrate: None,
            sample_rate_hz: None,
        };
    }

    let freq_word = (u16::from(config[1]) << 4) | u16::from((config[2] & 0xF0) >> 4);
    let sample_rate_hz = match freq_word {
        0x0800 => Some(8_000),
        0x0400 => Some(11_025),
        0x0200 => Some(12_000),
        0x0100 => Some(16_000),
        0x0080 => Some(22_050),
        0x0040 => Some(24_000),
        0x0020 => Some(32_000),
        0x0010 => Some(44_100),
        0x0008 => Some(48_000),
        0x0004 => Some(64_000),
        0x0002 => Some(88_200),
        0x0001 => Some(96_000),
        _ => None,
    };

    let vbr = (config[3] & 0x80) != 0;
    let max_bps = (u32::from(config[3] & 0x7F) << 16)
        | (u32::from(config[4]) << 8)
        | u32::from(config[5]);

    let bitrate = if max_bps > 0 {
        let kbps = (max_bps + 500) / 1000;
        if vbr {
            Some(format!("{} kbps (VBR)", kbps))
        } else {
            Some(format!("{} kbps", kbps))
        }
    } else if vbr {
        Some("VBR".to_string())
    } else {
        None
    };

    DecodedCodec {
        codec: "AAC".to_string(),
        bitrate,
        sample_rate_hz,
    }
}

fn decode_lc3_config(config: &[u8]) -> DecodedCodec {
    let mut sample_rate_hz = None;
    let mut frame_duration_us: Option<u32> = None;
    let mut octets_per_frame: Option<u32> = None;

    let mut i = 0;
    while i < config.len() {
        let len = usize::from(config[i]);
        if len == 0 || i + len >= config.len() {
            break;
        }
        let ltv_type = config[i + 1];
        let val = &config[i + 2..=i + len];
        match (ltv_type, val) {
            (0x01, [code]) => {
                sample_rate_hz = match code {
                    0x01 => Some(8_000),
                    0x02 => Some(11_025),
                    0x03 => Some(16_000),
                    0x04 => Some(22_050),
                    0x05 => Some(24_000),
                    0x06 => Some(32_000),
                    0x07 => Some(44_100),
                    0x08 => Some(48_000),
                    0x09 => Some(88_200),
                    0x0A => Some(96_000),
                    _ => None,
                };
            }
            (0x02, [code]) => {
                frame_duration_us = match code {
                    0x00 => Some(7_500),
                    0x01 => Some(10_000),
                    _ => None,
                };
            }
            (0x04, [lo, hi]) => {
                octets_per_frame = Some(u32::from(u16::from_le_bytes([*lo, *hi])));
            }
            _ => {}
        }
        i += len + 1;
    }

    let bitrate = match (octets_per_frame, frame_duration_us) {
        (Some(octets), Some(dur_us)) if octets > 0 && dur_us > 0 => {
            let bps = u64::from(octets) * 8 * 1_000_000 / u64::from(dur_us);
            Some(format!("{} kbps", (bps + 500) / 1000))
        }
        _ => None,
    };

    DecodedCodec {
        codec: "LC3".to_string(),
        bitrate,
        sample_rate_hz,
    }
}

fn decode_vendor_config(config: &[u8]) -> DecodedCodec {
    if config.len() < 6 {
        return DecodedCodec {
            codec: "Vendor".to_string(),
            bitrate: None,
            sample_rate_hz: None,
        };
    }

    let vendor_id = u32::from_le_bytes([config[0], config[1], config[2], config[3]]);
    let codec_id = u16::from_le_bytes([config[4], config[5]]);

    match (vendor_id, codec_id) {
        // Sony LDAC
        (0x0000_012D, 0x00AA) => {
            let sample_rate_hz = config.get(6).and_then(|&b| match b & 0x3F {
                0x20 => Some(44_100),
                0x10 => Some(48_000),
                0x08 => Some(88_200),
                0x04 => Some(96_000),
                0x02 => Some(176_400),
                0x01 => Some(192_000),
                _ => None,
            });
            DecodedCodec {
                codec: "LDAC".to_string(),
                bitrate: None, // Resolved via PipeWire LDAC quality or ABR estimate
                sample_rate_hz,
            }
        }
        // Qualcomm aptX
        (0x0000_004F, 0x0001) => {
            let sample_rate_hz = aptx_sample_rate(config.get(6).copied());
            let bitrate = sample_rate_hz.map(|r| format!("{} kbps", (r * 8 + 500) / 1000));
            DecodedCodec {
                codec: "aptX".to_string(),
                bitrate,
                sample_rate_hz,
            }
        }
        // Qualcomm/CSR aptX Low Latency
        (0x0000_000A, 0x0002) => {
            let sample_rate_hz = aptx_sample_rate(config.get(6).copied());
            let bitrate = sample_rate_hz.map(|r| format!("{} kbps", (r * 8 + 500) / 1000));
            DecodedCodec {
                codec: "aptX LL".to_string(),
                bitrate,
                sample_rate_hz,
            }
        }
        // Qualcomm aptX HD
        (0x0000_00D7, 0x0024) => {
            let sample_rate_hz = aptx_sample_rate(config.get(6).copied());
            let bitrate = sample_rate_hz.map(|r| format!("{} kbps", (r * 12 + 500) / 1000));
            DecodedCodec {
                codec: "aptX HD".to_string(),
                bitrate,
                sample_rate_hz,
            }
        }
        // Qualcomm aptX Adaptive / Lossless
        (0x0000_00D7, 0x00AD) => DecodedCodec {
            codec: "aptX Adaptive".to_string(),
            bitrate: Some("Adattivo (279-420 kbps)".to_string()),
            sample_rate_hz: None,
        },
        (0x0000_00D7, 0x00AE) => DecodedCodec {
            codec: "aptX Lossless".to_string(),
            bitrate: None,
            sample_rate_hz: None,
        },
        // Savitech LHDC
        (0x0000_053A, 0x4C31..=0x4C35) => DecodedCodec {
            codec: "LHDC".to_string(),
            bitrate: None,
            sample_rate_hz: None,
        },
        // Samsung Scalable Codec
        (0x0000_0075, 0x0102 | 0x0103) => DecodedCodec {
            codec: "Samsung Scalable".to_string(),
            bitrate: None,
            sample_rate_hz: None,
        },
        // PipeWire / Google Opus
        (0x0000_05F1, 0x0001 | 0x0005) | (0x0000_00E0, 0x0005) => DecodedCodec {
            codec: "Opus".to_string(),
            bitrate: None,
            sample_rate_hz: None,
        },
        // CSR FastStream
        (0x0000_000A, 0x0001) => DecodedCodec {
            codec: "FastStream".to_string(),
            bitrate: Some("212 kbps".to_string()),
            sample_rate_hz: Some(44_100),
        },
        _ => DecodedCodec {
            codec: format!("Vendor (0x{:04x}:0x{:04x})", vendor_id, codec_id),
            bitrate: None,
            sample_rate_hz: None,
        },
    }
}

fn aptx_sample_rate(byte: Option<u8>) -> Option<u32> {
    match byte? & 0xF0 {
        0x80 => Some(16_000),
        0x40 => Some(32_000),
        0x20 => Some(44_100),
        0x10 => Some(48_000),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_sbc_joint_stereo_44k_bitpool_53() {
        // 44.1 kHz (0x20) | Joint Stereo (0x01), 16 blocks (0x10) | 8 subbands (0x04) | Loudness (0x01), min=2, max=53
        let decoded = decode_bluez_codec(0x00, &[0x21, 0x15, 2, 53], None);
        assert_eq!(decoded.codec, "SBC");
        assert_eq!(decoded.sample_rate_hz, Some(44_100));
        assert_eq!(decoded.bitrate.as_deref(), Some("328 kbps"));
    }

    #[test]
    fn decodes_sbc_xq_dual_channel_48k_bitpool_38() {
        // 48 kHz (0x10) | Dual Channel (0x04), 16 blocks (0x10) | 8 subbands (0x04), min=2, max=38
        let decoded = decode_bluez_codec(0x00, &[0x14, 0x15, 2, 38], None);
        assert_eq!(decoded.codec, "SBC-XQ");
        assert_eq!(decoded.sample_rate_hz, Some(48_000));
        assert_eq!(decoded.bitrate.as_deref(), Some("492 kbps"));
    }

    #[test]
    fn decodes_aac_256k_vbr_44k() {
        // 44.1 kHz => freq_word 0x0010 => b1=0x01, b2_hi=0x00; VBR=1, 256000 bps = 0x03E800
        let config = [0x80, 0x01, 0x04, 0x83, 0xE8, 0x00];
        let decoded = decode_bluez_codec(0x02, &config, None);
        assert_eq!(decoded.codec, "AAC");
        assert_eq!(decoded.sample_rate_hz, Some(44_100));
        assert_eq!(decoded.bitrate.as_deref(), Some("256 kbps (VBR)"));
    }

    #[test]
    fn decodes_ldac_96k() {
        // Sony vendor 0x0000012D, codec 0x00AA, freq 96kHz (0x04), Stereo (0x01)
        let config = [0x2D, 0x01, 0x00, 0x00, 0xAA, 0x00, 0x04, 0x01];
        let decoded = decode_bluez_codec(0xFF, &config, None);
        assert_eq!(decoded.codec, "LDAC");
        assert_eq!(decoded.sample_rate_hz, Some(96_000));
        assert_eq!(decoded.bitrate, None);
    }

    #[test]
    fn decodes_aptx_hd_48k() {
        // Qualcomm vendor 0x000000D7, codec 0x0024, freq 48kHz (0x10)
        let config = [0xD7, 0x00, 0x00, 0x00, 0x24, 0x00, 0x12];
        let decoded = decode_bluez_codec(0xFF, &config, None);
        assert_eq!(decoded.codec, "aptX HD");
        assert_eq!(decoded.sample_rate_hz, Some(48_000));
        assert_eq!(decoded.bitrate.as_deref(), Some("576 kbps"));
    }

    #[test]
    fn merges_bluez_ldac_with_pipewire_hq_quality() {
        let mut bluez = HashMap::new();
        bluez.insert(
            "AA:BB:CC:DD:EE:FF".to_string(),
            AudioInfo {
                codec: Some("LDAC".to_string()),
                bitrate: None,
                sample_rate_hz: Some(96_000),
                profile: Some("A2DP Sink".to_string()),
                transport_state: Some("Attivo".to_string()),
                now_playing: None,
            },
        );

        let pw_json = br#"[
            {
                "id": 42,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "state": "running",
                    "props": {
                        "api.bluez5.address": "aa:bb:cc:dd:ee:ff",
                        "api.bluez5.codec": "ldac",
                        "api.bluez5.profile": "a2dp-sink",
                        "bluez5.a2dp.ldac.quality": "hq",
                        "media.class": "Audio/Sink"
                    }
                }
            }
        ]"#;

        let pw = parse_pipewire_dump(pw_json);
        let merged = merge_audio_sources(bluez, pw);
        let info = merged.get("AA:BB:CC:DD:EE:FF").unwrap();
        assert_eq!(info.codec.as_deref(), Some("LDAC"));
        assert_eq!(info.bitrate.as_deref(), Some("990 kbps (HQ)"));
        assert_eq!(info.sample_rate_hz, Some(96_000));
    }

    #[test]
    fn extracts_mac_from_bluez_path() {
        assert_eq!(
            mac_from_bluez_path("/org/bluez/hci0/dev_14_3F_A6_12_34_56/sep1/fd2"),
            Some("14:3F:A6:12:34:56".to_string())
        );
    }
}

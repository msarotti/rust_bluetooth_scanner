use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use crate::model::{DeviceUpdate, NowPlaying, PlaybackStatus};

const POLL_INTERVAL: Duration = Duration::from_secs(2);

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr.is_ok(),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

pub fn spawn_media_monitor(tx: mpsc::Sender<DeviceUpdate>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(POLL_INTERVAL);
        loop {
            interval.tick().await;
            if tx.is_closed() {
                break;
            }
            let system_now_playing = collect_now_playing().await;
            if tx
                .send(DeviceUpdate::AudioTelemetry {
                    devices: HashMap::new(),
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

pub async fn collect_now_playing() -> Option<NowPlaying> {
    tokio::task::spawn_blocking(query_smtc_now_playing)
        .await
        .unwrap_or(None)
}

fn query_smtc_now_playing() -> Option<NowPlaying> {
    let _com = ComGuard::init();

    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .ok()?
        .get()
        .ok()?;
    let sessions = manager.GetSessions().ok()?;
    let count = sessions.Size().ok()?;

    let mut best: Option<NowPlaying> = None;

    for i in 0..count {
        let Ok(session) = sessions.GetAt(i) else {
            continue;
        };

        let status = session
            .GetPlaybackInfo()
            .ok()
            .and_then(|info| info.PlaybackStatus().ok())
            .map(map_playback_status)
            .unwrap_or(PlaybackStatus::Stopped);

        let Ok(props) = session
            .TryGetMediaPropertiesAsync()
            .ok()
            .and_then(|op| op.get().ok())
            .ok_or(())
        else {
            continue;
        };

        let title = props
            .Title()
            .ok()
            .map(|s| s.to_string().trim().to_string())
            .filter(|s| !s.is_empty());

        let Some(title) = title else {
            continue;
        };

        let artist = props
            .Artist()
            .ok()
            .map(|s| s.to_string().trim().to_string())
            .filter(|s| !s.is_empty());

        let album = props
            .AlbumTitle()
            .ok()
            .map(|s| s.to_string().trim().to_string())
            .filter(|s| !s.is_empty());

        let player = session
            .SourceAppUserModelId()
            .ok()
            .and_then(|s| format_windows_app_id(&s.to_string()));

        let candidate = NowPlaying {
            title,
            artist,
            album,
            status,
            player,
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

fn map_playback_status(
    status: GlobalSystemMediaTransportControlsSessionPlaybackStatus,
) -> PlaybackStatus {
    match status {
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => PlaybackStatus::Playing,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => PlaybackStatus::Paused,
        _ => PlaybackStatus::Stopped,
    }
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

fn format_windows_app_id(aumid: &str) -> Option<String> {
    let trimmed = aumid.trim();
    if trimmed.is_empty() {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("spotify") {
        return Some("Spotify".to_string());
    }
    if lower.contains("chrome") {
        return Some("Google Chrome".to_string());
    }
    if lower.contains("msedge") || lower.contains("edge") {
        return Some("Microsoft Edge".to_string());
    }
    if lower.contains("firefox") {
        return Some("Firefox".to_string());
    }
    if lower.contains("vlc") {
        return Some("VLC".to_string());
    }
    if lower.contains("zunemusic") || lower.contains("mediaplayer") {
        return Some("Media Player".to_string());
    }
    if lower.contains("applemusic") || lower.contains("itunes") {
        return Some("Apple Music".to_string());
    }
    if lower.contains("foobar") {
        return Some("foobar2000".to_string());
    }
    if lower.contains("tidal") {
        return Some("TIDAL".to_string());
    }

    // Fallback: rimuove suffissi UWP ("!App", "_hash") ed estensione ".exe"
    let base = trimmed
        .rsplit('\\')
        .next()
        .unwrap_or(trimmed)
        .split('!')
        .next()
        .unwrap_or(trimmed)
        .split('_')
        .next()
        .unwrap_or(trimmed);
    let clean = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base)
        .trim();

    if clean.is_empty() {
        None
    } else {
        Some(clean.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_common_windows_aumids() {
        assert_eq!(
            format_windows_app_id("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            Some("Spotify".to_string())
        );
        assert_eq!(
            format_windows_app_id("chrome.exe"),
            Some("Google Chrome".to_string())
        );
        assert_eq!(
            format_windows_app_id("msedge.exe"),
            Some("Microsoft Edge".to_string())
        );
        assert_eq!(
            format_windows_app_id("MyPlayer.exe"),
            Some("MyPlayer".to_string())
        );
    }
}

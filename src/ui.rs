use ratatui::{
    prelude::*,
    widgets::{Block, Borders, List, ListItem, ListState, Padding, Paragraph, Wrap},
};

use crate::{
    app::App,
    model::{Device, DeviceCategory, NowPlaying, PlaybackStatus, devices_in_category},
};

pub fn render(f: &mut Frame, app: &mut App) {
    let main_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Header / Stato
            Constraint::Min(9),    // Contenuto principale
            Constraint::Length(3), // Footer controlli
        ])
        .split(f.size());

    let connected_count = app
        .devices
        .iter()
        .filter(|d| d.category() == DeviceCategory::Connected)
        .count();
    let known_count = app
        .devices
        .iter()
        .filter(|d| d.category() == DeviceCategory::Known)
        .count();
    let discovered_count = app
        .devices
        .iter()
        .filter(|d| d.category() == DeviceCategory::Discovered)
        .count();

    render_header(
        f,
        main_chunks[0],
        app.is_scanning,
        app.status_message.as_deref(),
        connected_count,
        known_count,
        discovered_count,
    );

    let list_area = if let Some(audio_dev) = app.selected_device().filter(|d| d.is_audio) {
        let left_constraint = if main_chunks[1].width < 60 {
            Constraint::Percentage(42)
        } else {
            let panel_width = (main_chunks[1].width * 36 / 100).clamp(30, 46);
            Constraint::Length(panel_width)
        };

        let body_chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([left_constraint, Constraint::Min(28)])
            .split(main_chunks[1]);

        render_audio_panel(f, body_chunks[0], audio_dev, app.now_playing.as_ref());
        body_chunks[1]
    } else {
        main_chunks[1]
    };

    let connected = devices_in_category(&app.devices, DeviceCategory::Connected);
    let known = devices_in_category(&app.devices, DeviceCategory::Known);
    let discovered = devices_in_category(&app.devices, DeviceCategory::Discovered);

    let (connected_h, known_h) = compute_section_heights(
        list_area.height,
        connected.len(),
        known.len(),
        discovered.len(),
    );

    let section_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(connected_h),
            Constraint::Length(known_h),
            Constraint::Min(3),
        ])
        .split(list_area);

    let selected_addr = app.selected_address.as_deref();

    render_section(
        f,
        section_chunks[0],
        format!(" Connessi ({}) ", connected.len()),
        "Nessun dispositivo connesso",
        &connected,
        selected_addr,
        &mut app.connected_state,
    );

    render_section(
        f,
        section_chunks[1],
        format!(" Conosciuti ({}) ", known.len()),
        "Nessun dispositivo conosciuto salvato",
        &known,
        selected_addr,
        &mut app.known_state,
    );

    let discovered_empty_label = if app.is_scanning {
        "Ricerca dispositivi in corso..."
    } else {
        "Ricerca spenta (premi 's' per avviare)"
    };

    render_section(
        f,
        section_chunks[2],
        format!(
            " Rilevati - Pronti per la connessione ({}) ",
            discovered.len()
        ),
        discovered_empty_label,
        &discovered,
        selected_addr,
        &mut app.discovered_state,
    );

    render_footer(f, main_chunks[2], app.is_scanning);
}

const SHOW_CODEC_DETAILS: bool = cfg!(not(target_os = "windows"));

fn render_audio_panel(
    f: &mut Frame,
    area: Rect,
    device: &Device,
    system_now_playing: Option<&NowPlaying>,
) {
    render_audio_panel_with_details(f, area, device, system_now_playing, SHOW_CODEC_DETAILS);
}

fn render_audio_panel_with_details(
    f: &mut Frame,
    area: Rect,
    device: &Device,
    system_now_playing: Option<&NowPlaying>,
    show_codec_details: bool,
) {
    let border_color = if device.connected {
        Color::Cyan
    } else {
        Color::DarkGray
    };

    let block = Block::default()
        .title(" ♪ Audio ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .padding(Padding::horizontal(1));

    let mut lines: Vec<Line> = Vec::new();

    // Nome dispositivo
    lines.push(Line::from(Span::styled(
        device.name.clone(),
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )));

    // Stato connessione
    let (conn_label, conn_color) = if device.connected {
        ("● Connesso", Color::Green)
    } else if device.is_busy() {
        ("◌ In corso...", Color::Yellow)
    } else {
        ("○ Non connesso", Color::DarkGray)
    };
    lines.push(Line::from(Span::styled(
        conn_label,
        Style::default().fg(conn_color),
    )));
    lines.push(Line::from(""));

    if device.connected {
        let audio = device.audio_info.as_ref();

        if show_codec_details {
            // Codec + sample rate
            let mut codec_spans = vec![Span::styled("Codec:   ", Style::default().fg(Color::Gray))];
            match audio.and_then(|a| a.codec.as_deref()) {
                Some(codec) => {
                    codec_spans.push(Span::styled(
                        codec.to_string(),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ));
                    if let Some(rate) = audio.and_then(|a| a.sample_rate_hz) {
                        codec_spans.push(Span::styled(
                            format!(" ({})", format_sample_rate(rate)),
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                }
                None => {
                    codec_spans.push(Span::styled("N/D", Style::default().fg(Color::DarkGray)));
                }
            }
            lines.push(Line::from(codec_spans));

            // Bitrate
            let bitrate_span = match audio.and_then(|a| a.bitrate.as_deref()) {
                Some(bitrate) => Span::styled(
                    bitrate.to_string(),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                None => Span::styled("N/D", Style::default().fg(Color::DarkGray)),
            };
            lines.push(Line::from(vec![
                Span::styled("Bitrate: ", Style::default().fg(Color::Gray)),
                bitrate_span,
            ]));

            // Profilo e stato trasporto (se presenti)
            if let Some(profile) = audio.and_then(|a| a.profile.as_deref()) {
                let mut profile_spans = vec![
                    Span::styled("Profilo: ", Style::default().fg(Color::Gray)),
                    Span::styled(profile.to_string(), Style::default().fg(Color::White)),
                ];
                if let Some(state) = audio.and_then(|a| a.transport_state.as_deref()) {
                    profile_spans.push(Span::styled(
                        format!(" ({})", state),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                lines.push(Line::from(profile_spans));
            }

            lines.push(Line::from(""));
        }

        lines.push(Line::from(Span::styled(
            "Canzone in riproduzione",
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "────────────────────────",
            Style::default().fg(Color::DarkGray),
        )));

        let active_track = audio
            .and_then(|a| a.now_playing.as_ref())
            .or(system_now_playing);

        if let Some(np) = active_track {
            let (status_text, status_color) = match np.status {
                PlaybackStatus::Playing => ("▶ In riproduzione", Color::Green),
                PlaybackStatus::Paused => ("⏸ In pausa", Color::Yellow),
                PlaybackStatus::Stopped => ("⏹ Fermo", Color::DarkGray),
            };
            let mut status_spans = vec![Span::styled(
                status_text,
                Style::default().fg(status_color),
            )];
            if let Some(player) = np.player.as_deref() {
                status_spans.push(Span::styled(
                    format!(" · {}", player),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            lines.push(Line::from(status_spans));
            lines.push(Line::from(""));

            lines.push(Line::from(Span::styled(
                np.title.clone(),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )));
            if let Some(artist) = np.artist.as_deref() {
                lines.push(Line::from(Span::styled(
                    artist.to_string(),
                    Style::default().fg(Color::Cyan),
                )));
            }
            if let Some(album) = np.album.as_deref() {
                lines.push(Line::from(Span::styled(
                    album.to_string(),
                    Style::default()
                        .fg(Color::Gray)
                        .add_modifier(Modifier::ITALIC),
                )));
            }
        } else {
            lines.push(Line::from(Span::styled(
                "Nessuna canzone in riproduzione",
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            )));
        }
    } else {
        if show_codec_details {
            lines.push(Line::from(vec![
                Span::styled("Codec:   ", Style::default().fg(Color::Gray)),
                Span::styled("N/D", Style::default().fg(Color::DarkGray)),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Bitrate: ", Style::default().fg(Color::Gray)),
                Span::styled("N/D", Style::default().fg(Color::DarkGray)),
            ]));
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            "Canzone in riproduzione",
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "────────────────────────",
            Style::default().fg(Color::DarkGray),
        )));
        let hint = if show_codec_details {
            "Connetti il dispositivo audio per vedere codec, bitrate e traccia attiva."
        } else {
            "Connetti il dispositivo audio per vedere la traccia attiva."
        };
        lines.push(Line::from(Span::styled(
            hint,
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
        )));
    }

    let panel = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    f.render_widget(panel, area);
}

fn format_sample_rate(hz: u32) -> String {
    if hz.is_multiple_of(1000) {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{:.1} kHz", f64::from(hz) / 1000.0)
    }
}

fn render_header(
    f: &mut Frame,
    area: Rect,
    is_scanning: bool,
    status_message: Option<&str>,
    connected_count: usize,
    known_count: usize,
    discovered_count: usize,
) {
    let scan_state = if is_scanning { "ON (Scanning...)" } else { "OFF" };
    let text = match status_message {
        Some(msg) => format!(" Ricerca: {} | {} ", scan_state, msg),
        None => format!(
            " Ricerca: {} | Connessi: {} | Conosciuti: {} | Rilevati: {} ",
            scan_state, connected_count, known_count, discovered_count
        ),
    };

    let header = Paragraph::new(text).block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Bluetooth Lister "),
    );
    f.render_widget(header, area);
}

fn render_footer(f: &mut Frame, area: Rect, is_scanning: bool) {
    let scan_action = if is_scanning {
        "Ferma ricerca"
    } else {
        "Avvia ricerca"
    };
    let footer = Paragraph::new(format!(
        " ↑/↓ (j/k): Muovi | Tab: Sezione | Invio/Spazio: Connetti | s: {} | r: Aggiorna | q: Esci",
        scan_action
    ))
    .block(Block::default().borders(Borders::ALL).title(" Controls "));
    f.render_widget(footer, area);
}

fn compute_section_heights(
    avail: u16,
    connected_count: usize,
    known_count: usize,
    discovered_count: usize,
) -> (u16, u16) {
    let max_connected = (avail / 3).max(3);
    let connected_h = (connected_count.max(1) as u16 + 2).min(max_connected);

    let remaining = avail.saturating_sub(connected_h);
    let max_known = if discovered_count == 0 {
        remaining.saturating_sub(3).max(3)
    } else {
        (remaining / 2).max(3)
    };
    let known_h = (known_count.max(1) as u16 + 2).min(max_known);

    (connected_h, known_h)
}

fn render_section(
    f: &mut Frame,
    area: Rect,
    title: String,
    empty_label: &str,
    devices: &[&Device],
    selected_address: Option<&str>,
    state: &mut ListState,
) {
    let local_selected =
        selected_address.and_then(|addr| devices.iter().position(|d| d.address == addr));

    let border_style = if local_selected.is_some() {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(border_style);

    if devices.is_empty() {
        state.select(None);
        let empty = Paragraph::new(format!(" {}", empty_label))
            .style(Style::default().fg(Color::DarkGray))
            .block(block);
        f.render_widget(empty, area);
        return;
    }

    state.select(local_selected);

    let items: Vec<ListItem> = devices.iter().map(|d| build_device_item(d)).collect();
    let list = List::new(items)
        .block(block)
        .highlight_style(
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▶ ");

    f.render_stateful_widget(list, area, state);
}

fn build_device_item(d: &Device) -> ListItem<'static> {
    let status_color = match d.status.as_str() {
        "Connected" => Color::Green,
        "Connecting..." | "Disconnecting..." => Color::Yellow,
        "Paired" | "Known" => Color::Cyan,
        "Error" | "Invalid Address" => Color::Red,
        _ => Color::LightBlue,
    };

    let mut spans = Vec::new();
    if d.is_audio {
        spans.push(Span::styled("♪ ", Style::default().fg(Color::Cyan)));
    }
    spans.push(Span::raw(format!("{} ", d.name)));
    spans.push(Span::styled(
        format!("[{}]", d.status),
        Style::default().fg(status_color),
    ));
    spans.push(Span::styled(
        format!(" - {}", d.address),
        Style::default().fg(Color::Gray),
    ));

    if let Some(rssi) = d.rssi {
        spans.push(Span::styled(
            format!(" ({} dBm)", rssi),
            Style::default().fg(Color::Gray),
        ));
    }

    ListItem::new(Line::from(spans))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AudioInfo, Device, NowPlaying, PlaybackStatus};
    use ratatui::backend::TestBackend;

    fn render_to_string(app: &mut App) -> String {
        let backend = TestBackend::new(100, 28);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf.get(x, y).symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_audio_panel_for_selected_audio_device() {
        let mut app = App::new();
        app.devices.push(Device {
            name: "Sony WH-1000XM4".to_string(),
            address: "00:11:22:33:44:55".to_string(),
            connected: true,
            paired: true,
            trusted: true,
            rssi: Some(-50),
            status: "Connected".to_string(),
            is_audio: true,
            audio_info: Some(AudioInfo {
                codec: Some("LDAC".to_string()),
                bitrate: Some("990 kbps (HQ)".to_string()),
                sample_rate_hz: Some(96_000),
                profile: Some("A2DP Sink".to_string()),
                transport_state: Some("Attivo".to_string()),
                now_playing: None,
            }),
        });
        app.selected_address = Some("00:11:22:33:44:55".to_string());
        app.now_playing = Some(NowPlaying {
            title: "Bohemian Rhapsody".to_string(),
            artist: Some("Queen".to_string()),
            album: Some("A Night at the Opera".to_string()),
            status: PlaybackStatus::Playing,
            player: Some("Spotify".to_string()),
        });

        let rendered = render_to_string(&mut app);
        assert!(rendered.contains("♪ Audio"));
        assert!(rendered.contains("LDAC"));
        assert!(rendered.contains("990 kbps (HQ)"));
        assert!(rendered.contains("Bohemian Rhapsody"));
        assert!(rendered.contains("Queen"));
    }

    #[test]
    fn hides_audio_panel_for_non_audio_device() {
        let mut app = App::new();
        app.devices.push(Device {
            name: "MX Master 3S".to_string(),
            address: "22:33:44:55:66:77".to_string(),
            connected: true,
            paired: true,
            trusted: true,
            rssi: None,
            status: "Connected".to_string(),
            is_audio: false,
            audio_info: None,
        });
        app.selected_address = Some("22:33:44:55:66:77".to_string());

        let rendered = render_to_string(&mut app);
        assert!(!rendered.contains("♪ Audio"));
    }

    #[test]
    fn windows_audio_panel_omits_codec_and_bitrate_but_keeps_track() {
        let device = Device {
            name: "Sony WH-1000XM4".to_string(),
            address: "00:11:22:33:44:55".to_string(),
            connected: true,
            paired: true,
            trusted: true,
            rssi: None,
            status: "Connected".to_string(),
            is_audio: true,
            audio_info: Some(AudioInfo {
                codec: Some("LDAC".to_string()),
                bitrate: Some("990 kbps (HQ)".to_string()),
                sample_rate_hz: Some(96_000),
                profile: Some("A2DP Sink".to_string()),
                transport_state: Some("Attivo".to_string()),
                now_playing: None,
            }),
        };
        let np = NowPlaying {
            title: "Bohemian Rhapsody".to_string(),
            artist: Some("Queen".to_string()),
            album: Some("A Night at the Opera".to_string()),
            status: PlaybackStatus::Playing,
            player: Some("Spotify".to_string()),
        };

        let backend = TestBackend::new(40, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| render_audio_panel_with_details(f, f.size(), &device, Some(&np), false))
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf.get(x, y).symbol());
            }
            out.push('\n');
        }

        assert!(out.contains("♪ Audio"));
        assert!(out.contains("Bohemian Rhapsody"));
        assert!(out.contains("Queen"));
        assert!(out.contains("Spotify"));
        assert!(!out.contains("Codec:"));
        assert!(!out.contains("Bitrate:"));
        assert!(!out.contains("LDAC"));
        assert!(!out.contains("990 kbps"));
    }
}

use ratatui::{
    prelude::*,
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph},
};

use crate::{
    app::App,
    model::{Device, DeviceCategory, devices_in_category},
};

pub fn render(f: &mut Frame, app: &mut App) {
    let main_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Header / Stato
            Constraint::Min(9),    // Sezioni dispositivi
            Constraint::Length(3), // Footer controlli
        ])
        .split(f.size());

    let connected = devices_in_category(&app.devices, DeviceCategory::Connected);
    let known = devices_in_category(&app.devices, DeviceCategory::Known);
    let discovered = devices_in_category(&app.devices, DeviceCategory::Discovered);

    render_header(
        f,
        main_chunks[0],
        app.is_scanning,
        app.status_message.as_deref(),
        connected.len(),
        known.len(),
        discovered.len(),
    );

    let (connected_h, known_h) = compute_section_heights(
        main_chunks[1].height,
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
        .split(main_chunks[1]);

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

    render_section(
        f,
        section_chunks[2],
        format!(" Rilevati - Pronti per la connessione ({}) ", discovered.len()),
        "Ricerca dispositivi in corso...",
        &discovered,
        selected_addr,
        &mut app.discovered_state,
    );

    render_footer(f, main_chunks[2]);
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
    let scan_state = if is_scanning { "Scanning..." } else { "Idle" };
    let text = match status_message {
        Some(msg) => format!(" Stato: {} | {} ", scan_state, msg),
        None => format!(
            " Stato: {} | Connessi: {} | Conosciuti: {} | Rilevati: {} ",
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

fn render_footer(f: &mut Frame, area: Rect) {
    let footer = Paragraph::new(
        " ↑/↓ (j/k): Muovi | Tab: Sezione | Invio/Spazio: Connetti/Disconnetti | r: Aggiorna | q: Esci",
    )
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

    let mut spans = vec![
        Span::raw(format!("{} ", d.name)),
        Span::styled(format!("[{}]", d.status), Style::default().fg(status_color)),
        Span::styled(
            format!(" - {}", d.address),
            Style::default().fg(Color::Gray),
        ),
    ];

    if let Some(rssi) = d.rssi {
        spans.push(Span::styled(
            format!(" ({} dBm)", rssi),
            Style::default().fg(Color::Gray),
        ));
    }

    ListItem::new(Line::from(spans))
}

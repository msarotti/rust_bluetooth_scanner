mod app;
mod bluetooth;
mod model;
mod ui;

use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::prelude::*;
use std::{io, time::Duration};
use tokio::sync::mpsc;

use crate::{
    app::App,
    model::{BluetoothCommand, DeviceUpdate},
};

type TuiTerminal = Terminal<CrosstermBackend<io::Stdout>>;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = setup_terminal()?;

    let (tx, rx) = mpsc::channel(100);
    let (cmd_tx, cmd_rx) = mpsc::channel(100);

    bluetooth::spawn_tasks(tx, cmd_rx);

    let app_result = run_app(&mut terminal, rx, cmd_tx).await;
    restore_terminal(&mut terminal)?;

    app_result?;
    Ok(())
}

fn setup_terminal() -> io::Result<TuiTerminal> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    Terminal::new(CrosstermBackend::new(stdout))
}

fn restore_terminal(terminal: &mut TuiTerminal) -> io::Result<()> {
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()
}

async fn run_app(
    terminal: &mut TuiTerminal,
    mut rx: mpsc::Receiver<DeviceUpdate>,
    cmd_tx: mpsc::Sender<BluetoothCommand>,
) -> io::Result<()> {
    let mut app = App::new();

    loop {
        while let Ok(msg) = rx.try_recv() {
            app.update(msg);
        }

        terminal.draw(|f| ui::render(f, &mut app))?;

        if event::poll(Duration::from_millis(50))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
            && handle_key_event(key, &mut app, &cmd_tx).await
        {
            break;
        }
    }

    Ok(())
}

async fn handle_key_event(
    key: KeyEvent,
    app: &mut App,
    cmd_tx: &mpsc::Sender<BluetoothCommand>,
) -> bool {
    match key.code {
        KeyCode::Char('q') | KeyCode::Esc => return true,
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return true,
        KeyCode::Up | KeyCode::Char('k') => app.select_previous(),
        KeyCode::Down | KeyCode::Char('j') => app.select_next(),
        KeyCode::Tab => app.select_next_section(),
        KeyCode::Char('s') => {
            let _ = cmd_tx.send(BluetoothCommand::ToggleScan).await;
        }
        KeyCode::Char('r') => {
            let _ = cmd_tx.send(BluetoothCommand::Refresh).await;
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            if let Some(device) = app.selected_device()
                && !device.is_busy()
            {
                let _ = cmd_tx
                    .send(BluetoothCommand::ToggleConnect(device.address.clone()))
                    .await;
            }
        }
        _ => {}
    }
    false
}

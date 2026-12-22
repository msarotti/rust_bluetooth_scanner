# AGENTS.md — Direttive operative e architettura di `bluetooth_lister`

Questo file definisce il contesto del progetto, le regole operative per lavorare in Rust secondo le best practices e le convenzioni da rispettare per ogni modifica (da parte di agenti AI o sviluppatori).

---

## 1. Resoconto dell'applicativo

`bluetooth_lister` è un'applicazione **TUI (Terminal User Interface)** scritta in **Rust (Edition 2024)** per gestire dispositivi Bluetooth su **Linux** (BlueZ/`bluer`, D-Bus, PipeWire, MPRIS) e **Windows** (Win32 Bluetooth API + WinRT SMTC).

### Funzionalità principali
- **Visualizzazione strutturata dei dispositivi** suddivisi in tre sezioni ordinate:
  1. **Connessi** (`DeviceCategory::Connected`)
  2. **Conosciuti** (`DeviceCategory::Known`: paired o trusted)
  3. **Rilevati** (`DeviceCategory::Discovered`: trovati tramite scansione)
- **Connessione e disconnessione rapida** (`Invio` o `Spazio`) asincrona e non bloccante, con stati intermedi (`Connecting...`, `Disconnecting...`, `Error`).
- **Scansione Bluetooth on-demand** (`s`): disattivata di default all'avvio per evitare overhead radio; mostra sempre i dispositivi già connessi/conosciuti e avvia/ferma in modo pulito la discovery BlueZ su richiesta.
- **Aggiornamento manuale e sincronizzazione periodica** (`r` per refresh immediato; sync automatico dei dispositivi noti ogni 5 secondi).
- **Rilevamento automatico dei dispositivi audio** (via icona BlueZ `audio-*`, Class of Device, GAP Appearance e UUID A2DP/HFP/HSP/AVRCP/LE Audio) contrassegnati con `♪`.
- **Pannello laterale sinistro `♪ Audio`** (visibile dinamicamente quando il dispositivo selezionato è un dispositivo audio):
  - **Su Linux**:
    - **Codec negoziato** (LDAC, AAC, SBC, SBC-XQ, aptX, aptX HD, aptX LL, aptX Adaptive, LC3, LHDC, Opus, mSBC, CVSD) + frequenza di campionamento (kHz).
    - **Bitrate** calcolato dai byte di configurazione BlueZ `org.bluez.MediaTransport1` e/o integrato via PipeWire (`pw-dump`, incluse qualità LDAC HQ/SQ/MQ/adattivo).
    - **Profilo e stato trasporto** (`A2DP Sink`, `HFP/HSP`, `LE Audio (BAP)`, `Attivo`/`In attesa`).
    - **Canzone in riproduzione** (stato ▶/⏸/⏹, player, titolo, artista, album) tramite BlueZ `org.bluez.MediaPlayer1` (System D-Bus) e MPRIS `org.mpris.MediaPlayer2.*` (Session D-Bus).
  - **Su Windows**:
    - Mostra nome dispositivo, stato connessione e **canzone in riproduzione** tramite **SMTC** (`GlobalSystemMediaTransportControlsSessionManager`), omettendo codec e bitrate (non esposti dalle API standard di Windows).
- **Modalità Mock** (`MOCK_MODE` in `src/bluetooth/mod.rs`): permette di testare la TUI e il pannello audio senza hardware Bluetooth.

---

## 2. Mappa del progetto

```text
rust_bluetooth_scanner/
├── Cargo.toml                  # Dipendenze e configurazione crate (edition 2024)
├── AGENTS.md                   # Questo documento (direttive per agenti e team)
├── MANUALE_SVILUPPATORE.md     # Guida approfondita all'architettura per Junior Rust
└── src/
    ├── main.rs                 # Bootstrap terminale, event loop TUI e gestione input
    ├── model.rs                # Tipi di dominio, comandi (BluetoothCommand) ed eventi (DeviceUpdate)
    ├── app.rs                  # Stato applicativo (App), navigazione e riduzione eventi
    ├── ui.rs                   # Rendering Ratatui (header, pannello audio sinistro, liste, footer)
    └── bluetooth/
        ├── mod.rs              # Dispatch multipiattaforma (#[cfg]), switch MOCK_MODE
        ├── mock.rs             # Simulazione cross-platform di dispositivi, scansione e audio
        ├── linux/              # Backend Linux (#[cfg(target_os = "linux")])
        │   ├── mod.rs          # Orchestratore Linux e gestione comandi
        │   ├── discovery.rs    # Adapter BlueZ, discovery on-demand, classificazione audio
        │   ├── connection.rs   # Toggle connessione/disconnessione BlueZ
        │   └── audio.rs        # Telemetria audio (BlueZ D-Bus, PipeWire pw-dump, MPRIS)
        └── windows/            # Backend Windows (#[cfg(target_os = "windows")])
            ├── mod.rs          # Orchestratore Windows, sync periodico e inquiry on-demand
            ├── devices.rs      # Win32 Bluetooth + WinRT (lista, scan, connect/disconnect, audio CoD/UUID)
            └── media.rs        # Canzone in riproduzione via Windows SMTC (WinRT)
```

---

## 3. Ambiente e comandi operativi

### Prerequisiti di sistema (Linux / Ubuntu)
- Toolchain Rust recente con supporto a **Edition 2024** (`rustc`, `cargo`, `clippy`, `rustfmt`).
- Librerie di sviluppo D-Bus per `libdbus-sys`:
  ```bash
  sudo apt update && sudo apt install libdbus-1-dev pkg-config
  ```
- Servizi runtime Linux: **BlueZ** (`bluetoothd`), **D-Bus** (system + session), opzionalmente **PipeWire** (`pw-dump`) e player **MPRIS**.

### Comandi standard
```bash
cargo check                                    # Controllo rapido compilazione
cargo run                                      # Avvia la TUI
cargo test                                     # Esegue tutti gli unit test (funziona anche senza hardware BT)
cargo clippy --all-targets -- -D warnings      # Lint rigoroso (zero warning ammessi)
cargo fmt --check                              # Verifica formattazione rustfmt
```

*(In ambienti offline usare il flag `--offline`.)*

---

## 4. Direttive operative Rust e Best Practices

### 4.1 Architettura e concorrenza
1. **Separazione netta dei livelli**:
   - `ui.rs` è **solo rendering**: non deve mai fare I/O, chiamate D-Bus o mutare dati di dominio (eccetto `ListState` di Ratatui).
   - `app.rs` gestisce **solo stato in memoria** e transizioni deterministiche tramite `App::update(DeviceUpdate)`.
   - `bluetooth/*` incapsula **tutto l'I/O asincrono** e comunica con la TUI esclusivamente tramite canali `tokio::sync::mpsc` (`BluetoothCommand` in ingresso, `DeviceUpdate` in uscita).
2. **Mai bloccare l'event loop TUI o i worker Tokio**:
   - Il loop in `main.rs` deve drenare i messaggi con `rx.try_recv()` e mantenere un polling input breve (~50 ms).
   - Le operazioni bloccanti (es. `dbus::blocking::Connection`) **devono** girare dentro `tokio::task::spawn_blocking`.
   - Ogni comando esterno (es. `pw-dump`) e ogni chiamata D-Bus **deve** avere un timeout esplicito (`DBUS_TIMEOUT`, `tokio::time::timeout`).
3. **Gestione pulita del ciclo di vita dei task**:
   - Controllare `tx.is_closed()` nei loop periodici in background per terminare in modo ordinato alla chiusura dell'app.
   - Usare canali `oneshot` + `tokio::select!` per interrompere stream persistenti (es. `adapter.discover_devices()`), sfruttando il `Drop` per rilasciare la sessione BlueZ.
   - Mantenere sempre vivo il `bluer::Session` per tutta la durata del backend (`run_real`), senza spostarlo in task temporanei.
4. **Ripristino garantito del terminale**:
   - `restore_terminal` in `main.rs` deve sempre essere eseguito prima di propagare `app_result?` (e se si aggiungono panic hook, assicurarsi di disabilitare raw mode e uscire dall'alternate screen).

### 4.2 Qualità del codice Rust (Edition 2024)
1. **Niente `.unwrap()` o `.expect()` nel codice di produzione** (`src/` fuori da `#[cfg(test)]`): gestire sempre `Option`/`Result` con `match`, `if let`, `let ... else`, `?` o fallback espliciti e inviare eventuali errori utente tramite `DeviceUpdate::SystemMessage`.
2. **Sfruttare gli idiomi di Rust 2024 e Clippy**:
   - Preferire `let-chains` (`if let Some(x) = ... && condition`), `is_some_and` / `is_none_or`, `is_multiple_of`, `div_ceil`.
   - Evitare `clone()` superflui: passare `&str` / `&[T]` in lettura e usare `Arc::clone(&x)` (più esplicito di `x.clone()`) per i puntatori condivisi.
   - Evitare variabili `mut` non necessarie e mantenere le funzioni corte, coese e con responsabilità singola.
3. **Funzioni pure per logica di parsing e business**:
   - Estrarre la logica di classificazione/decodifica (es. `is_audio_device`, `decode_bluez_codec`, `parse_pipewire_dump`, `merge_audio_sources`) in funzioni pure indipendenti da D-Bus/OS così da poterle testare in isolamento.
4. **Gestione D-Bus sicura**:
   - Quando si naviga `dbus::arg::RefArg` in `PropMap`, fare sempre l'unwrap ricorsivo dei `Variant` (`unwrap_variant`) prima di chiamare `as_iter()`, evitando assunzioni fragili sui tipi annidati.
5. **Dipendenze minimali**:
   - Non aggiungere nuovi crate in `Cargo.toml` senza una reale necessità; verificare prima se la funzionalità è già coperta da `std`, `tokio`, `bluer`, `dbus`, `serde_json` o `ratatui`.

### 4.3 Convenzioni UI e progetto
- **Lingua dell'interfaccia**: i testi visibili all'utente (titoli pannelli, footer, messaggi di stato) sono in **italiano**, coerenti con il resto della TUI.
- **Stati dispositivo**: mantenere coerenti le stringhe di stato (`Connected`, `Connecting...`, `Disconnecting...`, `Paired`, `Known`, `Ready`, `Error`) usate nei colori e nei controlli `is_busy()`.
- **Modalità Mock sempre allineata**: ogni modifica a `Device`, `BluetoothCommand` o `DeviceUpdate` deve aggiornare anche `src/bluetooth/mock.rs` (lasciando `MOCK_MODE = false` nei commit).
- **Target OS**: il progetto supporta **Linux** (`src/bluetooth/linux/`) e **Windows** (`src/bluetooth/windows/`) tramite moduli condizionali `#[cfg(target_os = "...")]` dietro l'interfaccia comune `bluetooth::spawn_tasks`. Ogni modifica condivisa va verificata su entrambi i target (`cargo clippy --all-targets -- -D warnings` e `cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings`).

---

## 5. Testing e Checklist prima di concludere una modifica

Ogni modifica sostanziale deve includere test mirati:
- **Logica/parsing**: unit test nel modulo interessato (`#[cfg(test)] mod tests`).
- **Rendering TUI**: test con `ratatui::backend::TestBackend` in `src/ui.rs` per verificare layout e presenza/assenza di pannelli.

### Definition of Done (obbligatoria prima di consegnare)
1. `cargo test` → tutti i test passano senza errori.
2. `cargo clippy --all-targets -- -D warnings` → **0 warning**.
3. `MOCK_MODE` verificato a `false` in `src/bluetooth/mod.rs` (salvo esplicita richiesta diversa).
4. Nessun file temporaneo o artefatto di debug lasciato nel repository.

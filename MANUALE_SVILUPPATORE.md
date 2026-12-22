# Manuale dello Sviluppatore — `bluetooth_lister` (Guida per Junior Rust)

Benvenuto! Questa guida spiega **come funziona `bluetooth_lister`**, **perché sono state prese certe decisioni architetturali in Rust** e **come modificare o estendere il progetto in autonomia** passo dopo passo.

---

## Indice
1. [Cosa fa il programma e come avviarlo](#1-cosa-fa-il-programma-e-come-avviarlo)
2. [Architettura generale: il flusso dei dati](#2-architettura-generale-il-flusso-dei-dati)
3. [Tour guidato di ogni file](#3-tour-guidato-di-ogni-file)
4. [Le scelte architetturali spiegate ("il perché")](#4-le-scelte-architetturali-spiegate-il-perché)
5. [Concetti chiave di Rust usati nel progetto](#5-concetti-chiave-di-rust-usati-nel-progetto)
6. [Come proseguire in autonomia: ricette pratiche](#6-come-proseguire-in-autonomia-ricette-pratiche)
7. [Idee per esercitarti ed evolvere il progetto](#7-idee-per-esercitarti-ed-evolvere-il-progetto)

---

## 1. Cosa fa il programma e come avviarlo

`bluetooth_lister` è un'app da terminale (TUI) per **Linux** e **Windows** che ti permette di:
- vedere i dispositivi Bluetooth **Connessi**, **Conosciuti** (già accoppiati/salvati) e **Rilevati**;
- connettere o disconnettere un dispositivo con `Invio` o `Spazio`;
- accendere/spegnere la ricerca di nuovi dispositivi con `s` (spenta di default per non tenere la radio sempre in scansione);
- visualizzare un pannello laterale sinistro **`♪ Audio`** quando selezioni cuffie o casse Bluetooth:
  - su **Linux**: **codec** (LDAC, AAC, SBC, SBC-XQ, aptX HD, LC3…), **bitrate**, **frequenza**, **profilo** e **canzone in riproduzione**;
  - su **Windows**: stato del dispositivo e **canzone in riproduzione** (via Windows SMTC; codec e bitrate sono omessi perché Windows non li espone tramite API standard).

### Prerequisiti su Ubuntu/Debian
Il crate `bluer` comunica con il demone Bluetooth di Linux (**BlueZ**) attraverso **D-Bus**, quindi in fase di compilazione servono gli header di sviluppo di `libdbus`:

```bash
sudo apt update && sudo apt install libdbus-1-dev pkg-config
```

### Comandi quotidiani di Cargo
```bash
cargo check                                    # Controlla tipi ed errori senza generare l'eseguibile finale (velocissimo)
cargo run                                      # Compila e avvia la TUI
cargo test                                     # Esegue tutti i test automatici
cargo clippy --all-targets -- -D warnings      # Analizzatore statico: trova bug sottili e codice non idiomatico
cargo fmt                                      # Formatta automaticamente tutto il codice
```

> **Trucco utile per sviluppare senza cuffie/Bluetooth a portata di mano:**
> In `src/bluetooth/mod.rs` puoi cambiare temporaneamente `const MOCK_MODE: bool = true;` per provare tutta la TUI con dispositivi finti (Sony WH-1000XM4 con LDAC 990 kbps, MX Master 3S non audio, AirPods Pro, scansione simulata, ecc.). Ricorda solo di rimetterlo a `false` prima di fare commit!

---

## 2. Architettura generale: il flusso dei dati

Quando si scrive un'app con interfaccia utente (GUI o TUI) e operazioni lente/asincrone (rete, Bluetooth, D-Bus), l'errore più comune è chiamare direttamente il Bluetooth dentro il codice che disegna lo schermo. Se lo facessi, la TUI si bloccherebbe (freeze) per secondi interi mentre aspetti una connessione!

Per evitarlo, questo progetto usa un'architettura **event-driven a passaggio di messaggi** (simile a *The Elm Architecture* / modello ad attori) basata su due canali asincroni `tokio::sync::mpsc`:

```text
                        BluetoothCommand (cmd_tx -> cmd_rx)
         ┌─────────────────────────────────────────────────────────────────┐
         │    ToggleConnect(mac), ToggleScan, Refresh                      │
         │                                                                 ▼
┌────────────────────┐                                        ┌────────────────────────┐
│  TUI / Event Loop  │                                        │   Backend Bluetooth    │
│  (src/main.rs)     │                                        │   (src/bluetooth/*)    │
│                    │                                        │                        │
│  - Legge tastiera  │                                        │  - BlueZ (bluer)       │
│  - Aggiorna App    │                                        │  - D-Bus (MediaTransp) │
│  - Disegna ui.rs   │                                        │  - PipeWire (pw-dump)  │
└────────────────────┘                                        │  - MPRIS (canzone)     │
         ▲                                                    └────────────────────────┘
         │    DeviceUpsert, DeviceRemoved, StatusUpdate,                   │
         │    AudioTelemetry, ScanStateChanged, SystemMessage              │
         └─────────────────────────────────────────────────────────────────┘
                           DeviceUpdate (tx -> rx)
```

### Perché questo schema è potentissimo?
1. **La UI non si blocca mai**: quando premi `Invio` per connettere un dispositivo, `main.rs` spedisce un `BluetoothCommand::ToggleConnect` nel canale e torna subito a disegnare lo schermo.
2. **Nessun `Mutex` condiviso sullo stato UI**: solo `main.rs` possiede `App` (`let mut app = App::new()`). Il backend non tocca mai `App` direttamente, ma invia messaggi `DeviceUpdate`. Questo elimina alla radice deadlock e race condition.
3. **Facile sostituire il backend**: `main.rs`, `app.rs` e `ui.rs` non sanno nemmeno se dietro c'è BlueZ reale o `mock.rs`!

---

## 3. Tour guidato di ogni file

### `src/model.rs` — Il vocabolario condiviso
Contiene esclusivamente strutture dati ed `enum`, senza logica di I/O:
- **`Device`**: rappresenta un dispositivo Bluetooth (nome, indirizzo MAC, `connected`, `paired`, `trusted`, `rssi`, `status`, `is_audio`, `audio_info`).
- **`DeviceCategory`**: `Connected`, `Known`, `Discovered` (calcolata dinamicamente da `Device::category()`).
- **`AudioInfo` e `NowPlaying`**: codec, bitrate, sample rate, profilo, stato del trasporto e metadati della traccia in riproduzione (`title`, `artist`, `album`, `PlaybackStatus`, `player`).
- **`DeviceUpdate`**: tutti i possibili eventi che il backend può inviare alla UI.
- **`BluetoothCommand`**: tutti i possibili comandi che la UI può inviare al backend.

### `src/main.rs` — Il direttore d'orchestra
1. Configura il terminale in **raw mode** e **alternate screen** (`setup_terminal`) così la TUI disegna a schermo intero e all'uscita lascia intatto il terminale precedente.
2. Crea i due canali `mpsc` (`(tx, rx)` per gli aggiornamenti, `(cmd_tx, cmd_rx)` per i comandi).
3. Avvia i task del backend chiamando `bluetooth::spawn_tasks(tx, cmd_rx)`.
4. Esegue `run_app`: un ciclo che a ogni iterazione:
   - drena tutti gli aggiornamenti arrivati con `while let Ok(msg) = rx.try_recv() { app.update(msg); }`;
   - ridisegna lo schermo con `terminal.draw(|f| ui::render(f, &mut app))`;
   - aspetta fino a 50 ms un evento da tastiera (`event::poll`) e lo traduce in azioni su `app` o comandi su `cmd_tx`.
5. Al termine (anche in caso di errore in `run_app`) chiama **sempre** `restore_terminal` prima di ritornare `app_result?`.

### `src/app.rs` — Lo stato della TUI
Contiene la struct `App` e tutta la logica di gestione dello stato:
- Tiene l'elenco dei dispositivi (`devices: Vec<Device>`), l'indirizzo selezionato (`selected_address: Option<String>`), lo stato di scroll delle 3 liste Ratatui, `is_scanning`, `status_message` e `now_playing` (MPRIS di sistema).
- **`select_previous` / `select_next` / `select_next_section`**: muovono la selezione in modo coerente usando l'indirizzo MAC come chiave stabile (così se un dispositivo si sposta da *Conosciuti* a *Connessi*, la selezione non "salta" su un indice sbagliato!).
- **`update(msg: DeviceUpdate)`**: applica ogni messaggio in modo deterministico:
  - `upsert_device` fonde i nuovi dati con quelli esistenti evitando di sovrascrivere un nome valido con `"Unknown"` o di cancellare uno stato `Connecting...` mentre una connessione è in corso (`is_busy()`).
  - `AudioTelemetry` aggiorna `now_playing` di sistema e associa `AudioInfo` a ciascun dispositivo connesso (impostando anche `is_audio = true` se PipeWire/BlueZ segnala un trasporto audio attivo per quel MAC).

### `src/ui.rs` — Il disegno con Ratatui
Usa il modello **immediate-mode** di `ratatui`: a ogni frame (`render(f, app)`) ricalcola il layout in base alle dimensioni correnti del terminale (`f.size()`).
- Divide lo schermo verticalmente in **Header** (3 righe), **Corpo centrale** (`Min(9)`) e **Footer** (3 righe).
- Nel corpo centrale controlla `app.selected_device().filter(|d| d.is_audio)`:
  - se è `Some(audio_dev)`, divide orizzontalmente il corpo centrale in **Pannello `♪ Audio` a sinistra** + **3 sezioni dispositivi a destra**;
  - altrimenti le 3 sezioni occupano il 100% della larghezza.
- In fondo al file contiene test automatici che usano `ratatui::backend::TestBackend` (un terminale virtuale in memoria) per verificare che il pannello audio appaia per i dispositivi audio e sparisca per quelli non audio.

### `src/bluetooth/mod.rs` — Il dispatcher multipiattaforma
- Decide se lanciare `mock::run` oppure il backend nativo tramite compilazione condizionale (`#[cfg(target_os = "linux")]` → `linux::run_real`, `#[cfg(target_os = "windows")]` → `windows::run_real`).
- In `src/bluetooth/linux/mod.rs` (`run_real` Linux):
  1. Inizializza sessione e adattatore BlueZ (`discovery::init_adapter`). Nota `let (_session, adapter)`: il `_session` resta in vita per tutta la funzione, mantenendo aperta la connessione D-Bus di `bluer`.
  2. Carica subito i dispositivi noti (`emit_known_devices`), avvia il sync periodico (ogni 5 s) e il monitor audio (ogni 2 s).
  3. **Non avvia la scansione** finché l'utente non invia `BluetoothCommand::ToggleScan`.
  4. Gestisce `ToggleScan` con un `Option<oneshot::Sender<()>>`: se c'è una scansione attiva invia il segnale di stop, altrimenti ne avvia una nuova.
  5. Gestisce `ToggleConnect` lanciando un `tokio::spawn` dedicato così puoi anche interagire con la UI mentre BlueZ negozia la connessione.

### `src/bluetooth/windows/*` — Il backend nativo Windows
- **`windows/mod.rs`**: orchestra il backend Windows con lo stesso protocollo (`BluetoothCommand` / `DeviceUpdate`), caricando subito i dispositivi noti/connessi, sincronizzandoli ogni 5 s (rilevando anche eventuali dispositivi rimossi) e avviando/fermando la scansione inquiry solo quando l'utente preme `s`.
- **`windows/devices.rs`**: usa le Win32 Bluetooth API (`BluetoothFindFirstRadio`, `BluetoothFindFirstDevice`/`Next`, `BluetoothEnumerateInstalledServices`, `BluetoothSetServiceState`, `IOCTL_BTH_DISCONNECT_DEVICE`) e WinRT `BluetoothDevice` dentro `spawn_blocking`, con guardie RAII (`RadioHandle`, `DeviceFindGuard`, `ComGuard`) per non perdere mai handle o inizializzazioni COM.
- **`windows/media.rs`**: interroga **SMTC** (`GlobalSystemMediaTransportControlsSessionManager`) ogni 2 s per recuperare titolo, artista, album, stato (`Playing`/`Paused`/`Stopped`) e nome app (Spotify, Chrome, Edge, Firefox, VLC…) della traccia in riproduzione.

### `src/bluetooth/discovery.rs` — Scansione e classificazione dispositivi
- Legge i metadati di ciascun dispositivo da `bluer::Device` (`name`, `alias`, `is_connected`, `is_paired`, `is_trusted`, `rssi`, `icon`, `class`, `appearance`, `uuids`).
- **`is_audio_device(...)`**: funzione pura che combina 4 segnali Bluetooth standard per capire se il dispositivo è audio:
  1. Icona BlueZ che inizia con `"audio-"` (`audio-headphones`, `audio-headset`, `audio-speakers`, …).
  2. **Class of Device** (`cod`): Major Device Class `0x04` (Audio/Video) oppure bit 21 del Major Service Class (Audio).
  3. **GAP Appearance**: categorie Audio Sink (`0x21`), Audio Source (`0x22`), Hearing Aid (`0x24`).
  4. **Service UUID**: profili classici A2DP (`0x110A`, `0x110B`, `0x110D`), HSP/HFP (`0x1108`, `0x111E`), AVRCP (`0x110E`) e **LE Audio** (`0x184E`, `0x184F`, `0x1850`, `0x1853`, `0x1855`).
- **`spawn_discovery`**: ascolta lo stream `adapter.discover_devices()` dentro un `tokio::select!` insieme al canale `stop_rx`. Appena arriva lo stop, esce dal loop, fa `drop` dello stream e `bluer` comunica automaticamente `StopDiscovery` a BlueZ!

### `src/bluetooth/connection.rs` — Connessione e disconnessione
Isola la logica di `connect` e `disconnect`: prima manda subito `Connecting...`/`Disconnecting...` (feedback immediato nella UI), poi invoca `device.connect().await` / `device.disconnect().await`, e infine invia il nuovo stato reale o un messaggio di errore leggibile.

### `src/bluetooth/audio.rs` — Telemetria audio (BlueZ + PipeWire + MPRIS)
È il modulo più ricco di dettagli di sistema Linux. Ogni 2 secondi esegue in parallelo (`tokio::join!`) tre interrogazioni:
1. **BlueZ System D-Bus (`query_bluez_audio`)**: chiama `ObjectManager::get_managed_objects()` su `org.bluez` per leggere:
   - `org.bluez.MediaTransport1`: `Codec` (u8), `Configuration` (`Vec<u8>`), `UUID`, `State`. Decodifica i byte secondo le specifiche A2DP/BAP per ricavare nome codec, frequenza e **bitrate reale** (formula A2DP per SBC/SBC-XQ, 23-bit max bitrate per AAC, rapporti 4:1 per aptX e aptX HD, campi LTV per LC3).
   - `org.bluez.MediaPlayer1`: eventuale traccia esposta direttamente dal dispositivo Bluetooth (es. quando lo smartphone trasmette audio verso il PC).
2. **PipeWire (`query_pipewire_audio`)**: esegue `pw-dump` con timeout di 1.2 s e fa il parsing JSON (`serde_json`) cercando dispositivi/nodi con `api.bluez5.address`. Integra i dati che BlueZ da solo non espone, come il nome esplicito `sbc_xq`, i codec HFP (`msbc`/`cvsd`) e soprattutto la qualità LDAC (`bluez5.a2dp.ldac.quality`: `hq` = 990/909 kbps, `sq` = 660/606 kbps, `mq` = 330/303 kbps, `auto` = adattivo).
3. **MPRIS Session D-Bus (`query_mpris_now_playing`)**: elenca tutti i servizi `org.mpris.MediaPlayer2.*` attivi nella sessione utente (Spotify, Firefox, Chromium, VLC, Rhythmbox…), legge `PlaybackStatus` e `Metadata` (`xesam:title`, `xesam:artist`, `xesam:album`) e sceglie il player più rilevante dando priorità a chi è in stato `Playing`.

---

## 4. Le scelte architetturali spiegate ("il perché")

### 1. Perché combinare BlueZ D-Bus + PipeWire invece di usare solo uno dei due?
- **BlueZ `MediaTransport1`** ha i byte grezzi di configurazione A2DP: permette di calcolare il bitrate **esatto** di SBC (dal `bitpool`), AAC (dai 23 bit di picco) e aptX/aptX HD, e funziona anche su sistemi non PipeWire. Però **non** contiene la qualità LDAC corrente (che è gestita dall'encoder lato audio server) né i trasporti HFP (`mSBC`/`CVSD`).
- **PipeWire (`pw-dump`)** sa esattamente se stai usando `sbc_xq`, `msbc`, `cvsd` o LDAC `hq/sq/mq/auto`, ma non espone sempre il bitpool grezzo SBC o il bitrate AAC negoziato.
- Unendoli in `merge_audio_sources` si ottiene il dato più preciso disponibile in ogni scenario, con degradazione elegante se `pw-dump` non è presente.

### 2. Perché `tokio::task::spawn_blocking` per le chiamate D-Bus in `audio.rs`?
Tokio gestisce molti task concorrenti su pochi thread worker. Se dentro una funzione `async` esegui una chiamata sincrona/bloccante (`dbus::blocking::Connection`), blocchi un intero thread worker dell'executor. Spostandola in `spawn_blocking`, Tokio la esegue su un thread pool dedicato alle operazioni bloccanti, mantenendo l'app reattiva.

### 3. Perché in `audio.rs` esiste `unwrap_variant` per D-Bus?
In `dbus-rs`, una proprietà D-Bus di tipo `Variant` implementa `RefArg::as_iter()` restituendo un iteratore di **1 elemento** (il valore interno), non gli elementi dell'array/dizionario contenuto dentro il Variant! Unwrappando il `Variant` in un ciclo (`while arg.arg_type() == ArgType::Variant`) evitiamo un bug subdolo e leggiamo in modo uniforme sia dizionari (`Metadata`, `Track`) sia array (`xesam:artist`, `Configuration`).

### 4. Perché `selected_address: Option<String>` invece di `selected_index: usize`?
Le liste Bluetooth cambiano dinamicamente in background (arrivano nuovi dispositivi, altri scompaiono, oppure uno passa da *Conosciuti* a *Connessi*). Se salvassi solo un indice numerico (`usize`), l'arrivo di un dispositivo in cima alla lista sposterebbe silenziosamente la selezione su un altro dispositivo. Salvando l'indirizzo MAC, l'utente rimane sempre "agganciato" allo stesso dispositivo.

### 5. Perché il Borrow Checker apprezza l'ordine di rendering in `src/ui.rs`?
In `ui::render`:
```rust
let list_area = if let Some(audio_dev) = app.selected_device().filter(|d| d.is_audio) {
    // Qui `audio_dev` prende in prestito `&app` in sola lettura...
    render_audio_panel(f, body_chunks[0], audio_dev, app.now_playing.as_ref());
    body_chunks[1]
} else {
    main_chunks[1]
};
// Qui `audio_dev` non è più usato (Non-Lexical Lifetimes),
// quindi subito dopo possiamo prendere prestiti mutabili `&mut app.connected_state`!
```
In Rust non puoi avere contemporaneamente un riferimento immutabile `&App` (tramite `app.selected_device()`) e un riferimento mutabile `&mut app.connected_state`. Renderizzando prima il pannello audio e poi le liste mutabili, il borrow di `audio_dev` termina prima che inizino i borrow mutabili: zero `clone()` e zero lotte col borrow checker!

### 6. Perché funzioni pure + `TestBackend` per i test?
Non puoi presupporre che su ogni macchina (o in CI) ci siano delle cuffie Sony accese e connesse in LDAC. Separando la logica pura (`decode_bluez_codec`, `parse_pipewire_dump`, `is_audio_device`) dall'I/O, possiamo testare tutti i codec e la UI in **0.01 secondi** con `cargo test`, senza toccare l'hardware.

---

## 5. Concetti chiave di Rust usati nel progetto

Se stai imparando Rust, questo repository è una piccola palestra di pattern reali. Ecco i principali da osservare nel codice:

| Concetto Rust | Dove vederlo nel progetto | Cosa fa |
|---|---|---|
| **Ownership & `Arc`** | `src/bluetooth/mod.rs` (`Arc::clone(&adapter)`) | Condivide l'accesso a `Adapter` tra più task `tokio::spawn` tramite reference counting atomico, senza duplicare la risorsa. |
| **Algebraic Data Types (`enum`)** | `src/model.rs` (`DeviceUpdate`, `BluetoothCommand`) | Modella messaggi tipizzati: il compilatore ti obbliga (`match` esaustivo) a gestire ogni caso. |
| **Gestione errori idiomatica** | `src/bluetooth/audio.rs` (`let Ok(...) = ... else { return ... }`) | `let-else` evita nidificazioni profonde e gestisce i fallimenti senza `unwrap()`. |
| **`let-chains` (Rust 2024)** | `src/main.rs` (`if event::poll(...)? && let Event::Key(key) = ...`) | Combina condizioni booleane e pattern matching nello stesso `if`. |
| **Concorrenza strutturata** | `src/bluetooth/discovery.rs` (`tokio::select!`), `audio.rs` (`tokio::join!`) | `join!` esegue più future in parallelo aspettandole tutte; `select!` reagisce alla prima che si completa (es. evento BlueZ vs segnale di stop). |
| **RAII / `Drop`** | `src/bluetooth/discovery.rs` (`events` di `discover_devices`) | Quando una variabile esce dallo scope, il suo distruttore rilascia automaticamente la risorsa (qui ferma la discovery BlueZ). |
| **Unit test in-module** | `audio.rs`, `discovery.rs`, `ui.rs` (`#[cfg(test)] mod tests`) | Compilati solo con `cargo test`; possono testare anche funzioni private del modulo grazie a `use super::*;`. |

---

## 6. Come proseguire in autonomia: ricette pratiche

### Ricetta 1: Aggiungere un nuovo comando da tastiera (es. `t` per Trust/Untrust o `p` per Play/Pause MPRIS)
Segui sempre questo ordine (il compilatore ti guiderà se dimentichi un punto!):
1. **`src/model.rs`**: aggiungi una nuova variante a `BluetoothCommand` (es. `ToggleTrust(String)`).
2. **`src/main.rs`**: in `handle_key_event`, mappa il tasto (`KeyCode::Char('t')`) e spedisci il comando su `cmd_tx`.
3. **`src/bluetooth/mod.rs`**: gestisci la nuova variante nel `match cmd` di `run_real` (e anche in `src/bluetooth/mock.rs`!).
4. **`src/app.rs`** *(se serve nuovo stato)*: aggiungi eventuali campi in `App` o varianti in `DeviceUpdate`.
5. **`src/ui.rs`**: aggiorna il testo del footer (`render_footer`) per documentare la nuova scorciatoia.
6. **Verifica**: esegui `cargo test && cargo clippy --all-targets -- -D warnings`.

### Ricetta 2: Aggiungere un nuovo campo al pannello Audio (es. Livello Batteria)
1. Aggiungi `pub battery_percent: Option<u8>` in `Device` (in `src/model.rs`).
2. In `src/bluetooth/discovery.rs` (o in `audio.rs` tramite `org.bluez.Battery1` su System D-Bus, proprietà `Percentage: u8`), leggi il valore.
3. In `src/app.rs` (`upsert_device` o `AudioTelemetry`), aggiorna il campo senza perderlo durante gli upsert.
4. In `src/ui.rs`, mostra il campo nel pannello sinistro e/o accanto al nome del dispositivo (`85%`).
5. Aggiungi un caso nel test `renders_audio_panel_for_selected_audio_device` in `src/ui.rs` per verificare che la batteria venga renderizzata.

### Ricetta 3: Fare debug senza sporcare la TUI
Dato che la TUI occupa `stdout`, `println!` rovinerebbe lo schermo! Per fare debug:
- scrivi su un file temporaneo (es. usando `std::fs::OpenOptions` in `/tmp/bt_debug.log`), oppure
- usa il crate `log` + un logger su file, oppure
- scrivi un test unitario che riproduce esattamente l'input problematico e lancia `cargo test -- --nocapture`.

---

## 7. Idee per esercitarti ed evolvere il progetto

In ordine crescente di difficoltà:

1. **Livello Junior — Percentuale batteria**: leggere `org.bluez.Battery1` (proprietà `Percentage`) su D-Bus e mostrarla sia nella lista che nel pannello audio.
2. **Livello Junior — Controlli multimediali MPRIS**: aggiungere i tasti `p` (Play/Pause) e `n`/`b` (Next/Previous) chiamando i metodi D-Bus `PlayPause`, `Next`, `Previous` su `org.mpris.MediaPlayer2.Player` quando un dispositivo audio è connesso.
3. **Livello Junior/Mid — Filtro di ricerca nella lista**: premere `/` per filtrare i dispositivi per nome o MAC (ottimo esercizio per gestire modalità di input `Normal` vs `Search` in `App`).
4. **Livello Mid — Rimozione dispositivi ("Dimentica")**: aggiungere un comando `Forget(address)` con conferma (`y/n`) che chiama `adapter.remove_device(addr).await`.
5. **Livello Mid/Avanzato — Miglior gestione errori/panic del terminale**: registrare un `std::panic::set_hook` in `main.rs` che chiami `disable_raw_mode()` e `LeaveAlternateScreen`, così anche in caso di panic il terminale torna sempre pulito.
6. **Livello Avanzato — Astrazione backend multipiattaforma**: definire un `trait BluetoothBackend` (o moduli `#[cfg(target_os = "linux")]` / `#[cfg(target_os = "windows")]`) così che Linux usi BlueZ+PipeWire+MPRIS e Windows possa usare WinRT (`windows` crate + SMTC).

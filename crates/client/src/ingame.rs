//! The app's end of the in-game overlay pipe (see
//! `crates/steamclient/src/overlay`).
//!
//! A game whose frames go through our steamclient DLL's D3D11 hook connects
//! to `<ipc pipe>-overlay` with its launch token. Each accepted connection
//! becomes a [`Conn`] the UI picks up with [`take_new`]: it runs the overlay
//! UI for that game and sends frames back with [`Conn::send`].

#[path = "../../steamclient/src/overlay/wire.rs"]
pub mod wire;

use model::AppId;
use std::sync::{Arc, Mutex, OnceLock};
use wire::{FromGame, ToGame};

/// One game process drawing the overlay itself.
pub struct Conn {
    pub app_id: AppId,
    pub pid: u32,
    /// Back buffer size from the game's hello.
    pub size: (u32, u32),
    pub from_game: std::sync::mpsc::Receiver<FromGame>,
    to_game: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
}

impl Conn {
    /// Queue a message; false once the game is gone.
    pub fn send(&self, m: &ToGame) -> bool {
        self.to_game.send(m.encode()).is_ok()
    }

    /// Queue an already encoded message.
    pub fn send_encoded(&self, body: Vec<u8>) -> bool {
        self.to_game.send(body).is_ok()
    }

    pub fn is_closed(&self) -> bool {
        self.to_game.is_closed()
    }
}

static NEW: Mutex<Vec<Conn>> = Mutex::new(Vec::new());
type Waker = Arc<dyn Fn() + Send + Sync>;
static WAKER: OnceLock<Waker> = OnceLock::new();

/// The shortcut that opens the overlay in a game, as the app has it
/// (`"shift+Tab"`). The game's steamclient listens for it inside the game
/// (see `steamclient::overlay::input`); `None` keeps Steam's Shift+Tab.
static HOTKEY: Mutex<Option<String>> = Mutex::new(None);

/// Remember the overlay's shortcut for the next launch.
pub fn set_hotkey(spec: &str) {
    *HOTKEY.lock().unwrap_or_else(|e| e.into_inner()) = Some(spec.to_string());
}

/// The shortcut a launch should hand to the game's steamclient.
pub fn hotkey() -> Option<String> {
    HOTKEY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The key that takes a screenshot in a game, as the app has it (`"F12"`).
/// The game's steamclient reads it inside the game (see
/// `steamclient::overlay::input`); `None` keeps Steam's F12.
static SCREENSHOT_HOTKEY: Mutex<Option<String>> = Mutex::new(None);

/// Remember the screenshot key for the next launch.
pub fn set_screenshot_hotkey(spec: &str) {
    *SCREENSHOT_HOTKEY.lock().unwrap_or_else(|e| e.into_inner()) = Some(spec.to_string());
}

/// The screenshot key a launch should hand to the game's steamclient.
pub fn screenshot_hotkey() -> Option<String> {
    SCREENSHOT_HOTKEY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Called whenever a game connects or sends input (the UI repaints).
pub fn set_waker(f: impl Fn() + Send + Sync + 'static) {
    let _ = WAKER.set(Arc::new(f));
}

#[cfg_attr(not(any(windows, unix)), allow(dead_code))]
fn wake() {
    if let Some(w) = WAKER.get() {
        w();
    }
}

/// Connections made since the last call.
pub fn take_new() -> Vec<Conn> {
    std::mem::take(&mut *NEW.lock().unwrap_or_else(|e| e.into_inner()))
}

/// A game connected and nobody picked it up yet.
pub fn has_new() -> bool {
    !NEW.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

/// Accept overlay connections on `<pipe>-overlay`. `app_for` checks a
/// launch token (the same tokens as the steamclient pipe).
#[cfg(windows)]
pub async fn accept(pipe: String, app_for: impl Fn(&str) -> Option<AppId> + Send + Sync + 'static) {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = wire::pipe_name(&pipe);
    let app_for = Arc::new(app_for);
    let mut first = true;
    loop {
        let server = match ServerOptions::new().first_pipe_instance(first).reject_remote_clients(true).create(&name) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("overlay pipe {name}: {e}");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                continue;
            }
        };
        first = false;
        if server.connect().await.is_err() {
            continue;
        }
        tokio::spawn(serve(server, app_for.clone()));
    }
}

#[cfg(unix)]
pub(crate) fn unix_socket_path(pipe: &str) -> std::path::PathBuf {
    let clean: String = pipe.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    std::env::temp_dir().join(format!("{clean}-overlay.sock"))
}

/// Accept overlay connections on Unix domain socket `<pipe>-overlay.sock`.
#[cfg(unix)]
pub async fn accept(pipe: String, app_for: impl Fn(&str) -> Option<AppId> + Send + Sync + 'static) {
    let path = unix_socket_path(&pipe);
    let _ = std::fs::remove_file(&path);
    let listener = match tokio::net::UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("overlay socket {}: {e}", path.display());
            return;
        }
    };
    let app_for = Arc::new(app_for);
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(serve(stream, app_for.clone()));
            }
            Err(e) => {
                tracing::debug!("overlay socket accept: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    }
}

const MAX_HELLO_BYTES: usize = 512;
const MAX_FROM_GAME_BYTES: usize = 64 * 1024;

#[cfg_attr(not(any(windows, unix)), allow(dead_code))]
async fn read_message(r: &mut (impl tokio::io::AsyncRead + Unpin), max_bytes: usize) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let n = r.read_u32_le().await? as usize;
    if n == 0 || n > max_bytes {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "bad overlay message"));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).await?;
    Ok(body)
}

#[cfg_attr(not(any(windows, unix)), allow(dead_code))]
async fn serve<S>(pipe: S, app_for: Arc<dyn Fn(&str) -> Option<AppId> + Send + Sync>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    use tokio::io::AsyncWriteExt;
    let (mut r, mut w) = tokio::io::split(pipe);
    let hello = tokio::time::timeout(std::time::Duration::from_secs(10), read_message(&mut r, MAX_HELLO_BYTES)).await;
    let Ok(Ok(Ok(FromGame::Hello { token, pid, width, height }))) = hello.map(|m| m.map(|b| FromGame::decode(&b))) else { return };
    let Some(app_id) = app_for(&token) else {
        tracing::warn!("overlay: connection with an unknown launch token");
        return;
    };
    tracing::info!("in-game overlay: app {app_id} (pid {pid}) draws it, {width}x{height}");
    let (in_tx, in_rx) = std::sync::mpsc::channel();
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    NEW.lock().unwrap().push(Conn { app_id, pid, size: (width, height), from_game: in_rx, to_game: out_tx });
    wake();
    let writer = tokio::spawn(async move {
        while let Some(body) = out_rx.recv().await {
            let mut buf = Vec::with_capacity(body.len() + 4);
            buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
            buf.extend_from_slice(&body);
            if w.write_all(&buf).await.is_err() || w.flush().await.is_err() {
                break;
            }
        }
    });
    while let Ok(body) = read_message(&mut r, MAX_FROM_GAME_BYTES).await {
        match FromGame::decode(&body) {
            Ok(m) => {
                if in_tx.send(m).is_err() {
                    break;
                }
                wake();
            }
            Err(_) => break,
        }
    }
    writer.abort();
    // Dropping `in_tx` tells the UI the game is gone.
    drop(in_tx);
    wake();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_pre_hello_to_512_and_post_hello_to_64k() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            use tokio::io::AsyncWriteExt;

            // 1. Pre-Hello > 512 bytes must be rejected before decoding/auth.
            let (mut client, server) = tokio::io::duplex(4096);
            let seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen2 = seen.clone();
            let task = tokio::spawn(serve(
                server,
                Arc::new(move |_| {
                    seen2.store(true, std::sync::atomic::Ordering::SeqCst);
                    Some(480)
                }),
            ));
            let big_hello = FromGame::Hello { token: "t".repeat(600), pid: 1, width: 800, height: 600 }.encode();
            assert!(big_hello.len() > 512);
            let mut framed = Vec::new();
            framed.extend_from_slice(&(big_hello.len() as u32).to_le_bytes());
            framed.extend_from_slice(&big_hello);
            let _ = client.write_all(&framed).await;
            drop(client);
            task.await.unwrap();
            assert!(!seen.load(std::sync::atomic::Ordering::SeqCst), "oversized pre-Hello must be rejected before token lookup");

            // 2. Valid Hello (<= 512 bytes) followed by > 64 KiB FromGame frame must fail closed.
            let (mut client2, server2) = tokio::io::duplex(128 * 1024);
            let task2 = tokio::spawn(serve(server2, Arc::new(|tok| (tok == "ok-tok").then_some(730))));
            let ok_hello = FromGame::Hello { token: "ok-tok".into(), pid: 42, width: 1280, height: 720 }.encode();
            assert!(ok_hello.len() <= 512);
            let mut framed2 = Vec::new();
            framed2.extend_from_slice(&(ok_hello.len() as u32).to_le_bytes());
            framed2.extend_from_slice(&ok_hello);
            let too_big = 64 * 1024 + 1usize;
            framed2.extend_from_slice(&(too_big as u32).to_le_bytes());
            let _ = client2.write_all(&framed2).await;
            let finished = tokio::time::timeout(std::time::Duration::from_millis(300), task2).await;
            assert!(finished.is_ok(), "serve must terminate immediately on >64KiB post-Hello frame");
        });
    }

    #[cfg(unix)]
    #[test]
    fn unix_socket_path_sanitizes_pipe_name() {
        let p = unix_socket_path("sir/pipe:123");
        let name = p.file_name().unwrap().to_string_lossy();
        assert_eq!(name, "sir_pipe_123-overlay.sock");
    }
}

//! Plugin-side `mirror-ipc-v1` protocol client (mirror of `crates/app/src/mirror_protocol.rs`).
//! Kept as a local copy because `mi-app` is a binary crate and cannot be imported.

use std::io;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

/// Plugin IPC protocol version negotiated during handshake.
pub const API_VERSION: &str = "mirror-ipc-v1";
/// Role string enforced by the host daemon for least-privilege mirror access.
pub const PLUGIN_ROLE: &str = "mirror";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HelloInit {
    pub op: String,
    pub role: String,
    pub api_version: String,
    pub client_nonce: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HelloChallenge {
    pub server_nonce: String,
    pub server_proof: String,
    #[serde(default)]
    pub host_version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HelloAuth {
    pub op: String,
    pub role: String,
    pub client_proof: String,
    #[serde(default)]
    pub device_filter: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthAck {
    pub ok: bool,
    #[serde(default)]
    pub api_version: String,
    #[serde(default)]
    pub message: Option<String>,
}

fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        k[..32].copy_from_slice(&digest);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    hex::encode(outer.finalize())
}

pub fn compute_server_proof(token: &str, client_nonce: &str, server_nonce: &str) -> String {
    let msg = format!("srv:{client_nonce}:{server_nonce}");
    hmac_sha256_hex(token.as_bytes(), msg.as_bytes())
}

pub fn compute_client_proof(token: &str, client_nonce: &str, server_nonce: &str) -> String {
    let msg = format!("cli:{client_nonce}:{server_nonce}");
    hmac_sha256_hex(token.as_bytes(), msg.as_bytes())
}

pub fn proofs_equal(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecentAppItem {
    pub package: String,
    pub name: String,
    #[serde(default)]
    pub accent_rgb: [u8; 3],
}

/// Events pushed from host daemon to this plugin process.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostEvent {
    ScreenUpdate {
        session_id: u64,
        screen_id: u32,
        device_name: String,
        width: u32,
        height: u32,
        real_width: u32,
        real_height: u32,
        landscape: bool,
        app_name: String,
        package: String,
        volume: i32,
        supports_volume: bool,
    },
    ScreenResize {
        session_id: u64,
        screen_id: u32,
        width: u32,
        height: u32,
        real_width: u32,
        real_height: u32,
    },
    MediaEndpoint {
        session_id: u64,
        screen_id: u32,
        host: String,
        port: u16,
        codec: String,
    },
    AudioFocus {
        session_id: u64,
        screen_id: u32,
        muted: bool,
        package_name: String,
    },
    RecentApps {
        items: Vec<RecentAppItem>,
    },
    Telemetry {
        fps: f32,
        latency_ms: u32,
        bitrate_kbps: u32,
        decoder: String,
    },
    Log {
        message: String,
    },
    Disconnected {
        reason: String,
    },
}

/// Commands sent from this plugin process to the host daemon.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PluginCommand {
    OfficialInput {
        session_id: u64,
        screen_id: u32,
        frame: Vec<u8>,
    },
    FirstFrame {
        session_id: u64,
        screen_id: u32,
        width: u32,
        height: u32,
    },
    ScreenBusy {
        session_id: u64,
        screen_id: u32,
        client_active: bool,
    },
    RequestDesktop,
    LaunchApp {
        package: String,
        width: u32,
        height: u32,
        density: u32,
        screen_id: u32,
    },
    CloseScreen {
        session_id: u64,
        screen_id: u32,
    },
    ScreenAck {
        session_id: u64,
        screen_id: u32,
    },
    MouseInput {
        session_id: u64,
        screen_id: u32,
        action: u32,
        state: u32,
        x: i32,
        y: i32,
        scroll: i32,
    },
    KeyInput {
        session_id: u64,
        screen_id: u32,
        code: u32,
        meta: u32,
        down: bool,
    },
    TextInput {
        session_id: u64,
        screen_id: u32,
        text: String,
    },
    VolumeSet {
        basis_points: u32,
    },
    SetMuted {
        session_id: u64,
        screen_id: u32,
        muted: bool,
    },
    RequestRecentApps,
}

/// Bidirectional line-delimited JSON connection to the host daemon.
///
/// The reader and writer halves are owned separately so the network task can
/// keep reading while the UI thread sends input commands without blocking.
pub struct IpcClient {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

/// Owned writer half of an authenticated [`IpcClient`].
pub struct IpcWriter {
    writer: tokio::net::tcp::OwnedWriteHalf,
}

/// Owned reader half of an authenticated [`IpcClient`].
pub struct IpcReader {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
}

impl IpcClient {
    /// Connects to the host listener, performs the mutual HMAC-SHA256 handshake
    /// and returns the authenticated connection.
    pub async fn connect(port: u16, token: &str) -> anyhow::Result<Self> {
        let stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await?;
        let _ = stream.set_nodelay(true);
        let (read_half, write_half) = stream.into_split();
        let mut client = Self {
            reader: BufReader::new(read_half),
            writer: write_half,
        };
        let client_nonce = hex::encode(rand::random::<[u8; 32]>());
        client
            .write(&HelloInit {
                op: "hello_init".into(),
                role: PLUGIN_ROLE.into(),
                api_version: API_VERSION.into(),
                client_nonce: client_nonce.clone(),
            })
            .await?;
        let challenge: HelloChallenge = client.read_json().await?;
        anyhow::ensure!(
            proofs_equal(
                &challenge.server_proof,
                &compute_server_proof(token, &client_nonce, &challenge.server_nonce),
            ),
            "host authentication failed"
        );
        client
            .write(&HelloAuth {
                op: "hello_auth".into(),
                role: PLUGIN_ROLE.into(),
                client_proof: compute_client_proof(token, &client_nonce, &challenge.server_nonce),
                device_filter: None,
            })
            .await?;
        let ack: AuthAck = client.read_json().await?;
        anyhow::ensure!(ack.ok, "host rejected plugin: {:?}", ack.message);
        tracing::info!(
            "[mirror-linux] authenticated with host v{} ({})",
            challenge.host_version,
            ack.api_version
        );
        Ok(client)
    }

    async fn write<T: Serialize>(&mut self, msg: &T) -> anyhow::Result<()> {
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        self.writer.write_all(&line).await?;
        self.writer.flush().await?;
        Ok(())
    }

    /// Sends a plugin command to the host daemon.
    #[allow(dead_code)]
    pub async fn send(&mut self, cmd: &PluginCommand) -> anyhow::Result<()> {
        self.write(cmd).await
    }

    /// Consumes the client and returns independently usable reader/writer halves.
    pub fn split(self) -> (IpcReader, IpcWriter) {
        (
            IpcReader {
                reader: self.reader,
            },
            IpcWriter {
                writer: self.writer,
            },
        )
    }

    async fn read_json<T: for<'de> Deserialize<'de>>(&mut self) -> anyhow::Result<T> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).await?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "host disconnected").into());
        }
        Ok(serde_json::from_str(&line)?)
    }
}

impl IpcWriter {
    /// Sends one plugin command as a single JSON line.
    pub async fn send(&mut self, cmd: &PluginCommand) -> anyhow::Result<()> {
        self.write_msg(cmd).await
    }

    async fn write_msg<T: Serialize>(&mut self, msg: &T) -> anyhow::Result<()> {
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        self.writer.write_all(&line).await?;
        self.writer.flush().await?;
        Ok(())
    }
}

impl IpcReader {
    /// Reads the next host event, returning `Ok(None)` on clean peer close.
    pub async fn recv(&mut self) -> anyhow::Result<Option<HostEvent>> {
        let mut line = String::new();
        loop {
            line.clear();
            let n = self.reader.read_line(&mut line).await?;
            if n == 0 {
                return Ok(None);
            }
            anyhow::ensure!(line.len() <= 65_536, "oversize host event");
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<HostEvent>(&line) {
                Ok(ev) => return Ok(Some(ev)),
                Err(err) => {
                    tracing::debug!("[mirror-linux] ignoring unknown host event: {err}");
                    continue;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_proofs_match_known_vectors() {
        let token = "test-token";
        let s1 = compute_server_proof(token, "1111222233334444", "aaaabbbbccccdddd");
        let c1 = compute_client_proof(token, "1111222233334444", "aaaabbbbccccdddd");
        assert_eq!(
            s1,
            "a97ae6741ccecb9fe7b09603bf2c37a9db109b3521e16a380392eb41a5fd9f97"
        );
        assert_eq!(
            c1,
            "79910d213b33981944ab6c87da34a840f02aa547024a2cea6cb4bdef3bb1fa34"
        );
        assert!(proofs_equal(&s1, &s1));
        assert!(!proofs_equal(&s1, &c1));
        assert_ne!(c1, s1);
    }
}

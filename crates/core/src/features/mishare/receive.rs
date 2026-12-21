//! MiShare inbound file transfer over an authenticated SDK channel.
use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, bail, ensure};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom},
    net::{TcpListener, TcpStream},
    sync::{broadcast, mpsc},
    task::JoinSet,
    time::{Instant, timeout},
};
use uuid::Uuid;

use super::express::{Control, REPLY_TIMEOUT, Reply, SETUP_TIMEOUT};
use super::{
    FileInfo, MiShare, PC_TRANSFER_SERVICE, TRANSFER_SERVICE, TaskContext, TransferEvent,
    TransferSummary, TransferredFile, safe_name, task_directory,
};
use crate::{
    LinkKind, Result,
    protocol::messages::{
        express::{self, FileChunk},
        mishare::{self, FileSendRequestBody, TAG_COMPLETE, TAG_REQUEST},
    },
    session::{Channel, ChannelEvent},
};
use prost::Message as _;

const LANES: u8 = 8;
const MAX_TCP_BODY: usize = 16 * 1024 * 1024;
const DISK_SPACE_RESERVE_BYTES: u64 = 64 * 1024 * 1024;

fn is_uuid_partial_name(name: &str) -> bool {
    name.strip_prefix('.')
        .and_then(|s| s.strip_suffix(".partial"))
        .is_some_and(|inner| Uuid::parse_str(inner).is_ok())
}

fn sweep_partial_dir(dir: &Path, max_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !is_uuid_partial_name(&name_str) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .unwrap_or_default();
        if age < max_age {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {
                removed += 1;
                tracing::info!(
                    "[mishare receive] removed stale partial file: {}",
                    path.display()
                );
            }
            Err(err) => {
                tracing::warn!(
                    "[mishare receive] failed to remove stale partial file {}: {err}",
                    path.display()
                );
            }
        }
    }
    removed
}

/// Removes orphaned `.<uuid>.partial` staging files older than `max_age` from `receive_dir`
/// and any immediate `HyperClix-*` task subdirectories left behind after a crash or disconnect.
pub fn cleanup_stale_partial_files(receive_dir: &Path, max_age: Duration) -> usize {
    let mut removed = sweep_partial_dir(receive_dir, max_age);
    if let Ok(entries) = std::fs::read_dir(receive_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("HyperClix-")
                && let Ok(meta) = entry.metadata()
                && meta.is_dir()
            {
                removed += sweep_partial_dir(&entry.path(), max_age);
            }
        }
    }
    removed
}

fn check_disk_space_against(total: u64, available: u64, reserve: u64) -> Result<()> {
    if total == 0 {
        return Ok(());
    }
    let required = total.saturating_add(reserve);
    if available < required {
        let need_mb = total as f64 / (1024.0 * 1024.0);
        let free_mb = available as f64 / (1024.0 * 1024.0);
        let res_mb = reserve as f64 / (1024.0 * 1024.0);
        bail!(
            "磁盘可用空间不足：待接收 {need_mb:.1} MB（需额外预留 {res_mb:.0} MB），当前仅剩 {free_mb:.1} MB"
        );
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn available_disk_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory_name: *const u16,
            free_bytes_available: *mut u64,
            total_number_of_bytes: *mut u64,
            total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }
    let wide: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_bytes: u64 = 0;
    // SAFETY: `wide` is NUL-terminated UTF-16 and `free_bytes` points to valid writable storage.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_bytes,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free_bytes)
}

#[cfg(not(target_os = "windows"))]
fn available_disk_space(_dir: &Path) -> Option<u64> {
    None
}

impl MiShare {
    pub(super) async fn receive(
        &self,
        destination: PathBuf,
        flat: bool,
        context: &TaskContext,
    ) -> Result<TransferSummary> {
        context.emit(TransferEvent::WaitingForIncoming);
        let channel = tokio::select! {
            value = self.session.accept_channel(PC_TRANSFER_SERVICE) => value?,
            value = self.session.accept_channel(TRANSFER_SERVICE) => value?,
            _ = context.cancelled() => anyhow::bail!("file receive cancelled"),
        };
        tracing::info!(
            "[mishare receive] session={} claimed incoming SDK channel: service={} link={} channel={}",
            self.session.log_id(),
            channel.service(),
            channel.link_kind(),
            channel.id()
        );
        let result = if matches!(channel.link_kind(), LinkKind::Lan | LinkKind::Direct) {
            self.receive_express(channel.clone(), destination, flat, context)
                .await
        } else {
            Err(anyhow::anyhow!(
                "MiShare requires a LAN or Wi-Fi Direct link (current: {})",
                channel.link_kind()
            ))
        };
        let _ = channel.close().await;
        result
    }

    async fn receive_express(
        &self,
        channel: Channel,
        destination: PathBuf,
        flat: bool,
        context: &TaskContext,
    ) -> Result<TransferSummary> {
        let mut control = Control::new(channel.clone());
        let mut allowed_peers = Vec::new();
        for ip in [channel.peer_ip(), self.session.primary_peer_ip()] {
            if !ip.is_unspecified() && !allowed_peers.contains(&ip) {
                allowed_peers.push(ip);
            }
        }
        let mut local_proxies = vec![Ipv4Addr::LOCALHOST];
        for ip in [channel.local_ip(), self.session.local_ip()] {
            if !ip.is_unspecified() && !local_proxies.contains(&ip) {
                local_proxies.push(ip);
            }
        }
        if let Ok(interfaces) = crate::discovery::interfaces() {
            for iface in interfaces {
                if !iface.address.is_unspecified() && !local_proxies.contains(&iface.address) {
                    local_proxies.push(iface.address);
                }
            }
        }
        let mut lanes = ReceiveLanes::start(
            &channel,
            channel.local_ip(),
            &allowed_peers,
            &local_proxies,
            context,
        )
        .await?;
        let offer = control.wait_message(TAG_REQUEST, context).await?;
        let request = FileSendRequestBody::decode(offer.body())?;
        let request_id = request.request_id();
        let files: Vec<FileInfo> = request.files.into_iter().map(FileInfo::from).collect();
        tracing::info!(
            "[mishare receive] incoming offer received: request_id={request_id} files={}",
            files.len()
        );
        let result = receive_express_task(
            &mut control,
            &mut lanes,
            &destination,
            flat,
            request_id,
            &files,
            context,
        )
        .await;
        if result.is_err() {
            let cancel = mishare::cancel_request(request_id);
            let _ = timeout(Duration::from_secs(1), control.send_bytes(&cancel)).await;
        }
        result
    }
}

fn split_filename_parts(filename: &str) -> (&str, Option<&str>) {
    let candidate = Path::new(filename);
    let stem = candidate.file_stem().and_then(|s| s.to_str());
    let ext = candidate.extension().and_then(|s| s.to_str());
    match (stem, ext) {
        (Some(s), Some(e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (filename, None),
    }
}

fn numbered_filename(filename: &str, index: u32) -> String {
    if index == 0 {
        return filename.to_owned();
    }
    let (stem, ext) = split_filename_parts(filename);
    match ext {
        Some(ext) => format!("{stem} ({index}).{ext}"),
        None => format!("{stem} ({index})"),
    }
}

async fn apply_mark_of_the_web(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let mut ads = path.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        let ads_path = PathBuf::from(ads);
        if let Err(err) = fs::write(&ads_path, b"[ZoneTransfer]\r\nZoneId=3\r\n").await {
            // Non-NTFS volumes (FAT32/exFAT/SMB shares) may reject ADS; never fail receipt.
            tracing::debug!(
                "[mishare receive] could not write Zone.Identifier for {}: {err}",
                path.display()
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = path;
}

/// Atomically claims `candidate` using `create_new(true)` when `hard_link` is unsupported
/// (e.g. FAT/exFAT/network shares), avoiding the TOCTOU overwrite window of `rename`.
async fn finalize_with_create_new(temporary: &Path, candidate: &Path) -> io::Result<bool> {
    let mut dest = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(candidate)
        .await
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(err) => return Err(err),
    };
    let copy_res: io::Result<()> = async {
        let mut src = File::open(temporary).await?;
        tokio::io::copy(&mut src, &mut dest).await?;
        dest.flush().await?;
        Ok(())
    }
    .await;
    drop(dest);
    if let Err(err) = copy_res {
        let _ = fs::remove_file(candidate).await;
        return Err(err);
    }
    if let Err(err) = fs::remove_file(temporary).await {
        tracing::debug!(
            "[mishare receive] could not remove temp file {}: {err}",
            temporary.display()
        );
    }
    Ok(true)
}

async fn finalize_received_file(
    directory: &Path,
    temporary: &Path,
    filename: &str,
) -> Result<PathBuf> {
    for index in 0..10_000u32 {
        let candidate = directory.join(numbered_filename(filename, index));
        match fs::hard_link(temporary, &candidate).await {
            Ok(()) => {
                if let Err(err) = fs::remove_file(temporary).await {
                    tracing::debug!(
                        "[mishare receive] could not remove temp file {}: {err}",
                        temporary.display()
                    );
                }
                apply_mark_of_the_web(&candidate).await;
                return Ok(candidate);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied
                ) =>
            {
                if finalize_with_create_new(temporary, &candidate).await? {
                    apply_mark_of_the_web(&candidate).await;
                    return Ok(candidate);
                }
                continue;
            }
            Err(err) => return Err(err.into()),
        }
    }
    bail!("too many duplicate files named `{filename}` in destination directory")
}

async fn receive_express_task(
    control: &mut Control,
    lanes: &mut ReceiveLanes,
    destination: &Path,
    flat: bool,
    request_id: i32,
    offer_files: &[FileInfo],
    context: &TaskContext,
) -> Result<TransferSummary> {
    let count = offer_files.len();
    ensure!(
        count != 0,
        "phone did not send a regular file transfer task"
    );
    let total = offer_files
        .iter()
        .try_fold(0u64, |total, file| total.checked_add(file.size))
        .context("file manifest total size overflow")?;
    let mut remaining: BTreeMap<_, _> = offer_files
        .iter()
        .map(|info| (info.id.as_str(), info))
        .collect();
    ensure!(
        remaining.len() == count,
        "phone file manifest contains duplicate file IDs"
    );
    fs::create_dir_all(destination).await?;
    if let Some(available) = available_disk_space(destination) {
        check_disk_space_against(total, available, DISK_SPACE_RESERVE_BYTES)?;
    }
    let directory = if flat {
        destination.to_path_buf()
    } else {
        let dir = task_directory(destination)?;
        fs::create_dir(&dir).await?;
        dir
    };
    context.emit(TransferEvent::Offer(offer_files.to_vec()));
    control
        .send_bytes(&mishare::request_response(request_id))
        .await?;
    let mut transferred = 0;
    let mut files = Vec::with_capacity(count);
    let stream_start = Instant::now();
    while !remaining.is_empty() {
        let Reply::StreamSend { id, length, tag } = control
            .next(context, Instant::now() + REPLY_TIMEOUT)
            .await?
        else {
            bail!("phone did not send expected MiExpress file stream");
        };
        let info = remaining
            .remove(tag.as_str())
            .context("file stream not found in accepted manifest")?;
        ensure!(
            length == -1 || u64::try_from(length).ok() == Some(info.size),
            "file stream size does not match manifest"
        );
        let filename = safe_name(&info.name);
        let temporary = directory.join(format!(".{}.partial", Uuid::new_v4()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .await?;
        if info.size > 0
            && let Err(err) = file.set_len(info.size).await
        {
            tracing::debug!(
                "[mishare receive] preallocate set_len({}) skipped: {err}",
                info.size
            );
        }
        let mut receiver = FileReceiver {
            file,
            id,
            size: info.size,
            written: 0,
            cursor: 0,
            eof: false,
            ranges: BTreeMap::new(),
        };
        let result = async {
            control.begin_receive(id).await?;
            let mut last_progress = Instant::now();
            while !receiver.complete() {
                let chunk = tokio::select! {
                    chunk = lanes.chunks.recv() => chunk.context("MiExpress TCP receiver ended")??,
                    event = control.next(context, Instant::now() + REPLY_TIMEOUT) => {
                        let _ = event?;
                        bail!("unexpected MiExpress control message received during file transfer");
                    }
                };
                let written = receiver.write_chunk(chunk).await?;
                transferred += written;
                if last_progress.elapsed() >= Duration::from_millis(80) || receiver.complete() {
                    context.emit(TransferEvent::Progress {
                        filename: info.name.clone(),
                        transferred,
                        total,
                        file_index: files.len() + 1,
                        file_count: count,
                    });
                    last_progress = Instant::now();
                }
            }
            receiver.file.flush().await?;
            drop(receiver);
            let path = finalize_received_file(&directory, &temporary, &filename).await?;
            control.end_receive(id).await?;
            Ok::<PathBuf, anyhow::Error>(path)
        }
        .await;
        let path = match result {
            Ok(path) => path,
            Err(error) => {
                let _ = fs::remove_file(&temporary).await;
                return Err(error);
            }
        };
        let file = TransferredFile {
            info: info.clone(),
            path,
        };
        context.emit(TransferEvent::FileComplete(file.clone()));
        files.push(file);
    }
    control.wait_message(TAG_COMPLETE, context).await?;
    control
        .send_bytes(&mishare::complete_response(request_id))
        .await?;
    // Give the sender time to receive FileSendCompleteResponse over KCP and
    // close the channel cleanly before we send LogicalClose.
    control.wait_peer_close(Duration::from_secs(2)).await;
    let ms = stream_start.elapsed().as_millis().max(1);
    let mbps = (transferred as f64 / (1024.0 * 1024.0)) / (ms as f64 / 1000.0);
    tracing::info!(
        "[mishare receive] finished files={} bytes={} elapsed_ms={ms} speed_mbs={mbps:.2}",
        files.len(),
        transferred
    );
    Ok(TransferSummary {
        files,
        bytes: transferred,
    })
}

struct FileReceiver {
    file: File,
    id: i32,
    size: u64,
    written: u64,
    cursor: u64,
    eof: bool,
    ranges: BTreeMap<u64, u64>,
}

impl FileReceiver {
    fn complete(&self) -> bool {
        self.eof && self.written == self.size
    }

    async fn write_chunk(&mut self, chunk: FileChunk) -> Result<u64> {
        ensure!(chunk.id == self.id, "MiExpress file stream ID mismatch");
        let count = chunk.data.len() as u64;
        if count == 0 {
            ensure!(
                chunk.offset == self.size,
                "MiExpress file EOF offset does not match manifest"
            );
            self.eof = true;
            return Ok(0);
        }
        let end = chunk
            .offset
            .checked_add(count)
            .context("MiExpress file offset overflow")?;
        ensure!(
            end <= self.size,
            "MiExpress file chunk exceeds declared size"
        );
        self.record_range(chunk.offset, end)?;
        if chunk.offset != self.cursor {
            self.file.seek(SeekFrom::Start(chunk.offset)).await?;
            self.cursor = chunk.offset;
        }
        self.file.write_all(&chunk.data).await?;
        self.cursor = end;
        self.written += count;
        Ok(count)
    }

    // Parallel TCP lanes can deliver EOF before another lane's final data.
    fn record_range(&mut self, mut start: u64, mut end: u64) -> Result<()> {
        if let Some((&previous, &stop)) = self.ranges.range(..=start).next_back() {
            ensure!(stop <= start, "overlapping MiExpress file chunks");
            if stop == start {
                self.ranges.remove(&previous);
                start = previous;
            }
        }
        if let Some((&next, &stop)) = self.ranges.range(start..).next() {
            ensure!(end <= next, "overlapping MiExpress file chunks");
            if end == next {
                self.ranges.remove(&next);
                end = stop;
            }
        }
        self.ranges.insert(start, end);
        Ok(())
    }
}

struct ReceiveLanes {
    chunks: mpsc::Receiver<Result<FileChunk>>,
    _readers: JoinSet<()>,
}

impl ReceiveLanes {
    async fn start(
        channel: &Channel,
        local: Ipv4Addr,
        allowed_peers: &[Ipv4Addr],
        local_proxies: &[Ipv4Addr],
        context: &TaskContext,
    ) -> Result<Self> {
        ensure!(!channel.is_closed(), "MiExpress control channel closed");
        let mut channel_events = channel.subscribe();
        // Bind wildcard IPv4 while restricting accepted peers to this session's
        // authenticated IPv4 routes (plus local host addresses for transparent
        // proxies such as Mihomo/Clash auto-redirect on P2P interfaces). Every
        // TCP chunk is still AES-128-GCM authenticated with the ephemeral key.
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        let key = rand::random::<[u8; 16]>();
        let port = listener.local_addr()?.port();
        channel.send(&express::handshake(port, LANES, &key)).await?;
        tracing::info!(
            "[mishare receive] MiExpress TCP handshake sent: local={local}:{port} peers={allowed_peers:?} link={} lanes={LANES}",
            channel.link_kind()
        );
        let (tx, chunks) = mpsc::channel(64);
        let mut readers = JoinSet::new();
        let setup = async {
            while readers.len() < LANES.into() {
                let (stream, remote) = listener.accept().await?;
                let direct_peer = allowed_peers
                    .iter()
                    .any(|peer| IpAddr::V4(*peer) == remote.ip());
                let local_proxy = local_proxies
                    .iter()
                    .any(|addr| IpAddr::V4(*addr) == remote.ip())
                    || matches!(remote.ip(), IpAddr::V4(v4) if crate::transport::net_bypass::is_fake_ip_proxy(v4));
                if !direct_peer && !local_proxy {
                    tracing::warn!(
                        "[mishare receive] ignoring unexpected MiExpress TCP peer: remote={remote} expected={allowed_peers:?}"
                    );
                    continue;
                }
                if readers.is_empty() {
                    if direct_peer {
                        tracing::info!(
                            "[mishare receive] MiExpress TCP first lane accepted: local={:?} remote={remote}",
                            stream.local_addr().ok()
                        );
                    } else {
                        tracing::info!(
                            "[mishare receive] MiExpress TCP first lane accepted via local transparent proxy: local={:?} remote={remote} peers={allowed_peers:?}",
                            stream.local_addr().ok()
                        );
                    }
                }
                let _ = stream.set_nodelay(true);
                crate::transport::net_bypass::tune_tcp_stream_buffers(&stream, 4 * 1024 * 1024);
                let tx = tx.clone();
                readers.spawn(async move {
                    if let Err(error) = read_lane(stream, &key, &tx).await {
                        let _ = tx.send(Err(error)).await;
                    }
                });
            }
            Ok::<_, std::io::Error>(())
        };
        tokio::select! {
            _ = context.cancelled() => bail!("file transfer task cancelled"),
            reason = wait_channel_closed(&mut channel_events) => {
                bail!("control channel closed while waiting for phone to connect MiExpress TCP channel: {reason}");
            }
            result = timeout(SETUP_TIMEOUT, setup) => result.with_context(|| format!("timed out waiting for phone to connect MiExpress TCP channel (check Windows Firewall / proxy / AP isolation; peers={allowed_peers:?})"))??,
        }
        tracing::info!("[mishare receive] MiExpress TCP connected: lanes={LANES}");
        Ok(Self {
            chunks,
            _readers: readers,
        })
    }
}

async fn wait_channel_closed(events: &mut broadcast::Receiver<ChannelEvent>) -> String {
    loop {
        match events.recv().await {
            Ok(ChannelEvent::Closed(reason)) => return reason,
            Ok(ChannelEvent::Data(_)) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => {
                return "channel event stream closed".into();
            }
        }
    }
}

async fn read_lane(
    mut stream: TcpStream,
    key: &[u8; 16],
    tx: &mpsc::Sender<Result<FileChunk>>,
) -> Result<()> {
    let cipher = express::new_cipher(key)?;
    let mut header = [0u8; 10];
    let mut nonce_tag = [0u8; 28];
    while stream.read(&mut header[..1]).await? != 0 {
        stream.read_exact(&mut header[1..]).await?;
        let length = u32::from_be_bytes(header[6..].try_into()?) as usize;
        ensure!(
            (30..=MAX_TCP_BODY).contains(&length),
            "invalid MiExpress TCP packet length"
        );
        stream.read_exact(&mut nonce_tag).await?;
        let nonce: [u8; 12] = nonce_tag[..12].try_into()?;
        let tag: [u8; 16] = nonce_tag[12..28].try_into()?;
        let mut body = vec![0u8; length - 28];
        stream.read_exact(&mut body).await?;
        let chunk = express::decode_tcp_in_place(&cipher, &nonce, &tag, body)?;
        if tx.send(Ok(chunk)).await.is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn finalize_received_file_deduplicates_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("hyperclix-flat-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).await.unwrap();

        let write_tmp = |name: &str, body: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            p
        };

        let p0 = finalize_received_file(&dir, &write_tmp(".t0.partial", b"first"), "photo.jpg")
            .await
            .unwrap();
        let p1 = finalize_received_file(&dir, &write_tmp(".t1.partial", b"second"), "photo.jpg")
            .await
            .unwrap();
        let p2 = finalize_received_file(&dir, &write_tmp(".t2.partial", b"third"), "photo.jpg")
            .await
            .unwrap();
        assert_eq!(p0.file_name().unwrap(), "photo.jpg");
        assert_eq!(p1.file_name().unwrap(), "photo (1).jpg");
        assert_eq!(p2.file_name().unwrap(), "photo (2).jpg");
        assert_eq!(std::fs::read(&p0).unwrap(), b"first");
        assert_eq!(std::fs::read(&p1).unwrap(), b"second");
        assert_eq!(std::fs::read(&p2).unwrap(), b"third");

        let r0 = finalize_received_file(&dir, &write_tmp(".r0.partial", b"a"), "README")
            .await
            .unwrap();
        let r1 = finalize_received_file(&dir, &write_tmp(".r1.partial", b"b"), "README")
            .await
            .unwrap();
        assert_eq!(r0.file_name().unwrap(), "README");
        assert_eq!(r1.file_name().unwrap(), "README (1)");

        let d0 = finalize_received_file(&dir, &write_tmp(".d0.partial", b"x"), ".env")
            .await
            .unwrap();
        let d1 = finalize_received_file(&dir, &write_tmp(".d1.partial", b"y"), ".env")
            .await
            .unwrap();
        assert_eq!(d0.file_name().unwrap(), ".env");
        assert_eq!(d1.file_name().unwrap(), ".env (1)");

        let _ = fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn create_new_fallback_never_overwrites_existing_file() {
        let dir = std::env::temp_dir().join(format!("mhc-createnew-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).await.unwrap();

        let existing = dir.join("doc.txt");
        std::fs::write(&existing, b"original").unwrap();
        let tmp = dir.join(".tmp.partial");
        std::fs::write(&tmp, b"incoming").unwrap();

        // Already exists -> returns false without touching either file.
        assert!(!finalize_with_create_new(&tmp, &existing).await.unwrap());
        assert_eq!(std::fs::read(&existing).unwrap(), b"original");
        assert!(tmp.exists());

        // Fresh target -> copies content and removes temp file.
        let fresh = dir.join("doc (1).txt");
        assert!(finalize_with_create_new(&tmp, &fresh).await.unwrap());
        assert_eq!(std::fs::read(&fresh).unwrap(), b"incoming");
        assert!(!tmp.exists());

        let _ = fs::remove_dir_all(&dir).await;
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn finalize_received_file_writes_zone_identifier_on_ntfs() {
        let dir = std::env::temp_dir().join(format!("mhc-motw-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).await.unwrap();
        let tmp = dir.join(".m.partial");
        std::fs::write(&tmp, b"MZ-dummy").unwrap();
        let dest = finalize_received_file(&dir, &tmp, "sample.bin")
            .await
            .unwrap();
        let mut ads = dest.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        if let Ok(text) = std::fs::read_to_string(PathBuf::from(ads)) {
            assert!(text.contains("ZoneId=3"), "unexpected MOTW: {text}");
        }
        let _ = fs::remove_dir_all(&dir).await;
    }

    #[test]
    fn uuid_partial_name_matches_only_exact_staging_files() {
        let valid = format!(".{}.partial", Uuid::new_v4());
        assert!(is_uuid_partial_name(&valid));
        assert!(!is_uuid_partial_name("notes.partial"));
        assert!(!is_uuid_partial_name(".notes.partial"));
        assert!(!is_uuid_partial_name(&format!(
            "{}.partial",
            Uuid::new_v4()
        )));
        assert!(!is_uuid_partial_name(&format!(".{}.tmp", Uuid::new_v4())));
    }

    #[test]
    fn cleanup_stale_partial_files_respects_pattern_and_age() {
        let dir = std::env::temp_dir().join(format!("mhc-partial-{}", Uuid::new_v4()));
        let sub = dir.join("HyperClix-12345");
        std::fs::create_dir_all(&sub).unwrap();

        let p_root = dir.join(format!(".{}.partial", Uuid::new_v4()));
        let p_sub = sub.join(format!(".{}.partial", Uuid::new_v4()));
        let user_file = dir.join("draft.partial");
        std::fs::write(&p_root, b"1").unwrap();
        std::fs::write(&p_sub, b"2").unwrap();
        std::fs::write(&user_file, b"keep").unwrap();

        // With a 1-hour threshold, newly created staging files are preserved.
        assert_eq!(
            cleanup_stale_partial_files(&dir, Duration::from_secs(3600)),
            0
        );
        assert!(p_root.exists());
        assert!(p_sub.exists());
        assert!(user_file.exists());

        // With zero threshold, only UUID partial files are removed (user file stays).
        assert_eq!(cleanup_stale_partial_files(&dir, Duration::ZERO), 2);
        assert!(!p_root.exists());
        assert!(!p_sub.exists());
        assert!(user_file.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_disk_space_against_boundaries() {
        let r = 64 * 1024 * 1024;
        assert!(check_disk_space_against(0, 0, r).is_ok());
        assert!(check_disk_space_against(100, 100 + r, r).is_ok());
        assert!(check_disk_space_against(100, 99 + r, r).is_err());
        assert!(check_disk_space_against(u64::MAX, 1024, r).is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn available_disk_space_reports_positive_bytes() {
        let free = available_disk_space(&std::env::temp_dir()).expect("disk free bytes");
        assert!(free > 0);
    }
}

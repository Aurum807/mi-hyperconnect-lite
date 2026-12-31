//! Safe GitHub Releases update checker & downloader with China mirror support.
//!
//! Uses only HTTPS origins restricted to the official repository and configured
//! mirror host (`gh-proxy.com`). Release archives are streamed to a `.part`
//! file, hashed with SHA-256, and verified against `SHA256SUMS.txt` before
//! being moved to their final destination.
use crate::Result;
pub use crate::config::UpdateSource;
use anyhow::{Context, bail, ensure};
use reqwest::{Client, Url, redirect};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::io::AsyncWriteExt;

pub const GITHUB_REPO: &str = "Aurum807/mi-hyperconnect-lite";
pub const GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/Aurum807/mi-hyperconnect-lite/releases/latest";
pub const GITHUB_ARM64_RELEASES_API: &str =
    "https://api.github.com/repos/Aurum807/mi-hyperconnect-lite/releases?per_page=20";
pub const ARM64_RELEASE_TAG_PREFIX: &str = "arm64-v";
pub const GITHUB_RELEASES_PAGE: &str =
    "https://github.com/Aurum807/mi-hyperconnect-lite/releases/latest";
pub const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/";
pub const ALLOWED_HTML_PREFIX: &str = "https://github.com/Aurum807/mi-hyperconnect-lite/releases/";
pub const MIRROR_HOST: &str = "gh-proxy.com";
pub const MIRROR_PREFIX: &str = "https://gh-proxy.com/";

const MAX_API_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: usize = 128 * 1024;
const MAX_ASSET_BYTES: u64 = 200 * 1024 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(12);
/// Short probe timeout for the direct-GitHub checksum fetch in mirror mode:
/// mirror users often cannot reach GitHub at all, so fail fast (and refuse
/// the download) instead of stalling the download UI for the full
/// `CHECK_TIMEOUT`. The checksum is never fetched from the mirror itself:
/// a mirror that could replace both the archive and `SHA256SUMS.txt` would
/// make the verification meaningless.
const DIRECT_CHECKSUM_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
const ALLOWED_DOWNLOAD_PATH_PREFIX: &str = "/Aurum807/mi-hyperconnect-lite/releases/download/";
const ALLOWED_API_PATH: &str = "/repos/Aurum807/mi-hyperconnect-lite/releases/latest";
const ALLOWED_RELEASES_LIST_PATH: &str = "/repos/Aurum807/mi-hyperconnect-lite/releases";
const ALLOWED_RELEASES_LIST_QUERY: &str = "per_page=20";

const ALLOWED_HTTPS_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    MIRROR_HOST,
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub name: String,
    pub body: String,
    pub published_at: String,
    pub html_url: String,
    pub asset: Option<ReleaseAsset>,
    pub checksums_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate { current: String },
    UpdateAvailable(ReleaseInfo),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadResult {
    pub path: PathBuf,
    pub sha256: String,
    pub verified: bool,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseDto {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAssetDto>,
}

#[derive(Debug, Deserialize)]
struct GithubAssetDto {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Platform archive uploaded by GitHub Actions release workflow.
pub fn expected_asset_name_for(os: &str, arch: &str) -> &'static str {
    match (os, arch) {
        ("windows", "x86_64") => "mi-hyperconnect-win64.zip",
        ("windows", "aarch64") => "mi-hyperconnect-win-arm64.zip",
        ("linux", "x86_64") => "mi-hyperconnect-linux-x86_64.tar.gz",
        ("linux", "aarch64") => "mi-hyperconnect-linux-aarch64.tar.gz",
        ("windows", _) => "mi-hyperconnect-win64.zip",
        _ => "mi-hyperconnect-linux-x86_64.tar.gz",
    }
}

/// Platform archive for the currently running binary's OS and CPU architecture.
pub fn expected_asset_name() -> &'static str {
    expected_asset_name_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Parses a stable `major.minor.patch` version string (with optional leading `v`/`V`).
/// Rejects empty strings, extra components, and pre-release/build suffixes so updates
/// never accidentally jump onto untrusted or pre-release versions.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    let core = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parse_numeric_part(parts.next()?)?;
    let minor = parse_numeric_part(parts.next()?)?;
    let patch = parse_numeric_part(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn parse_numeric_part(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    // The public update feed still offers stable builds only.
    parse_semver(latest).is_some() && newer_local_build(latest, current)
}

/// Local launches can be prereleases. Build metadata never changes precedence.
pub fn newer_local_build(candidate: &str, running: &str) -> bool {
    let parse = |v: &str| semver::Version::parse(v.trim().trim_start_matches(['v', 'V']));
    match (parse(candidate), parse(running)) {
        (Ok(next), Ok(old)) => next.cmp_precedence(&old).is_gt(),
        _ => false,
    }
}

/// Returns `true` when two local versions have identical semver precedence
/// (ignoring build metadata).
pub fn same_local_version(candidate: &str, running: &str) -> bool {
    let parse = |v: &str| semver::Version::parse(v.trim().trim_start_matches(['v', 'V']));
    match (parse(candidate), parse(running)) {
        (Ok(next), Ok(old)) => next.cmp_precedence(&old).is_eq(),
        _ => false,
    }
}

fn is_allowed_host(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    ALLOWED_HTTPS_HOSTS.contains(&lower.as_str())
}

fn is_safe_asset_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && !name.contains("..")
        && name != "."
}

/// Validates a GitHub release/API URL and optionally prefixes it with the China mirror.
///
/// The raw URL is parsed first and checked component by component (HTTPS only,
/// no credentials, no explicit port, exact API path or download path prefix).
/// Raw `..`, any `%2e` (covering `%2e%2e` and the mixed `.%2e` / `%2e.`
/// forms), double-encoded `%252e`, and backslashes are rejected before
/// parsing (or an upstream mirror proxy) can decode/normalize them into
/// dot segments, so path traversal cannot smuggle a different repository
/// past the prefix check. Legitimate release asset URLs (e.g.
/// `mi-hyperconnect-win64.zip`, `SHA256SUMS.txt`) contain none of these.
/// The normalized `parsed.as_str()` is what gets used/mirrored.
pub fn apply_source_url(raw_github_url: &str, source: UpdateSource) -> Result<String> {
    let parsed = Url::parse(raw_github_url)
        .with_context(|| format!("拒绝访问不受信任的更新地址：{raw_github_url}"))?;
    let lower_raw = raw_github_url.to_ascii_lowercase();
    let host = parsed.host_str().unwrap_or_default();
    let is_valid = parsed.scheme() == "https"
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none()
        && !raw_github_url.contains("..")
        && !lower_raw.contains("%2e")
        && !lower_raw.contains("%252e")
        && !raw_github_url.contains('\\')
        && parsed
            .path_segments()
            .is_some_and(|mut segs| !segs.any(|s| s == "." || s == ".."))
        && ((host == "api.github.com"
            && parsed.path() == ALLOWED_API_PATH
            && parsed.query().is_none())
            || (host == "api.github.com"
                && parsed.path() == ALLOWED_RELEASES_LIST_PATH
                && parsed.query() == Some(ALLOWED_RELEASES_LIST_QUERY))
            || (host == "github.com" && parsed.path().starts_with(ALLOWED_DOWNLOAD_PATH_PREFIX)));
    ensure!(is_valid, "拒绝访问不受信任的更新地址：{raw_github_url}");
    let url = match source {
        UpdateSource::GitHub => parsed.as_str().to_owned(),
        UpdateSource::Mirror => format!("{MIRROR_PREFIX}{}", parsed.as_str()),
    };
    ensure!(is_allowed_host(&url), "更新地址校验失败：{url}");
    Ok(url)
}

/// Strictly validate a GitHub Releases HTML URL before exposing it to the UI
/// "浏览器打开" button, rejecting traversal segments and credentials (N-02).
pub fn is_safe_release_html_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    let lower_raw = raw.to_ascii_lowercase();
    parsed.scheme() == "https"
        && parsed.host_str() == Some("github.com")
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none()
        && !raw.contains("..")
        && !lower_raw.contains("%2e")
        && !lower_raw.contains("%252e")
        && !raw.contains('\\')
        && parsed
            .path_segments()
            .is_some_and(|mut segs| !segs.any(|s| s == "." || s == ".."))
        && parsed.as_str().starts_with(ALLOWED_HTML_PREFIX)
}

fn parse_release_dto(
    dto: GithubReleaseDto,
    preferred_asset: &str,
    allow_arm64_tag: bool,
) -> Option<(ReleaseInfo, (u64, u64, u64), bool)> {
    if dto.draft || dto.prerelease {
        return None;
    }
    let trimmed = dto.tag_name.trim();
    let (is_arm64_channel, version_part) = if allow_arm64_tag {
        if let Some(rest) = trimmed.strip_prefix(ARM64_RELEASE_TAG_PREFIX) {
            (true, rest)
        } else {
            (false, trimmed)
        }
    } else {
        (false, trimmed)
    };
    let (maj, min, pat) = parse_semver(version_part)?;
    let version = format!("{maj}.{min}.{pat}");
    let tag = if is_arm64_channel {
        format!("{ARM64_RELEASE_TAG_PREFIX}{version}")
    } else {
        format!("v{version}")
    };
    if trimmed != tag && (is_arm64_channel || !trimmed.eq_ignore_ascii_case(&tag)) {
        return None;
    }
    let html_url = dto
        .html_url
        .filter(|u| is_safe_release_html_url(u))
        .unwrap_or_else(|| GITHUB_RELEASES_PAGE.to_owned());

    let expected_download_prefix = format!("{ALLOWED_DOWNLOAD_PREFIX}{tag}/");
    let asset = dto
        .assets
        .iter()
        .find(|a| {
            a.name == preferred_asset
                && is_safe_asset_filename(&a.name)
                && a.browser_download_url == format!("{expected_download_prefix}{}", a.name)
        })
        .map(|a| ReleaseAsset {
            name: a.name.clone(),
            url: a.browser_download_url.clone(),
            size: a.size,
        });

    let checksums_url = dto
        .assets
        .iter()
        .find(|a| {
            a.name == "SHA256SUMS.txt"
                && a.browser_download_url == format!("{expected_download_prefix}SHA256SUMS.txt")
        })
        .map(|a| a.browser_download_url.clone());

    let published_at = dto
        .published_at
        .unwrap_or_default()
        .chars()
        .take(10)
        .collect();

    Some((
        ReleaseInfo {
            tag: tag.clone(),
            version,
            name: dto.name.filter(|s| !s.trim().is_empty()).unwrap_or(tag),
            body: dto.body.unwrap_or_default().trim().to_owned(),
            published_at,
            html_url,
            asset,
            checksums_url,
        },
        (maj, min, pat),
        is_arm64_channel,
    ))
}

fn parse_release_json(bytes: &[u8], preferred_asset: &str) -> Result<Option<ReleaseInfo>> {
    let dto: GithubReleaseDto =
        serde_json::from_slice(bytes).context("解析 GitHub Release JSON 失败")?;
    Ok(parse_release_dto(dto, preferred_asset, false).map(|(info, _, _)| info))
}

/// Independent Windows ARM64 update feed parser.
/// Selects the highest stable release (`arm64-vX.Y.Z` preferred over `vX.Y.Z` on ties)
/// that ships BOTH the requested ARM64 archive and `SHA256SUMS.txt` from the official repo.
pub fn parse_arm64_releases_json(
    bytes: &[u8],
    preferred_asset: &str,
) -> Result<Option<ReleaseInfo>> {
    let dtos: Vec<GithubReleaseDto> =
        serde_json::from_slice(bytes).context("解析 GitHub Releases 列表 JSON 失败")?;
    type Arm64Candidate = (ReleaseInfo, ((u64, u64, u64), bool));
    let mut best: Option<Arm64Candidate> = None;
    for dto in dtos {
        let Some((info, ver, is_arm64_channel)) = parse_release_dto(dto, preferred_asset, true)
        else {
            continue;
        };
        if info.asset.is_none() || info.checksums_url.is_none() {
            continue;
        }
        let rank = (ver, is_arm64_channel);
        if best.as_ref().is_none_or(|(_, best_rank)| rank > *best_rank) {
            best = Some((info, rank));
        }
    }
    Ok(best.map(|(info, _)| info))
}

/// Parses a `sha256sum` formatted manifest and returns the lowercase 64-char hex
/// digest matching `target_filename` (supports optional `*` binary marker).
pub fn parse_sha256sums(text: &str, target_filename: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        let clean_name = name.strip_prefix('*').unwrap_or(name);
        if clean_name == target_filename
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn redirect_policy() -> redirect::Policy {
    redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        if is_allowed_host(attempt.url().as_str()) {
            attempt.follow()
        } else {
            attempt.error("blocked redirect to untrusted update origin")
        }
    })
}

/// Updater-side proxy policy on top of the shared Windows registry probe
/// ([`crate::common::windows_system_proxy`]): mirror downloads never use a
/// system proxy, and explicit `*_PROXY` environment variables are left for
/// reqwest to honour itself instead of being overridden here.
fn detect_system_proxy(source: UpdateSource) -> Option<String> {
    if source == UpdateSource::Mirror {
        return None;
    }
    if std::env::var_os("HTTPS_PROXY").is_some()
        || std::env::var_os("https_proxy").is_some()
        || std::env::var_os("ALL_PROXY").is_some()
        || std::env::var_os("all_proxy").is_some()
    {
        return None;
    }
    crate::common::windows_system_proxy()
}

/// Shared client defaults for every update request: HTTPS-only, redirect
/// host allowlist, user agent, and the detected system proxy (if any).
fn apply_client_defaults(
    builder: reqwest::ClientBuilder,
    source: UpdateSource,
) -> reqwest::ClientBuilder {
    let mut builder = builder
        .https_only(true)
        .redirect(redirect_policy())
        .user_agent(format!(
            "MiHyperConnectLite/{} ({}-{})",
            crate::APP_VERSION,
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    if let Some(proxy_url) = detect_system_proxy(source)
        && let Ok(proxy) = reqwest::Proxy::all(&proxy_url)
    {
        builder = builder.proxy(proxy);
    }
    builder
}

/// Client with a total request timeout, for the small API check and
/// `SHA256SUMS.txt` fetches.
fn build_client(timeout: Duration, source: UpdateSource) -> Result<Client> {
    apply_client_defaults(Client::builder(), source)
        .connect_timeout(timeout.min(Duration::from_secs(10)))
        .timeout(timeout)
        .build()
        .context("创建更新检查 HTTP 客户端失败")
}

/// Client for streaming the release asset. Deliberately has no total
/// `.timeout(...)`: a slow link must not abort a large download partway.
/// Only connection establishment and per-read stalls are bounded.
fn build_download_client(source: UpdateSource) -> Result<Client> {
    apply_client_defaults(Client::builder(), source)
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .read_timeout(DOWNLOAD_READ_TIMEOUT)
        .build()
        .context("创建下载 HTTP 客户端失败")
}

/// Resolves once `cancel` is set, polling every 100 ms. Used with
/// `tokio::select!` so blocking network waits stay cancellable even though
/// the public API only carries an `Arc<AtomicBool>`.
async fn wait_cancelled(cancel: &AtomicBool) {
    loop {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn read_limited(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length() {
        ensure!(
            len <= max_bytes as u64,
            "响应大小超出安全上限（{len} bytes）"
        );
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.context("读取更新响应失败")? {
        ensure!(
            out.len()
                .checked_add(chunk.len())
                .is_some_and(|n| n <= max_bytes),
            "响应大小超出安全上限"
        );
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// One `SHA256SUMS.txt` fetch from `source` (total timeout `timeout`),
/// extracting the expected digest for `asset_name`.
async fn fetch_expected_sha_once(
    sums_url: &str,
    source: UpdateSource,
    asset_name: &str,
    timeout: Duration,
) -> Result<String> {
    let client = build_client(timeout, source)?;
    let resp = client
        .get(sums_url)
        .send()
        .await
        .context("下载 SHA256SUMS.txt 校验文件失败")?;
    if !resp.status().is_success() {
        bail!("下载校验文件返回状态码 {}", resp.status());
    }
    let raw_bytes = read_limited(resp, MAX_CHECKSUM_BYTES).await?;
    let text = String::from_utf8_lossy(&raw_bytes);
    parse_sha256sums(&text, asset_name)
        .with_context(|| format!("SHA256SUMS.txt 中未找到 {asset_name} 的校验值"))
}

/// Cancellable wrapper around [`fetch_expected_sha_once`]. If cancellation
/// wins, the in-flight fetch future is dropped, abandoning the request and
/// its response; neither is reused afterwards, so no cancel-safety concern.
async fn fetch_expected_sha(
    sums_raw: &str,
    source: UpdateSource,
    asset_name: &str,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<String> {
    let sums_url = apply_source_url(sums_raw, source)?;
    tokio::select! {
        biased;
        _ = wait_cancelled(cancel) => bail!("已取消下载"),
        result = fetch_expected_sha_once(&sums_url, source, asset_name, timeout) => result,
    }
}

/// Normalizes an expected release version or release tag handed to the
/// self-installer into canonical `major.minor.patch` form without relaxing
/// semver or architecture isolation rules.
///
/// Accepts `X.Y.Z` and `vX.Y.Z` / `VX.Y.Z` on all architectures, and accepts
/// `arm64-vX.Y.Z` ONLY when `allow_arm64_tag` is `true` (Windows ARM64).
pub fn normalize_install_expected_version_for(
    expected_version: &str,
    allow_arm64_tag: bool,
) -> Option<String> {
    let trimmed = expected_version.trim();
    let core = if allow_arm64_tag {
        if let Some(rest) = trimmed.strip_prefix(ARM64_RELEASE_TAG_PREFIX) {
            // Require bare `X.Y.Z` immediately after `arm64-v` (reject `arm64-vv2.7.1`).
            if rest.starts_with(['v', 'V']) {
                return None;
            }
            rest
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    let (maj, min, pat) = parse_semver(core)?;
    Some(format!("{maj}.{min}.{pat}"))
}

/// Validates the `--version` stdout reported by an extracted update binary
/// against a canonical `major.minor.patch` expected version.
pub fn verify_reported_binary_version(reported_stdout: &str, clean_ver: &str) -> Result<()> {
    let reported = reported_stdout.trim();
    let expected_line = format!("mi-hyperconnect {clean_ver}");
    ensure!(
        reported == expected_line || reported == clean_ver,
        "新版程序版本号校验不匹配（预期 {expected_line}，实际 {reported}）"
    );
    Ok(())
}

/// Resolves the update API URL, expected archive name, and feed mode for a
/// given `(target_os, target_arch, source)` tuple so GitHub Direct and China
/// Mirror share identical architecture selection rules.
pub fn select_update_endpoint(
    target_os: &str,
    target_arch: &str,
    source: UpdateSource,
) -> Result<(String, &'static str, bool)> {
    let is_arm64_win = target_os == "windows" && target_arch == "aarch64";
    let api_raw = if is_arm64_win {
        GITHUB_ARM64_RELEASES_API
    } else {
        GITHUB_RELEASES_API
    };
    let resolved_url = apply_source_url(api_raw, source)?;
    let asset_name = expected_asset_name_for(target_os, target_arch);
    Ok((resolved_url, asset_name, is_arm64_win))
}

async fn fetch_release_once(
    source: UpdateSource,
    preferred_asset: &str,
) -> Result<Option<ReleaseInfo>> {
    let (url, _, is_arm64_win) =
        select_update_endpoint(std::env::consts::OS, std::env::consts::ARCH, source)?;
    let client = build_client(CHECK_TIMEOUT, source)?;
    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .with_context(|| format!("连接更新源失败（{source:?}）"))?;
    if !resp.status().is_success() {
        bail!("更新服务返回状态码 {}", resp.status());
    }
    let bytes = read_limited(resp, MAX_API_BYTES).await?;
    if is_arm64_win {
        parse_arm64_releases_json(&bytes, preferred_asset)
    } else {
        parse_release_json(&bytes, preferred_asset)
    }
}

/// Checks GitHub Releases for a newer stable version.
/// Tries the user's preferred source first, then falls back to the alternate
/// source once if the primary request fails.
pub async fn check_for_updates(
    current_version: &str,
    preferred: UpdateSource,
) -> Result<CheckOutcome> {
    let asset_name = expected_asset_name();
    let fallback = match preferred {
        UpdateSource::GitHub => UpdateSource::Mirror,
        UpdateSource::Mirror => UpdateSource::GitHub,
    };
    let info_opt = match fetch_release_once(preferred, asset_name).await {
        Ok(res) => res,
        Err(first_err) => {
            tracing::warn!(
                "update check via {preferred:?} failed ({first_err:#}); trying fallback {fallback:?}"
            );
            fetch_release_once(fallback, asset_name)
                .await
                .map_err(|second_err| {
                    anyhow::anyhow!("主源与备用源均失败：{first_err:#} / {second_err:#}")
                })?
        }
    };

    let current_clean = parse_semver(current_version)
        .map(|(a, b, c)| format!("{a}.{b}.{c}"))
        .unwrap_or_else(|| current_version.trim_start_matches(['v', 'V']).to_owned());

    match info_opt {
        Some(info) if is_newer_version(&info.version, &current_clean) => {
            Ok(CheckOutcome::UpdateAvailable(info))
        }
        _ => Ok(CheckOutcome::UpToDate {
            current: current_clean,
        }),
    }
}

/// Where and how `SHA256SUMS.txt` may be fetched for a download.
///
/// The fetch source is always the official GitHub direct origin, in both
/// download modes: in mirror mode the archive comes from the mirror, so
/// taking the checksum from that same mirror would let a compromised
/// mirror forge the archive and its checksum together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChecksumFetchPlan<'a> {
    sums_url: &'a str,
    fetch_source: UpdateSource,
    timeout: Duration,
}

/// Decides the checksum policy before any directory is created or any
/// network request is made. A release without `SHA256SUMS.txt` is refused
/// in both modes — an unverified archive must never reach disk. Mirror
/// mode only shortens the official-direct probe timeout; it never changes
/// the checksum's origin.
fn decide_checksum_policy(
    source: UpdateSource,
    checksums_url: Option<&str>,
) -> Result<ChecksumFetchPlan<'_>> {
    let Some(sums_url) = checksums_url else {
        bail!("该版本未提供 SHA256SUMS.txt 校验文件，已拒绝未经校验的安装包下载");
    };
    let timeout = match source {
        UpdateSource::GitHub => CHECK_TIMEOUT,
        UpdateSource::Mirror => DIRECT_CHECKSUM_PROBE_TIMEOUT,
    };
    Ok(ChecksumFetchPlan {
        sums_url,
        fetch_source: UpdateSource::GitHub,
        timeout,
    })
}

/// Maps the outcome of the official-direct checksum fetch to the download
/// decision. There is deliberately no mirror fallback: if the official
/// checksum cannot be fetched in mirror mode, the download is refused and
/// the user is told to switch to the official direct source or retry
/// later. Cancellation is passed through untouched so it is never
/// misreported as a checksum failure.
fn decide_checksum_fetch_outcome(
    source: UpdateSource,
    cancelled: bool,
    fetched: Result<String>,
) -> Result<String> {
    match fetched {
        Ok(sha) => Ok(sha),
        Err(err) if cancelled => Err(err),
        Err(err) if source == UpdateSource::Mirror => Err(err.context(
            "镜像模式下无法从官方直连源获取 SHA256SUMS.txt 校验文件，\
             已拒绝回退到镜像站拉取校验文件；请切换为官方直连源或稍后重试",
        )),
        Err(err) => Err(err),
    }
}

/// Downloads the release asset for the current platform into `dest_dir`,
/// verifies its SHA-256 against `SHA256SUMS.txt` fetched from the official
/// GitHub origin (required in both download modes), and atomically
/// finalizes it. Without a checksum file, or if the official checksum
/// fetch fails, the download is refused before anything is written.
pub async fn download_release_asset<F>(
    info: &ReleaseInfo,
    source: UpdateSource,
    dest_dir: &Path,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<DownloadResult>
where
    F: FnMut(DownloadProgress) + Send,
{
    let asset = info
        .asset
        .as_ref()
        .context("当前版本未提供适用于本系统的安装包")?;
    ensure!(
        is_safe_asset_filename(&asset.name),
        "安装包文件名不合法：{}",
        asset.name
    );
    ensure!(
        asset.size <= MAX_ASSET_BYTES,
        "安装包体积超出安全限制（{} bytes）",
        asset.size
    );

    // Checksum policy first, before creating the destination directory or
    // touching the network: a release without SHA256SUMS.txt is refused in
    // both modes, so an unverified archive never reaches disk and no
    // `.part` file is left behind.
    let checksum_plan = decide_checksum_policy(source, info.checksums_url.as_deref())?;

    tokio::fs::create_dir_all(dest_dir)
        .await
        .context("创建下载目录失败")?;

    let client = build_download_client(source)?;
    let asset_url = apply_source_url(&asset.url, source)?;

    // Fetch SHA256SUMS.txt from the official GitHub origin only (the plan's
    // fetch source is GitHub in both modes), so a compromised mirror cannot
    // forge both the archive and its checksum. In mirror mode this is a
    // short direct probe: if it fails, the download is refused rather than
    // falling back to the same mirror for the checksum. Cancellation during
    // the fetch (handled inside `fetch_expected_sha` via `wait_cancelled`)
    // is passed through as-is. No `.part` file exists yet at this stage, so
    // failures here (including cancellation) have nothing to clean up.
    let fetched = fetch_expected_sha(
        checksum_plan.sums_url,
        checksum_plan.fetch_source,
        &asset.name,
        &cancel,
        checksum_plan.timeout,
    )
    .await;
    let expected_sha =
        decide_checksum_fetch_outcome(source, cancel.load(Ordering::Acquire), fetched)?;

    let final_path = dest_dir.join(format!("{}-{}", info.tag, asset.name));
    // Random suffix so concurrent downloads of the same asset never share
    // (and truncate/delete) each other's temporary file.
    let part_path = dest_dir.join(format!(
        "{}-{}.{}.part",
        info.tag,
        asset.name,
        uuid::Uuid::new_v4().simple()
    ));

    // Cancellable while connecting / waiting for response headers. Dropping
    // the `send()` future abandons the request; no `.part` file exists yet.
    let mut resp = tokio::select! {
        biased;
        _ = wait_cancelled(&cancel) => bail!("已取消下载"),
        resp = client.get(&asset_url).send() => {
            resp.context("连接安装包下载地址失败")?
        }
    };
    if !resp.status().is_success() {
        bail!("下载安装包返回状态码 {}", resp.status());
    }

    let total = resp.content_length().unwrap_or(asset.size);
    if total > MAX_ASSET_BYTES {
        bail!("安装包体积超出安全限制（{total} bytes）");
    }

    let mut file = match tokio::fs::File::create(&part_path).await {
        Ok(file) => file,
        Err(err) => {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(err).context("创建临时下载文件失败");
        }
    };

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;

    // From here on the `.part` file exists: every error path below deletes
    // it (streaming/cancel here, SHA mismatch and rename failure further
    // down) before returning. Cancellation is polled while waiting for
    // each chunk; if it wins, the `resp.chunk()` future is dropped
    // mid-poll. reqwest does not document `chunk()` as cancel-safe (a
    // partially polled frame could be lost), but that is irrelevant here
    // because `resp` is abandoned entirely and the `.part` file deleted
    // on any error; the download is never resumed from this response.
    let stream_res: Result<()> = async {
        loop {
            let chunk = tokio::select! {
                biased;
                _ = wait_cancelled(&cancel) => bail!("已取消下载"),
                chunk = resp.chunk() => chunk.context("下载数据中断")?,
            };
            let Some(chunk) = chunk else {
                break;
            };
            if cancel.load(Ordering::Acquire) {
                bail!("已取消下载");
            }
            downloaded = downloaded
                .checked_add(chunk.len() as u64)
                .context("下载字节数溢出")?;
            ensure!(downloaded <= MAX_ASSET_BYTES, "安装包体积超出安全限制");
            hasher.update(&chunk);
            file.write_all(&chunk).await.context("写入临时文件失败")?;
            on_progress(DownloadProgress { downloaded, total });
        }
        file.flush().await.context("刷新临时文件失败")?;
        Ok(())
    }
    .await;

    drop(file);
    if let Err(err) = stream_res {
        let _ = tokio::fs::remove_file(&part_path).await;
        return Err(err);
    }

    let actual_sha = hex::encode(hasher.finalize());
    // `expected_sha` is mandatory (see `decide_checksum_policy`), so a
    // successful download is always verified; a mismatch deletes the
    // `.part` file and refuses to finalize.
    if !actual_sha.eq_ignore_ascii_case(&expected_sha) {
        let _ = tokio::fs::remove_file(&part_path).await;
        bail!("SHA-256 校验失败，已删除临时文件（期望 {expected_sha}，实际 {actual_sha}）");
    }

    if tokio::fs::try_exists(&final_path).await.unwrap_or(false) {
        let _ = tokio::fs::remove_file(&final_path).await;
    }
    if let Err(err) = tokio::fs::rename(&part_path, &final_path).await {
        let _ = tokio::fs::remove_file(&part_path).await;
        return Err(err).context("保存安装包文件失败");
    }

    Ok(DownloadResult {
        path: final_path,
        sha256: actual_sha,
        // Always true on success: downloads without an official checksum
        // are refused before anything is written. The field is kept so
        // existing callers do not change.
        verified: true,
    })
}

/// Extract a downloaded SHA-256-verified release archive and spawn a detached
/// helper script that stops the running app (exact executable path only),
/// backs the old executable up to `<exe>.bak`, replaces it, and relaunches
/// the new version (Windows only). The backup and stage directory are deleted
/// only after the new version is confirmed running; on any failure the script
/// restores `.bak`, relaunches the old version, keeps the stage directory for
/// manual recovery, shows a MessageBox, and logs every step to
/// `%LOCALAPPDATA%\aurum807\mi-hyperconnect-lite\data\logs\updater-apply.log`.
#[cfg(target_os = "windows")]
pub fn launch_self_install(zip_path: &Path, expected_version: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    let allow_arm64_tag = cfg!(all(target_os = "windows", target_arch = "aarch64"));
    let clean_ver = normalize_install_expected_version_for(expected_version, allow_arm64_tag)
        .ok_or_else(|| anyhow::anyhow!("无效的目标版本号：{expected_version}"))?;
    ensure!(
        zip_path.is_file(),
        "安装包文件不存在：{}",
        zip_path.display()
    );
    let current_exe = std::env::current_exe().context("无法获取当前程序路径")?;

    // Write-permission precheck on the install directory, while the old
    // version is still running: if the directory is not writable (e.g. the
    // exe lives under Program Files), fail here with a visible error instead
    // of letting the detached script kill the app and then fail to replace
    // it. The apply script repeats this probe before stopping anything.
    let target_dir = current_exe
        .parent()
        .context("无法确定当前程序所在目录")?
        .to_path_buf();
    {
        use std::io::Write as _;
        let probe = target_dir.join(format!(
            ".mi-hc-update-write-probe-{}.tmp",
            uuid::Uuid::new_v4().simple()
        ));
        let probe_result = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&probe)?;
            file.write_all(b"probe")
        })();
        let _ = std::fs::remove_file(&probe);
        probe_result.with_context(|| {
            format!(
                "当前程序所在目录无写权限，无法自动更新：{}。\
                 请将程序移到可写目录，或点击「打开文件夹」手动解压覆盖。",
                target_dir.display()
            )
        })?;
    }

    // Apply-script log: prefer the active resolved logs dir (supports portable/custom modes),
    // falling back to %LOCALAPPDATA%\aurum807\mi-hyperconnect-lite\data\logs, then temp.
    let log_path = crate::paths::try_logs_dir()
        .ok()
        .map(|dir| dir.join("updater-apply.log"))
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .filter(|local| !local.is_empty())
                .map(|local| {
                    PathBuf::from(local)
                        .join("aurum807")
                        .join("mi-hyperconnect-lite")
                        .join("data")
                        .join("logs")
                        .join("updater-apply.log")
                })
        })
        .unwrap_or_else(|| std::env::temp_dir().join("mi-hyperconnect-updater-apply.log"));

    let stage_dir =
        std::env::temp_dir().join(format!("mi-hc-update-{}-{}", clean_ver, std::process::id()));
    let _ = std::fs::remove_dir_all(&stage_dir);
    std::fs::create_dir_all(&stage_dir).context("创建更新临时目录失败")?;

    // Extract safely with ZipFile entry path validation (prevents zip-slip).
    let ps_extract = r#"
param([string]$Zip, [string]$Dest)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression.FileSystem
$destFull = [System.IO.Path]::GetFullPath($Dest).TrimEnd('\') + '\'
$archive = [System.IO.Compression.ZipFile]::OpenRead($Zip)
try {
    foreach ($entry in $archive.Entries) {
        if ([string]::IsNullOrEmpty($entry.Name)) { continue }
        $target = [System.IO.Path]::GetFullPath((Join-Path $destFull $entry.FullName))
        if (-not $target.StartsWith($destFull, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "Blocked unsafe archive entry: $($entry.FullName)"
        }
        $dir = Split-Path -Parent $target
        if (-not (Test-Path -LiteralPath $dir)) {
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
        }
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target, $true)
    }
} finally {
    $archive.Dispose()
}
"#;
    let extract_script = stage_dir.join("extract.ps1");
    // UTF-8 BOM for consistent PowerShell 5.1 script decoding alongside apply.ps1 (L-04).
    let mut extract_bytes = Vec::with_capacity(ps_extract.len() + 3);
    extract_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    extract_bytes.extend_from_slice(ps_extract.as_bytes());
    std::fs::write(&extract_script, extract_bytes).context("写入解压脚本失败")?;
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &extract_script.to_string_lossy(),
            "-Zip",
            &zip_path.to_string_lossy(),
            "-Dest",
            &stage_dir.to_string_lossy(),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("调用 PowerShell 解压更新包失败")?;
    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&stage_dir);
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("解压更新包失败：{}", stderr.trim());
    }

    let new_exe = find_exe_recursive(&stage_dir, "mi-hyperconnect.exe")
        .ok_or_else(|| anyhow::anyhow!("更新包内未找到 mi-hyperconnect.exe"))?;
    if let Some(expected_arch) = crate::pe::expected_native_pe_arch()
        && let Err(err) = verify_update_binary_arch(&new_exe, &current_exe, expected_arch)
    {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(err);
    }
    let ver_out = std::process::Command::new(&new_exe)
        .arg("--version")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("校验新版程序版本号失败")?;
    let reported = String::from_utf8_lossy(&ver_out.stdout);
    if !ver_out.status.success() || verify_reported_binary_version(&reported, &clean_ver).is_err() {
        let _ = std::fs::remove_dir_all(&stage_dir);
        anyhow::bail!(
            "新版程序版本号校验不匹配（预期 mi-hyperconnect {clean_ver}，实际 {}）",
            reported.trim()
        );
    }

    // Spawn detached replacer script outside stage_dir so it can clean up stage_dir after exit.
    // Atomic rollback chain: exact-path process stop -> .bak backup -> replace
    // -> verified start -> only then delete .bak and StageDir. Any failure
    // restores .bak, relaunches the old version, keeps StageDir, logs to
    // LogPath, and prompts with a MessageBox.
    let ps_apply = SELF_INSTALL_PS_SCRIPT;
    let apply_script = std::env::temp_dir().join(format!(
        "mi-hc-apply-{}-{}.ps1",
        clean_ver,
        std::process::id()
    ));
    // UTF-8 BOM so Windows PowerShell 5.1 decodes the Chinese MessageBox
    // text as UTF-8 instead of the system ANSI code page.
    let mut apply_bytes = Vec::with_capacity(ps_apply.len() + 3);
    apply_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    apply_bytes.extend_from_slice(ps_apply.as_bytes());
    std::fs::write(&apply_script, apply_bytes).with_context(|| {
        format!(
            "写入安装脚本失败（暂存目录已保留：{}）",
            stage_dir.display()
        )
    })?;
    let current_pid = std::process::id().to_string();
    let mut child = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
            &apply_script.to_string_lossy(),
            "-NewExe",
            &new_exe.to_string_lossy(),
            "-TargetExe",
            &current_exe.to_string_lossy(),
            "-StageDir",
            &stage_dir.to_string_lossy(),
            "-CurrentPid",
            &current_pid,
            "-LogPath",
            &log_path.to_string_lossy(),
            "-ZipPath",
            &zip_path.to_string_lossy(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .with_context(|| {
            format!(
                "启动自动安装脚本失败（暂存目录已保留：{}）",
                stage_dir.display()
            )
        })?;
    // Catch immediate PowerShell startup failures (e.g. policy/AV/console init)
    // before the update window closes itself.
    std::thread::sleep(Duration::from_millis(250));
    if let Ok(Some(status)) = child.try_wait() {
        anyhow::bail!(
            "自动安装脚本启动后立即退出（退出代码：{}），暂存目录已保留：{}，日志：{}",
            status
                .code()
                .map_or_else(|| "unknown".into(), |c| c.to_string()),
            stage_dir.display(),
            log_path.display()
        );
    }
    Ok(())
}

/// Verifies that the extracted update binary matches the expected native Windows PE
/// architecture and matches the currently running executable, preventing cross-arch overwrite.
pub fn verify_update_binary_arch(
    new_exe: &Path,
    current_exe: &Path,
    expected: crate::pe::PeBinaryArch,
) -> Result<()> {
    let new_arch = crate::pe::inspect_pe_file(new_exe)
        .with_context(|| format!("读取更新程序 PE 头失败：{}", new_exe.display()))?;
    ensure!(
        new_arch == expected,
        "更新包架构不匹配，已拒绝安装（预期 {}，更新包为 {}）",
        crate::pe::pe_machine_name(expected),
        crate::pe::pe_machine_name(new_arch)
    );
    if current_exe.is_file() {
        let cur_arch = crate::pe::inspect_pe_file(current_exe)
            .with_context(|| format!("读取当前程序 PE 头失败：{}", current_exe.display()))?;
        ensure!(
            cur_arch == new_arch,
            "禁止跨架构覆盖当前程序（当前为 {}，更新包为 {}）",
            crate::pe::pe_machine_name(cur_arch),
            crate::pe::pe_machine_name(new_arch)
        );
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn find_exe_recursive(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        {
            return Some(p);
        }
        if p.is_dir()
            && let Some(found) = find_exe_recursive(&p, name)
        {
            return Some(found);
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
pub fn launch_self_install(_zip_path: &Path, _expected_version: &str) -> Result<()> {
    anyhow::bail!("Linux 暂不支持自动覆盖安装，请点击「打开文件夹」解压替换二进制。")
}

#[cfg(windows)]
const SELF_INSTALL_PS_SCRIPT: &str = r#"
param([string]$NewExe, [string]$TargetExe, [string]$StageDir, [int]$CurrentPid, [string]$LogPath, [string]$ZipPath)
$ErrorActionPreference = "Continue"
$BakExe = "$TargetExe.bak"
$TargetDir = Split-Path -Parent $TargetExe
$script:BackedUp = $false

function Write-ApplyLog([string]$Message) {
    try {
        $logDir = Split-Path -Parent $LogPath
        if ($logDir -and -not (Test-Path -LiteralPath $logDir)) {
            New-Item -ItemType Directory -Path $logDir -Force | Out-Null
        }
        $stamp = Get-Date -Format "yyyy-MM-dd HH:mm:ss"
        Add-Content -LiteralPath $LogPath -Value "[$stamp] $Message" -Encoding UTF8
    } catch {
    }
}

function Show-ApplyError([string]$Message) {
    Write-ApplyLog "Showing error prompt: $Message"
    try {
        Add-Type -AssemblyName System.Windows.Forms
        [System.Windows.Forms.MessageBox]::Show($Message, "小米互联轻量版更新失败", [System.Windows.Forms.MessageBoxButtons]::OK, [System.Windows.Forms.MessageBoxIcon]::Error) | Out-Null
    } catch {
        Write-ApplyLog "MessageBox failed: $($_.Exception.Message)"
    }
}

function Get-TargetProcesses {
    @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
        try { $_.Path -eq $TargetExe } catch { $false }
    })
}

function Stop-TargetProcesses {
    foreach ($proc in @(Get-TargetProcesses)) {
        # Re-verify PID identity (path and start time) immediately before Stop-Process
        # to eliminate PID-reuse TOCTOU across update and rollback paths (M-01).
        $live = Get-Process -Id $proc.Id -ErrorAction SilentlyContinue
        if (-not $live) { continue }
        $livePath = $null
        try { $livePath = $live.Path } catch { }
        if ($livePath -ne $TargetExe) {
            Write-ApplyLog "Skipping PID $($proc.Id): path changed before stop ($livePath)"
            continue
        }
        $sameStart = $true
        try {
            if ($proc.StartTime -and $live.StartTime -and ($live.StartTime -ne $proc.StartTime)) {
                $sameStart = $false
            }
        } catch { }
        if (-not $sameStart) {
            Write-ApplyLog "Skipping PID $($proc.Id): StartTime changed before stop"
            continue
        }
        Write-ApplyLog "Stopping PID $($proc.Id) ($livePath)"
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    }
}

function Wait-TargetProcessesGone([int]$Attempts) {
    for ($i = 0; $i -lt $Attempts; $i++) {
        if (@(Get-TargetProcesses).Count -eq 0) { return $true }
        Start-Sleep -Milliseconds 500
    }
    return (@(Get-TargetProcesses).Count -eq 0)
}

function Invoke-Rollback([string]$Reason) {
    Write-ApplyLog "Update failed, rolling back: $Reason"
    Stop-TargetProcesses
    [void](Wait-TargetProcessesGone 20)
    $restored = $false
    if ($script:BackedUp -and (Test-Path -LiteralPath $BakExe)) {
        for ($i = 0; $i -lt 25 -and -not $restored; $i++) {
            try {
                if (Test-Path -LiteralPath $TargetExe) {
                    Remove-Item -LiteralPath $TargetExe -Force -ErrorAction Stop
                }
                Move-Item -LiteralPath $BakExe -Destination $TargetExe -ErrorAction Stop
                $restored = $true
            } catch {
                Write-ApplyLog "Rollback restore attempt $($i + 1) failed: $($_.Exception.Message)"
                Start-Sleep -Milliseconds 500
            }
        }
    } elseif (Test-Path -LiteralPath $TargetExe) {
        # Backup was never taken, so the old exe is still in place.
        $restored = $true
    }
    if ($restored -and (Test-Path -LiteralPath $TargetExe)) {
        try {
            Start-Process -FilePath $TargetExe -WorkingDirectory $TargetDir -ErrorAction Stop
            Write-ApplyLog "Relaunched previous version."
        } catch {
            Write-ApplyLog "Failed to relaunch previous version: $($_.Exception.Message)"
        }
    } else {
        Write-ApplyLog "Rollback could not restore $TargetExe (backup kept at $BakExe)."
    }
    Show-ApplyError ("更新失败，已尝试恢复旧版本。`n`n原因：" + $Reason + "`n`n暂存目录已保留，可手动用其中的 mi-hyperconnect.exe 覆盖当前程序：`n" + $StageDir + "`n`n安装包：`n" + $ZipPath + "`n`n备份文件：`n" + $BakExe + "`n`n日志：`n" + $LogPath)
}

function Remove-SelfScript {
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
}

function Get-PeMachine([string]$Path) {
    $fs = [System.IO.File]::OpenRead($Path)
    try {
        if ($fs.Length -lt 64) { return -1 }
        $br = New-Object System.IO.BinaryReader($fs)
        if ($br.ReadUInt16() -ne 0x5A4D) { return -1 }
        $fs.Position = 0x3C
        $peOff = $br.ReadInt32()
        if ($peOff -lt 0 -or ($peOff + 6) -gt $fs.Length) { return -1 }
        $fs.Position = $peOff
        if ($br.ReadUInt32() -ne 0x00004550) { return -1 }
        return [int]$br.ReadUInt16()
    } finally {
        $fs.Dispose()
    }
}

Write-ApplyLog "Self-install started: target=$TargetExe new=$NewExe stage=$StageDir currentPid=$CurrentPid zip=$ZipPath"

# Write-permission / presence / PE-architecture precheck before stopping anything: on failure
# the old version keeps running untouched and StageDir is retained.
$precheckError = $null
if (-not (Test-Path -LiteralPath $NewExe)) {
    $precheckError = "暂存目录中找不到新版程序：" + $NewExe
} elseif (-not (Test-Path -LiteralPath $TargetExe)) {
    $precheckError = "找不到当前程序：" + $TargetExe
} else {
    $newMachine = Get-PeMachine $NewExe
    $targetMachine = Get-PeMachine $TargetExe
    if ($newMachine -le 0 -or $targetMachine -le 0 -or $newMachine -ne $targetMachine) {
        $newHex = ("0x{0:X4}" -f $newMachine)
        $targetHex = ("0x{0:X4}" -f $targetMachine)
        $precheckError = "架构不匹配，已拒绝跨架构覆盖：当前程序 PE Machine=$targetHex，更新包 PE Machine=$newHex。"
    }
}
if (-not $precheckError) {
    $probe = Join-Path $TargetDir (".mi-hc-update-write-probe-" + $PID + ".tmp")
    try {
        [System.IO.File]::WriteAllText($probe, "probe")
        Remove-Item -LiteralPath $probe -Force -ErrorAction Stop
    } catch {
        $precheckError = "当前程序所在目录无写权限，无法自动更新：" + $TargetDir + "（" + $_.Exception.Message + "）。请将程序移到可写目录，或手动解压覆盖。"
        Remove-Item -LiteralPath $probe -Force -ErrorAction SilentlyContinue
    }
}
if ($precheckError) {
    Write-ApplyLog "Precheck failed before stopping the app: $precheckError"
    Show-ApplyError ("更新失败，当前版本未受影响。`n`n" + $precheckError + "`n`n暂存目录已保留，可手动用其中的 mi-hyperconnect.exe 覆盖当前程序：`n" + $StageDir + "`n`n安装包：`n" + $ZipPath + "`n`n日志：`n" + $LogPath)
    Remove-SelfScript
    return
}

try {
    Start-Sleep -Milliseconds 600
    # Exact-path filter only: never kill a same-named exe from another folder.
    Stop-TargetProcesses
    if (-not (Wait-TargetProcessesGone 20)) {
        throw ("旧版本进程未能在时限内退出（目标路径：" + $TargetExe + "）。")
    }
    $caller = Get-Process -Id $CurrentPid -ErrorAction SilentlyContinue
    if ($caller) {
        Write-ApplyLog "Caller PID $CurrentPid still running with path $($caller.Path); not stopping it because its path does not match the target."
    }

    # Backup first, then replace; retry through transient file locks (AV etc.).
    $replaced = $false
    $lastError = ""
    for ($i = 0; $i -lt 25 -and -not $replaced; $i++) {
        try {
            if (-not $script:BackedUp) {
                if (Test-Path -LiteralPath $BakExe) {
                    Remove-Item -LiteralPath $BakExe -Force -ErrorAction Stop
                }
                Move-Item -LiteralPath $TargetExe -Destination $BakExe -ErrorAction Stop
                $script:BackedUp = $true
                Write-ApplyLog "Backed up previous exe to $BakExe"
            }
            Copy-Item -LiteralPath $NewExe -Destination $TargetExe -Force -ErrorAction Stop
            $newSize = (Get-Item -LiteralPath $NewExe).Length
            $targetSize = (Get-Item -LiteralPath $TargetExe).Length
            if ($targetSize -ne $newSize) {
                throw "替换后文件大小不匹配（新版 $newSize 字节，目标 $targetSize 字节）。"
            }
            $replaced = $true
        } catch {
            $lastError = $_.Exception.Message
            Write-ApplyLog "Replace attempt $($i + 1) failed: $lastError"
            Start-Sleep -Milliseconds 500
        }
    }
    if (-not $replaced) {
        throw ("无法替换程序文件：" + $lastError)
    }
    Write-ApplyLog "Replaced $TargetExe with the new version."

    # The backup and stage dir are deleted only after the new version is
    # confirmed running (a launcher that hands off to a same-path child
    # process also counts as started).
    $started = $false
    $startError = ""
    try {
        $proc = Start-Process -FilePath $TargetExe -WorkingDirectory $TargetDir -PassThru -ErrorAction Stop
        Write-ApplyLog "Started new version (PID $($proc.Id)); verifying it stays up."
        Start-Sleep -Milliseconds 2000
        try { $proc.Refresh() } catch { }
        if (-not $proc.HasExited) {
            $started = $true
        } elseif (@(Get-TargetProcesses).Count -gt 0) {
            $started = $true
            Write-ApplyLog "Launcher exited but a target-path process is running; treating the new version as started."
        } else {
            $startError = "新版程序启动后立即退出（退出代码 " + $proc.ExitCode + "）。"
        }
    } catch {
        $startError = $_.Exception.Message
    }
    if (-not $started) {
        throw ("新版程序未能成功启动：" + $startError)
    }

    Write-ApplyLog "New version is running; syncing companion scripts and cleaning up."
    # Update companion scripts/batch files/docs alongside the exe when present
    # in the extracted package (M-25). Best-effort so exe upgrade still succeeds.
    try {
        $stageRoot = Split-Path -Parent $NewExe
        $scriptsSrc = Join-Path $stageRoot "scripts"
        if (Test-Path -LiteralPath $scriptsSrc) {
            $scriptsDst = Join-Path $TargetDir "scripts"
            New-Item -ItemType Directory -Path $scriptsDst -Force | Out-Null
            Copy-Item -Path (Join-Path $scriptsSrc "*") -Destination $scriptsDst -Recurse -Force -ErrorAction SilentlyContinue
            Write-ApplyLog "Synced scripts directory to $scriptsDst"
        }
        foreach ($item in @(Get-ChildItem -LiteralPath $stageRoot -File -ErrorAction SilentlyContinue)) {
            if ($item.Extension -eq ".bat" -or $item.Name -like "README*.md") {
                Copy-Item -LiteralPath $item.FullName -Destination (Join-Path $TargetDir $item.Name) -Force -ErrorAction SilentlyContinue
            }
        }
    } catch {
        Write-ApplyLog "Companion file sync failed (non-fatal): $($_.Exception.Message)"
    }
    for ($i = 0; $i -lt 5 -and (Test-Path -LiteralPath $BakExe); $i++) {
        Remove-Item -LiteralPath $BakExe -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $BakExe) { Start-Sleep -Milliseconds 500 }
    }
    if (Test-Path -LiteralPath $BakExe) {
        Write-ApplyLog "Could not delete backup $BakExe; leaving it in place."
    }
    for ($i = 0; $i -lt 5 -and (Test-Path -LiteralPath $StageDir); $i++) {
        Remove-Item -LiteralPath $StageDir -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $StageDir) { Start-Sleep -Milliseconds 500 }
    }
    if (Test-Path -LiteralPath $StageDir) {
        Write-ApplyLog "Could not delete stage dir $StageDir; leaving it in place."
    }
    Write-ApplyLog "Self-install completed successfully."
    Remove-SelfScript
} catch {
    Invoke-Rollback $_.Exception.Message
    Remove-SelfScript
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert!(is_newer_version("v2.7.0", "2.7.0-dev.15"));
        assert!(!is_newer_version("v2.7.0-dev.15", "2.7.0-dev.14"));
        assert!(!newer_local_build("2.7.0+build2", "2.7.0+build1"));
        assert_eq!(parse_semver("v2.4.0"), Some((2, 4, 0)));
        assert_eq!(parse_semver("V10.0.12"), Some((10, 0, 12)));
        assert_eq!(parse_semver("2.3.2"), Some((2, 3, 2)));
        assert_eq!(parse_semver("2.4.0-beta.1"), None);
        assert_eq!(parse_semver("2.4"), None);
        assert_eq!(parse_semver("abc"), None);

        assert!(is_newer_version("v2.4.1", "2.4.0"));
        assert!(is_newer_version("v3.0.0", "2.9.9"));
        assert!(!is_newer_version("v2.4.0", "2.4.0"));
        assert!(!is_newer_version("v2.3.2", "2.4.0"));
        assert!(!is_newer_version("v2.5.0-rc1", "2.4.0"));
    }

    #[test]
    fn source_url_rewriting_and_validation() {
        let dl = "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.4.0/mi-hyperconnect-win64.zip";
        assert_eq!(apply_source_url(dl, UpdateSource::GitHub).unwrap(), dl);
        assert_eq!(
            apply_source_url(dl, UpdateSource::Mirror).unwrap(),
            format!("https://gh-proxy.com/{dl}")
        );
        assert_eq!(
            apply_source_url(GITHUB_RELEASES_API, UpdateSource::Mirror).unwrap(),
            format!("https://gh-proxy.com/{GITHUB_RELEASES_API}")
        );
        assert!(apply_source_url("https://evil.example/file.zip", UpdateSource::GitHub).is_err());
        assert!(
            apply_source_url(
                "http://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.4.0/a.zip",
                UpdateSource::Mirror
            )
            .is_err()
        );
        // Path traversal out of the allowed download prefix must be rejected
        // even though URL parsing would normalize the `..` segments away.
        assert!(
            apply_source_url(
                "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/../../../other/repo/releases/download/v1.0.0/a.zip",
                UpdateSource::GitHub
            )
            .is_err()
        );
        assert!(
            apply_source_url(
                "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/%2e%2e/%2e%2e/other/a.zip",
                UpdateSource::Mirror
            )
            .is_err()
        );
        // Mixed / double-encoded dot segments and backslashes must also be
        // rejected: a mirror proxy might decode them before forwarding.
        for evil in [
            "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/.%2e/.%2e/other/a.zip",
            "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/%2e./%2e./other/a.zip",
            "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/%252e%252e/other/a.zip",
            "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.4.0\\a.zip",
        ] {
            assert!(
                apply_source_url(evil, UpdateSource::Mirror).is_err(),
                "must reject {evil}"
            );
            assert!(
                apply_source_url(evil, UpdateSource::GitHub).is_err(),
                "must reject {evil}"
            );
        }
        assert!(
            apply_source_url(
                "https://user:pass@github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.4.0/a.zip",
                UpdateSource::GitHub
            )
            .is_err()
        );
        assert!(
            apply_source_url(
                "https://github.com:8443/Aurum807/mi-hyperconnect-lite/releases/download/v2.4.0/a.zip",
                UpdateSource::GitHub
            )
            .is_err()
        );
        assert!(
            apply_source_url(
                "https://api.github.com/repos/Aurum807/mi-hyperconnect-lite/releases/latest?per_page=1",
                UpdateSource::GitHub
            )
            .is_err()
        );
    }

    #[test]
    fn parse_sha256sums_handles_plain_and_binary_marker() {
        let h1 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let h2 = "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789";
        let manifest = format!(
            "# checksums\nSINGLE_TOKEN_LINE\n{h1}  mi-hyperconnect-win64.zip\n{h2} *mi-hyperconnect-linux-x86_64.tar.gz\n"
        );
        assert_eq!(
            parse_sha256sums(&manifest, "mi-hyperconnect-win64.zip"),
            Some(h1.to_owned())
        );
        assert_eq!(
            parse_sha256sums(&manifest, "mi-hyperconnect-linux-x86_64.tar.gz"),
            Some(h2.to_ascii_lowercase())
        );
        assert_eq!(parse_sha256sums(&manifest, "missing.zip"), None);
    }

    #[test]
    fn parse_release_json_filters_prerelease_and_untrusted_assets() {
        let pre = br#"{"tag_name":"v2.5.0","prerelease":true,"draft":false,"assets":[]}"#;
        assert_eq!(
            parse_release_json(pre, "mi-hyperconnect-win64.zip").unwrap(),
            None
        );

        let ok = br#"{
            "tag_name": "v2.5.0",
            "name": "v2.5.0 Release",
            "body": "Notes here",
            "published_at": "2026-12-25T10:00:00Z",
            "html_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/tag/v2.5.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "mi-hyperconnect-win64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.5.0/mi-hyperconnect-win64.zip", "size": 5000},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.5.0/SHA256SUMS.txt", "size": 190},
                {"name": "evil.zip", "browser_download_url": "https://evil.example/evil.zip", "size": 123}
            ]
        }"#;
        let info = parse_release_json(ok, "mi-hyperconnect-win64.zip")
            .unwrap()
            .unwrap();
        assert_eq!(info.version, "2.5.0");
        assert_eq!(info.published_at, "2026-12-25");
        assert!(info.asset.is_some());
        assert!(info.checksums_url.is_some());
    }

    const SUMS_URL: &str =
        "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.4.0/SHA256SUMS.txt";

    #[test]
    fn checksum_policy_rejects_missing_sums_in_both_modes() {
        for source in [UpdateSource::GitHub, UpdateSource::Mirror] {
            let err = decide_checksum_policy(source, None).unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("SHA256SUMS.txt"), "{source:?}: {msg}");
            assert!(msg.contains("拒绝未经校验"), "{source:?}: {msg}");
        }
    }

    #[test]
    fn checksum_policy_fetches_sums_from_official_direct_only() {
        // Direct mode: official origin, full check timeout.
        let direct = decide_checksum_policy(UpdateSource::GitHub, Some(SUMS_URL)).unwrap();
        assert_eq!(direct.sums_url, SUMS_URL);
        assert_eq!(direct.fetch_source, UpdateSource::GitHub);
        assert_eq!(direct.timeout, CHECK_TIMEOUT);

        // Mirror mode: the archive may come from the mirror, but the
        // checksum still comes from the official direct origin (with the
        // short probe timeout) — never from the same mirror.
        let mirror = decide_checksum_policy(UpdateSource::Mirror, Some(SUMS_URL)).unwrap();
        assert_eq!(mirror.sums_url, SUMS_URL);
        assert_eq!(mirror.fetch_source, UpdateSource::GitHub);
        assert_eq!(mirror.timeout, DIRECT_CHECKSUM_PROBE_TIMEOUT);
    }

    #[test]
    fn mirror_checksum_probe_failure_is_refused_without_mirror_fallback() {
        // The plan pins the checksum fetch to the official origin, and a
        // failed probe maps to an error — there is no branch that retries
        // against the mirror or yields a `verified` result.
        let plan = decide_checksum_policy(UpdateSource::Mirror, Some(SUMS_URL)).unwrap();
        assert_eq!(plan.fetch_source, UpdateSource::GitHub);

        let probe_err = anyhow::anyhow!("下载 SHA256SUMS.txt 校验文件失败");
        let err =
            decide_checksum_fetch_outcome(UpdateSource::Mirror, false, Err(probe_err)).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("拒绝回退到镜像站"), "{msg}");
        assert!(msg.contains("切换为官方直连源"), "{msg}");
        assert!(msg.contains("稍后重试"), "{msg}");
    }

    #[test]
    fn checksum_fetch_outcome_passes_through_success_cancel_and_direct_failure() {
        let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        for source in [UpdateSource::GitHub, UpdateSource::Mirror] {
            assert_eq!(
                decide_checksum_fetch_outcome(source, false, Ok(sha.to_owned())).unwrap(),
                sha
            );
            // Cancellation is never rewritten as a checksum failure.
            let err =
                decide_checksum_fetch_outcome(source, true, Err(anyhow::anyhow!("已取消下载")))
                    .unwrap_err();
            assert_eq!(format!("{err:#}"), "已取消下载");
        }
        // Direct-mode fetch failure propagates without the mirror hint.
        let err = decide_checksum_fetch_outcome(
            UpdateSource::GitHub,
            false,
            Err(anyhow::anyhow!("下载校验文件返回状态码 404 Not Found")),
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("404"), "{msg}");
        assert!(!msg.contains("镜像"), "{msg}");
    }

    fn release_info_without_checksums() -> ReleaseInfo {
        ReleaseInfo {
            tag: "v2.4.0".to_owned(),
            version: "2.4.0".to_owned(),
            name: "v2.4.0".to_owned(),
            body: String::new(),
            published_at: "2026-12-23".to_owned(),
            html_url: GITHUB_RELEASES_PAGE.to_owned(),
            asset: Some(ReleaseAsset {
                name: expected_asset_name().to_owned(),
                url: format!("{ALLOWED_DOWNLOAD_PREFIX}v2.4.0/{}", expected_asset_name()),
                size: 1024,
            }),
            checksums_url: None,
        }
    }

    /// End-to-end through the real download entry point: with no
    /// `SHA256SUMS.txt`, both modes refuse before creating the destination
    /// directory (hence before any network request or `.part` file), so
    /// this test needs no network.
    #[tokio::test]
    async fn download_without_checksums_is_refused_before_writing() {
        for source in [UpdateSource::GitHub, UpdateSource::Mirror] {
            let dest = std::env::temp_dir()
                .join(format!("mi-updater-b8-{}", uuid::Uuid::new_v4().simple()));
            let info = release_info_without_checksums();
            let err = download_release_asset(
                &info,
                source,
                &dest,
                Arc::new(AtomicBool::new(false)),
                |_| {},
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            let dest_created = dest.exists();
            let _ = std::fs::remove_dir_all(&dest);
            assert!(msg.contains("SHA256SUMS.txt"), "{source:?}: {msg}");
            assert!(msg.contains("拒绝未经校验"), "{source:?}: {msg}");
            assert!(!dest_created, "{source:?}: dest dir must not be created");
        }
    }

    #[test]
    fn asset_selection_handles_x64_and_arm64() {
        assert_eq!(
            expected_asset_name_for("windows", "x86_64"),
            "mi-hyperconnect-win64.zip"
        );
        assert_eq!(
            expected_asset_name_for("windows", "aarch64"),
            "mi-hyperconnect-win-arm64.zip"
        );
        assert_eq!(
            expected_asset_name_for("linux", "x86_64"),
            "mi-hyperconnect-linux-x86_64.tar.gz"
        );
        assert_eq!(
            expected_asset_name_for("linux", "aarch64"),
            "mi-hyperconnect-linux-aarch64.tar.gz"
        );

        let h_arm = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let h_x64 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let sums =
            format!("{h_x64}  mi-hyperconnect-win64.zip\n{h_arm}  mi-hyperconnect-win-arm64.zip\n");
        assert_eq!(
            parse_sha256sums(&sums, "mi-hyperconnect-win-arm64.zip"),
            Some(h_arm.to_owned())
        );
        assert_eq!(
            parse_sha256sums(&sums, "mi-hyperconnect-win64.zip"),
            Some(h_x64.to_owned())
        );

        let ok = br#"{
            "tag_name": "v2.8.0",
            "name": "v2.8.0 Release",
            "body": "ARM64 + x64",
            "published_at": "2026-12-30T10:00:00Z",
            "html_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/tag/v2.8.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "mi-hyperconnect-win64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.8.0/mi-hyperconnect-win64.zip", "size": 5000},
                {"name": "mi-hyperconnect-win-arm64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.8.0/mi-hyperconnect-win-arm64.zip", "size": 4800},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.8.0/SHA256SUMS.txt", "size": 256}
            ]
        }"#;
        let arm_info = parse_release_json(ok, "mi-hyperconnect-win-arm64.zip")
            .unwrap()
            .unwrap();
        assert_eq!(
            arm_info.asset.unwrap().name,
            "mi-hyperconnect-win-arm64.zip"
        );
        let x64_info = parse_release_json(ok, "mi-hyperconnect-win64.zip")
            .unwrap()
            .unwrap();
        assert_eq!(x64_info.asset.unwrap().name, "mi-hyperconnect-win64.zip");
    }

    #[test]
    fn verify_update_binary_arch_blocks_cross_arch_overwrite() {
        let dir = std::env::temp_dir().join(format!("mi-upd-pe-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let x64_exe = dir.join("x64.exe");
        let arm64_exe = dir.join("arm64.exe");
        std::fs::write(
            &x64_exe,
            crate::pe::synthetic_pe(crate::pe::IMAGE_FILE_MACHINE_AMD64, None),
        )
        .unwrap();
        std::fs::write(
            &arm64_exe,
            crate::pe::synthetic_pe(crate::pe::IMAGE_FILE_MACHINE_ARM64, None),
        )
        .unwrap();

        assert!(
            verify_update_binary_arch(&arm64_exe, &arm64_exe, crate::pe::PeBinaryArch::NativeArm64)
                .is_ok()
        );
        assert!(
            verify_update_binary_arch(&x64_exe, &x64_exe, crate::pe::PeBinaryArch::NativeAmd64)
                .is_ok()
        );
        assert!(
            verify_update_binary_arch(&x64_exe, &arm64_exe, crate::pe::PeBinaryArch::NativeArm64)
                .is_err()
        );
        assert!(
            verify_update_binary_arch(&arm64_exe, &x64_exe, crate::pe::PeBinaryArch::NativeAmd64)
                .is_err()
        );
        assert!(
            verify_update_binary_arch(&x64_exe, &arm64_exe, crate::pe::PeBinaryArch::NativeAmd64)
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arm64_independent_feed_isolates_from_x64_only_releases() {
        assert!(apply_source_url(GITHUB_ARM64_RELEASES_API, UpdateSource::GitHub).is_ok());
        assert!(apply_source_url(GITHUB_ARM64_RELEASES_API, UpdateSource::Mirror).is_ok());
        assert!(
            apply_source_url(
                "https://api.github.com/repos/Aurum807/mi-hyperconnect-lite/releases?per_page=100",
                UpdateSource::GitHub
            )
            .is_err()
        );

        let arm_only_tag = br#"{
            "tag_name": "arm64-v2.7.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "mi-hyperconnect-win-arm64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.0/mi-hyperconnect-win-arm64.zip", "size": 5000},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.0/SHA256SUMS.txt", "size": 100}
            ]
        }"#;
        // x64 channel must ignore arm64-v* tags completely.
        assert_eq!(
            parse_release_json(arm_only_tag, "mi-hyperconnect-win64.zip").unwrap(),
            None
        );

        let feed = br#"[
            {
                "tag_name": "v2.8.0",
                "draft": false,
                "prerelease": false,
                "assets": [
                    {"name": "mi-hyperconnect-win64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.8.0/mi-hyperconnect-win64.zip", "size": 5000},
                    {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.8.0/SHA256SUMS.txt", "size": 100}
                ]
            },
            {
                "tag_name": "arm64-v2.7.1",
                "draft": false,
                "prerelease": false,
                "assets": [
                    {"name": "mi-hyperconnect-win-arm64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.1/mi-hyperconnect-win-arm64.zip", "size": 5100},
                    {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.1/SHA256SUMS.txt", "size": 100}
                ]
            },
            {
                "tag_name": "v2.7.1",
                "draft": false,
                "prerelease": false,
                "assets": [
                    {"name": "mi-hyperconnect-win-arm64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.1/mi-hyperconnect-win-arm64.zip", "size": 4900},
                    {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.1/SHA256SUMS.txt", "size": 100}
                ]
            },
            {
                "tag_name": "arm64-v2.9.0",
                "draft": false,
                "prerelease": false,
                "assets": [
                    {"name": "mi-hyperconnect-win-arm64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.9.0/mi-hyperconnect-win-arm64.zip", "size": 5100}
                ]
            },
            {
                "tag_name": "arm64-v2.9.1",
                "draft": false,
                "prerelease": true,
                "assets": [
                    {"name": "mi-hyperconnect-win-arm64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.9.1/mi-hyperconnect-win-arm64.zip", "size": 5100},
                    {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.9.1/SHA256SUMS.txt", "size": 100}
                ]
            }
        ]"#;
        let picked = parse_arm64_releases_json(feed, "mi-hyperconnect-win-arm64.zip")
            .unwrap()
            .unwrap();
        assert_eq!(picked.tag, "arm64-v2.7.1");
        assert_eq!(picked.version, "2.7.1");
        assert_eq!(picked.asset.unwrap().name, "mi-hyperconnect-win-arm64.zip");
    }

    #[cfg(windows)]
    #[test]
    fn self_install_script_preserves_portable_and_custom_storage() {
        assert!(!SELF_INSTALL_PS_SCRIPT.contains("portable-data"));
        assert!(!SELF_INSTALL_PS_SCRIPT.contains("portable.flag"));
        assert!(!SELF_INSTALL_PS_SCRIPT.contains("storage-bootstrap.json"));
        assert!(
            SELF_INSTALL_PS_SCRIPT
                .contains("Copy-Item -LiteralPath $NewExe -Destination $TargetExe")
        );
        assert!(
            SELF_INSTALL_PS_SCRIPT.contains("mi-hyperconnect.exe")
                || SELF_INSTALL_PS_SCRIPT.contains("$TargetExe")
        );
        assert!(SELF_INSTALL_PS_SCRIPT.contains("Invoke-Rollback"));
    }

    #[test]
    fn x64_and_arm64_update_from_unified_release_normalize_and_verify() {
        let unified_release = br#"{
            "tag_name": "v2.7.1",
            "name": "v2.7.1",
            "body": "Unified release",
            "published_at": "2027-01-01T10:00:00Z",
            "html_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/tag/v2.7.1",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "mi-hyperconnect-win64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.1/mi-hyperconnect-win64.zip", "size": 5000},
                {"name": "mi-hyperconnect-win-arm64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.1/mi-hyperconnect-win-arm64.zip", "size": 4900},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.1/SHA256SUMS.txt", "size": 256}
            ]
        }"#;
        // 1. x64 from unified Release (v2.7.1)
        let x64_info = parse_release_json(unified_release, "mi-hyperconnect-win64.zip")
            .unwrap()
            .unwrap();
        assert_eq!(x64_info.tag, "v2.7.1");
        assert_eq!(x64_info.version, "2.7.1");
        assert_eq!(
            x64_info.asset.as_ref().unwrap().name,
            "mi-hyperconnect-win64.zip"
        );
        assert!(x64_info.checksums_url.is_some());
        assert!(is_newer_version(&x64_info.version, "2.7.0"));
        assert_eq!(
            normalize_install_expected_version_for(&x64_info.version, false).as_deref(),
            Some("2.7.1")
        );
        assert_eq!(
            normalize_install_expected_version_for(&x64_info.tag, false).as_deref(),
            Some("2.7.1")
        );
        assert!(verify_reported_binary_version("mi-hyperconnect 2.7.1", "2.7.1").is_ok());

        // 2. ARM64 from unified Release (v2.7.1)
        let feed = format!("[{}]", std::str::from_utf8(unified_release).unwrap());
        let arm_info = parse_arm64_releases_json(feed.as_bytes(), "mi-hyperconnect-win-arm64.zip")
            .unwrap()
            .unwrap();
        assert_eq!(arm_info.tag, "v2.7.1");
        assert_eq!(arm_info.version, "2.7.1");
        assert_eq!(
            arm_info.asset.as_ref().unwrap().name,
            "mi-hyperconnect-win-arm64.zip"
        );
        assert!(arm_info.checksums_url.is_some());
        assert!(is_newer_version(&arm_info.version, "2.7.0"));
        assert_eq!(
            normalize_install_expected_version_for(&arm_info.version, true).as_deref(),
            Some("2.7.1")
        );
        assert_eq!(
            normalize_install_expected_version_for(&arm_info.tag, true).as_deref(),
            Some("2.7.1")
        );
        assert!(verify_reported_binary_version("mi-hyperconnect 2.7.1", "2.7.1").is_ok());
    }

    #[test]
    fn arm64_independent_release_normalizes_for_installer_and_rejects_bad_versions() {
        // 3. ARM64 from independent arm64-v2.7.1 Release
        let arm_feed = br#"[
            {
                "tag_name": "arm64-v2.7.1",
                "draft": false,
                "prerelease": false,
                "assets": [
                    {"name": "mi-hyperconnect-win-arm64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.1/mi-hyperconnect-win-arm64.zip", "size": 4900},
                    {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.1/SHA256SUMS.txt", "size": 128}
                ]
            }
        ]"#;
        let info = parse_arm64_releases_json(arm_feed, "mi-hyperconnect-win-arm64.zip")
            .unwrap()
            .unwrap();
        assert_eq!(info.tag, "arm64-v2.7.1");
        assert_eq!(info.version, "2.7.1");
        assert_eq!(
            info.asset.as_ref().unwrap().name,
            "mi-hyperconnect-win-arm64.zip"
        );
        assert_eq!(
            normalize_install_expected_version_for(&info.version, true).as_deref(),
            Some("2.7.1")
        );
        assert_eq!(
            normalize_install_expected_version_for(&info.tag, true).as_deref(),
            Some("2.7.1")
        );
        assert!(verify_reported_binary_version("mi-hyperconnect 2.7.1", "2.7.1").is_ok());
        assert!(verify_reported_binary_version("mi-hyperconnect arm64-v2.7.1", "2.7.1").is_err());

        for bad in [
            "arm64-vv2.7.1",
            "arm64-2.7.1",
            "arm64-v2.7.1-dev.1",
            "x64-v2.7.1",
            "v2.7.1;calc",
            "../2.7.1",
            "",
        ] {
            assert_eq!(
                normalize_install_expected_version_for(bad, true),
                None,
                "expected rejection for ARM64 input {bad:?}"
            );
            assert_eq!(
                normalize_install_expected_version_for(bad, false),
                None,
                "expected rejection for x64 input {bad:?}"
            );
        }
    }

    #[test]
    fn x64_ignores_arm64_independent_release_even_with_win64_asset() {
        // 4. x64 ignores ARM64 independent Release
        let arm_release_with_x64 = br#"{
            "tag_name": "arm64-v2.7.1",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "mi-hyperconnect-win64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.1/mi-hyperconnect-win64.zip", "size": 5000},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.1/SHA256SUMS.txt", "size": 128}
            ]
        }"#;
        assert_eq!(
            parse_release_json(arm_release_with_x64, "mi-hyperconnect-win64.zip").unwrap(),
            None
        );
        assert_eq!(
            normalize_install_expected_version_for("arm64-v2.7.1", false),
            None
        );
    }

    #[tokio::test]
    async fn missing_own_arch_asset_never_falls_back_to_other_arch() {
        // 6. Missing own-architecture asset never falls back to the other architecture.
        let arm_only_unified = br#"{
            "tag_name": "v2.7.1",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "mi-hyperconnect-win-arm64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.1/mi-hyperconnect-win-arm64.zip", "size": 4900},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.1/SHA256SUMS.txt", "size": 128}
            ]
        }"#;
        let x64_info = parse_release_json(arm_only_unified, "mi-hyperconnect-win64.zip")
            .unwrap()
            .unwrap();
        assert!(x64_info.asset.is_none());
        let dest = std::env::temp_dir().join(format!("mi-upd-no-fallback-{}", uuid::Uuid::new_v4()));
        let err = download_release_asset(
            &x64_info,
            UpdateSource::GitHub,
            &dest,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert!(err.is_err());
        assert!(!dest.exists());

        let x64_only_feed = br#"[
            {
                "tag_name": "v2.7.2",
                "draft": false,
                "prerelease": false,
                "assets": [
                    {"name": "mi-hyperconnect-win64.zip", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.2/mi-hyperconnect-win64.zip", "size": 5000},
                    {"name": "SHA256SUMS.txt", "browser_download_url": "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.2/SHA256SUMS.txt", "size": 128}
                ]
            }
        ]"#;
        assert_eq!(
            parse_arm64_releases_json(x64_only_feed, "mi-hyperconnect-win-arm64.zip").unwrap(),
            None
        );
    }

    #[test]
    fn github_direct_and_mirror_share_identical_arch_selection() {
        // 7. GitHub Direct and China Mirror preserve identical architecture selection logic.
        for (os, arch, expected_asset, expected_arm_feed) in [
            ("windows", "x86_64", "mi-hyperconnect-win64.zip", false),
            (
                "windows",
                "aarch64",
                "mi-hyperconnect-win-arm64.zip",
                true,
            ),
        ] {
            let (gh_url, gh_asset, gh_feed) =
                select_update_endpoint(os, arch, UpdateSource::GitHub).unwrap();
            let (mr_url, mr_asset, mr_feed) =
                select_update_endpoint(os, arch, UpdateSource::Mirror).unwrap();
            assert_eq!(gh_asset, expected_asset);
            assert_eq!(mr_asset, expected_asset);
            assert_eq!(gh_feed, expected_arm_feed);
            assert_eq!(mr_feed, expected_arm_feed);
            assert_eq!(mr_url, format!("{MIRROR_PREFIX}{gh_url}"));
        }

        for raw_url in [
            "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.1/mi-hyperconnect-win64.zip",
            "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/v2.7.1/mi-hyperconnect-win-arm64.zip",
            "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.1/mi-hyperconnect-win-arm64.zip",
        ] {
            let direct = apply_source_url(raw_url, UpdateSource::GitHub).unwrap();
            let mirror = apply_source_url(raw_url, UpdateSource::Mirror).unwrap();
            assert_eq!(direct, raw_url);
            assert_eq!(mirror, format!("{MIRROR_PREFIX}{raw_url}"));
        }

        let sums = "https://github.com/Aurum807/mi-hyperconnect-lite/releases/download/arm64-v2.7.1/SHA256SUMS.txt";
        assert_eq!(
            decide_checksum_policy(UpdateSource::GitHub, Some(sums))
                .unwrap()
                .fetch_source,
            UpdateSource::GitHub
        );
        assert_eq!(
            decide_checksum_policy(UpdateSource::Mirror, Some(sums))
                .unwrap()
                .fetch_source,
            UpdateSource::GitHub
        );
    }
}

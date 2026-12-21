//! On-demand log & environment analyzer for user self-diagnosis and privacy-safe feedback.
use mi_core::{AppConfig, paths};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const MAX_READ_BYTES: u64 = 512 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Ok,
    Warn,
    Error,
}

#[derive(Clone, Debug)]
pub struct DiagnosticIssue {
    pub severity: Severity,
    pub title: String,
    pub count: usize,
    pub evidence: String,
    pub cause: String,
    pub suggestion: String,
}

#[derive(Clone, Debug, Default)]
pub struct LogStats {
    pub lines_scanned: usize,
    pub discovered_events: usize,
    pub sessions_connected: usize,
    pub transfers_completed: usize,
    pub transfers_failed: usize,
    pub code_36018_count: usize,
    pub tcp_timeout_count: usize,
    pub auth_error_count: usize,
    pub clipboard_sync_count: usize,
    pub disconnect_count: usize,
}

#[derive(Clone, Debug)]
pub struct DiagnosticReport {
    pub generated_at: String,
    pub app_version: String,
    pub os_arch: String,
    pub log_path: String,
    pub log_size_bytes: u64,
    pub overall: Severity,
    pub stats: LogStats,
    pub env_notes: Vec<String>,
    pub issues: Vec<DiagnosticIssue>,
}

impl DiagnosticReport {
    pub fn overall_label(&self) -> &'static str {
        match self.overall {
            Severity::Ok => "未发现异常",
            Severity::Warn => "发现潜在提示",
            Severity::Error => "发现异常原因",
        }
    }

    /// Generate a privacy-redacted Markdown summary ready for GitHub Issues or email feedback.
    pub fn to_feedback_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "### 小米互联轻量版日志诊断报告 (v{})\n\n",
            self.app_version
        ));
        out.push_str(&format!("- 诊断时间：{}\n", self.generated_at));
        out.push_str(&format!("- 系统环境：{}\n", self.os_arch));
        out.push_str(&format!(
            "- 日志文件：{}（{} KB，已扫描 {} 行）\n",
            redact_sensitive(&self.log_path),
            self.log_size_bytes / 1024,
            self.stats.lines_scanned
        ));
        out.push_str(&format!("- 总体状态：{}\n", self.overall_label()));
        out.push_str(&format!(
            "- 统计：发现设备 {} 次 · 建连 {} 次 · 成功传输 {} · 失败传输 {} · 36018 错误 {} · TCP 超时 {} · 剪贴板同步 {} · 断连 {}\n\n",
            self.stats.discovered_events,
            self.stats.sessions_connected,
            self.stats.transfers_completed,
            self.stats.transfers_failed,
            self.stats.code_36018_count,
            self.stats.tcp_timeout_count,
            self.stats.clipboard_sync_count,
            self.stats.disconnect_count,
        ));
        if !self.env_notes.is_empty() {
            out.push_str("#### 环境检查\n");
            for note in &self.env_notes {
                out.push_str(&format!("- {}\n", redact_sensitive(note)));
            }
            out.push('\n');
        }
        if self.issues.is_empty() {
            out.push_str("#### 检测结果\n未在近期日志中检测到典型传输故障。\n");
        } else {
            out.push_str("#### 检测到的问题\n");
            for (idx, issue) in self.issues.iter().enumerate() {
                let tag = match issue.severity {
                    Severity::Error => "错误",
                    Severity::Warn => "提示",
                    Severity::Ok => "正常",
                };
                out.push_str(&format!(
                    "\n{}. **[{}] {}**（出现 {} 次）\n",
                    idx + 1,
                    tag,
                    issue.title,
                    issue.count
                ));
                if !issue.evidence.is_empty() {
                    out.push_str(&format!(
                        "   - 日志摘要：`{}`\n",
                        redact_sensitive(&issue.evidence)
                    ));
                }
                out.push_str(&format!("   - 可能原因：{}\n", issue.cause));
                out.push_str(&format!("   - 建议操作：{}\n", issue.suggestion));
            }
        }
        out.push_str("\n> 说明：此报告已自动隐藏本机用户名、令牌与剪贴板内容，可直接粘贴至 GitHub Issue 或邮件反馈至 lizijin542@gmail.com。\n");
        out
    }
}

/// Mask usernames, tokens, cookies, and auth secrets before displaying or copying feedback reports.
pub fn redact_sensitive(input: &str) -> String {
    let mut s = input.to_string();
    // Redact Windows user paths: C:\Users\<name> -> C:\Users\***
    s = redact_path_segment(&s, "\\Users\\", '\\');
    s = redact_path_segment(&s, "\\users\\", '\\');
    s = redact_path_segment(&s, "/home/", '/');
    // Redact common key=value or JSON token fields (never leak credentials/IPC tokens).
    for key in [
        "token",
        "auth",
        "serviceToken",
        "passToken",
        "cUserId",
        "ssecurity",
        "nonce",
        "cookie",
        "Cookie",
    ] {
        s = redact_kv(&s, key);
    }
    s
}

fn redact_path_segment(input: &str, marker: &str, sep: char) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(marker) {
        let end_marker = pos + marker.len();
        out.push_str(&rest[..end_marker]);
        let after = &rest[end_marker..];
        if let Some(next_sep) = after.find(sep) {
            if next_sep > 0 {
                out.push_str("***");
            }
            rest = &after[next_sep..];
        } else if !after.is_empty() {
            let end_word = after
                .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == ')')
                .unwrap_or(after.len());
            out.push_str("***");
            rest = &after[end_word..];
        } else {
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

fn redact_kv(input: &str, key: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(key) {
        let after_key = &rest[pos + key.len()..];
        let trimmed_eq = after_key
            .strip_prefix('=')
            .or_else(|| after_key.strip_prefix("\":\""))
            .or_else(|| after_key.strip_prefix("\": \""))
            .or_else(|| after_key.strip_prefix(":\""))
            .or_else(|| after_key.strip_prefix(": "));
        if let Some(val_start) = trimmed_eq {
            let prefix_len = pos + key.len() + (after_key.len() - val_start.len());
            out.push_str(&rest[..prefix_len]);
            let val_end = val_start
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ',' | ';' | '}' | ')')
                })
                .unwrap_or(val_start.len());
            out.push_str("***");
            rest = &val_start[val_end..];
        } else {
            let advance = pos + key.len();
            out.push_str(&rest[..advance]);
            rest = &rest[advance..];
        }
    }
    out.push_str(rest);
    out
}

fn read_tail_text(path: &Path, max_bytes: u64) -> (String, u64) {
    let Ok(mut file) = File::open(path) else {
        return (String::new(), 0);
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len > max_bytes {
        let _ = file.seek(SeekFrom::Start(len - max_bytes));
    }
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).into_owned();
    (text, len)
}

fn simple_timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("UNIX {secs}")
}

fn clip_line(line: &str) -> String {
    let trimmed = line.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 140 {
        trimmed.to_string()
    } else {
        let head: String = chars[..139].iter().collect();
        format!("{head}…")
    }
}

/// Core pure parser (unit-testable without touching filesystem or OS tools).
pub fn analyze_log_text(
    text: &str,
    log_path: String,
    log_size_bytes: u64,
    env_notes: Vec<String>,
    extra_issues: Vec<DiagnosticIssue>,
) -> DiagnosticReport {
    let mut stats = LogStats::default();

    let mut ev_36018 = String::new();
    let mut tcp_rx_timeouts = 0usize;
    let mut ev_tcp_rx = String::new();
    let mut tcp_tx_timeouts = 0usize;
    let mut ev_tcp_tx = String::new();
    let mut mdns_empty = 0usize;
    let mut ev_mdns_empty = String::new();
    let mut auth_errs = 0usize;
    let mut ev_auth = String::new();
    let mut rejected = 0usize;
    let mut ev_reject = String::new();
    let mut net_changes = 0usize;
    let mut ev_net = String::new();
    let mut ev_disc = String::new();

    for line in text.lines() {
        stats.lines_scanned += 1;
        if line.contains("instant device discovered") || line.contains("发现设备：") {
            stats.discovered_events += 1;
        }
        if line.contains("Lyra 会话建立成功") || line.contains("Networking ready ->") {
            stats.sessions_connected += 1;
        }
        if line.contains("[mishare] task completed:") {
            stats.transfers_completed += 1;
        }
        if line.contains("MiShare send failed")
            || line.contains("MiShare receive failed")
            || line.contains("[mishare] task failed:")
            || line.contains("发送失败：")
            || line.contains("接收失败：")
        {
            stats.transfers_failed += 1;
        }
        if line.contains("已同步来自对端的")
            || line.contains("剪贴板至对端")
            || line.contains("ClipboardToast")
        {
            stats.clipboard_sync_count += 1;
        }
        if line.contains("reason=Some(36018)")
            || line.contains("reason=36018")
            || line.contains("MISHARE_P2P_CONFLICT")
        {
            stats.code_36018_count += 1;
            ev_36018 = clip_line(line);
        }
        if line.contains("timed out waiting for phone to connect MiExpress TCP")
            || line.contains("超时 (1000000)")
            || line.contains("code=1000000")
        {
            tcp_rx_timeouts += 1;
            stats.tcp_timeout_count += 1;
            ev_tcp_rx = clip_line(line);
        } else if line.contains("timed out connecting MiExpress TCP")
            || line.contains("MiExpress TCP write timed out")
            || line.contains("timed out waiting for phone MiExpress message")
        {
            tcp_tx_timeouts += 1;
            stats.tcp_timeout_count += 1;
            ev_tcp_tx = clip_line(line);
        }
        if line.contains("mDNS discovery finished without a peer") {
            mdns_empty += 1;
            ev_mdns_empty = clip_line(line);
        }
        if line.contains("inbound certificate auth missing")
            || line.contains("invalid account authentication")
            || line.contains("invalid DER signature")
            || line.contains("account authentication")
                && (line.contains("ERROR") || line.contains("fail") || line.contains("mismatch"))
        {
            auth_errs += 1;
            stats.auth_error_count += 1;
            ev_auth = clip_line(line);
        }
        if line.contains("rejected service")
            || line.contains("rejected file transfer")
            || line.contains("phone rejected")
        {
            rejected += 1;
            ev_reject = clip_line(line);
        }
        if line.contains("NetworkChanged") || line.contains("检测到网络变更") {
            net_changes += 1;
            ev_net = clip_line(line);
        }
        if line.contains("Physical link timed out") || line.contains("active session disconnected")
        {
            stats.disconnect_count += 1;
            ev_disc = clip_line(line);
        }
    }

    let mut issues = extra_issues;

    if stats.code_36018_count > 0 {
        issues.push(DiagnosticIssue {
            severity: Severity::Error,
            title: "平板/手机 → 电脑接收被中止（错误码 36018）".into(),
            count: stats.code_36018_count,
            evidence: ev_36018,
            cause: "对端在认证完成后 5~36ms 内主动关闭了 pcmanager:miLyraShareTransfer（错误码 36018）。在 HyperOS 上常见于：电脑端未通过 PhysicalSync 声明 WifiCapabilities（v2.2.1 已自动检测本机 Wi-Fi 网卡并支持原生 P2P 接入）、电脑无可用 Wi-Fi 网卡/无线开关被关闭，或原版后台服务冲突。".into(),
            suggestion: "1) 确认已升级至 v2.2.1 并开启本机 Wi-Fi 无线开关（无需断开有线网，软件会自动临时接入手机 5GHz SoftAP 并在传完后自动恢复原 Wi-Fi）；2) 确认已卸载/停用原版 micont_service 与 MiPcContinuityService；3) 若仍出现 36018，请点击下方「复制反馈报告」发送给我们。".into(),
        });
    }
    if tcp_rx_timeouts > 0 {
        issues.push(DiagnosticIssue {
            severity: Severity::Error,
            title: "入站 MiExpress 文件数据通道连接超时".into(),
            count: tcp_rx_timeouts,
            evidence: ev_tcp_rx,
            cause: "手机/平板无法连回电脑随机开放的 TCP 数据端口，通常是 Windows 防火墙/杀软拦截、对端开启代理/VPN，或路由器开启了 AP 隔离。".into(),
            suggestion: "在 Windows 防火墙中仅针对 mi-hyperconnect.exe 放行「专用网络 / 本地子网」入站连接；对端关闭代理或启用绕过局域网（192.168.0.0/16）。".into(),
        });
    }
    if tcp_tx_timeouts > 0 {
        issues.push(DiagnosticIssue {
            severity: Severity::Error,
            title: "电脑 → 手机/平板 发送连接超时".into(),
            count: tcp_tx_timeouts,
            evidence: ev_tcp_tx,
            cause: "电脑无法建立或维持与对端的 TCP 文件流连接，可能对端息屏锁屏、代理拦截局域网直连或对方尚未点击接收。".into(),
            suggestion: "保持对端亮屏解锁、关闭或绕过局域网代理，确认双方在同一网段后重试。".into(),
        });
    }
    if auth_errs > 0 {
        issues.push(DiagnosticIssue {
            severity: Severity::Error,
            title: "设备账号证书或身份认证失败".into(),
            count: auth_errs,
            evidence: ev_auth,
            cause: "本机缓存的对端证书不匹配，或双方未登录同一小米账号。".into(),
            suggestion: "在「① 账号登录」中退出并重新扫码登录；确保手机/平板使用同一小米账号。"
                .into(),
        });
    }
    if rejected > 0 {
        issues.push(DiagnosticIssue {
            severity: Severity::Warn,
            title: "对端拒绝了服务或文件传输请求".into(),
            count: rejected,
            evidence: ev_reject,
            cause: "对端可能未开启互传/剪贴板开关，或主动取消了本次接收。".into(),
            suggestion: "检查手机/平板系统设置中的「小米互传」与「跨设备剪贴板」开关。".into(),
        });
    }
    if mdns_empty > 0 && stats.discovered_events == 0 {
        issues.push(DiagnosticIssue {
            severity: Severity::Warn,
            title: "mDNS 局域网未发现任何小米设备".into(),
            count: mdns_empty,
            evidence: ev_mdns_empty,
            cause: "局域网 UDP 5353 组播可能被防火墙/路由器拦截，或虚拟网卡/代理接管了默认网卡。".into(),
            suggestion: "确认电脑网络为「专用网络」，关闭 Clash/Mihomo TUN 或添加局域网绕过，确认对端开启互传与 WLAN。".into(),
        });
    }
    if stats.disconnect_count >= 2 {
        issues.push(DiagnosticIssue {
            severity: Severity::Warn,
            title: "设备连接出现多次断开重连".into(),
            count: stats.disconnect_count,
            evidence: ev_disc,
            cause: "对端息屏休眠、Wi-Fi 信号抖动或网络切换导致心跳超时。".into(),
            suggestion: "如在传输大文件期间发生，建议保持对端亮屏并靠近路由器。".into(),
        });
    }
    if net_changes >= 2 {
        issues.push(DiagnosticIssue {
            severity: Severity::Warn,
            title: "检测到多次本机网络变更".into(),
            count: net_changes,
            evidence: ev_net,
            cause: "切换 Wi-Fi / 以太网或开关代理 TUN 网卡触发了发现通道重置。".into(),
            suggestion: "若非主动切换网络，请检查代理软件是否频繁重建虚拟网卡。".into(),
        });
    }

    issues.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| b.count.cmp(&a.count))
    });
    let overall = issues
        .iter()
        .map(|i| i.severity)
        .max()
        .unwrap_or(Severity::Ok);

    DiagnosticReport {
        generated_at: simple_timestamp(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        os_arch: format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH),
        log_path,
        log_size_bytes,
        overall,
        stats,
        env_notes,
        issues,
    }
}

/// Inspect local log files plus lightweight read-only environment checks.
pub fn run_diagnostics(config: &AppConfig) -> DiagnosticReport {
    let log_file = paths::logs_dir().join("daemon.log");
    let backup_file = paths::logs_dir().join("daemon.log.1");
    let (mut text, mut size) = read_tail_text(&log_file, MAX_READ_BYTES);
    if size < 4096 && backup_file.exists() {
        let (old_text, old_size) = read_tail_text(&backup_file, 128 * 1024);
        if !old_text.is_empty() {
            text = format!("{old_text}\n{text}");
            size += old_size;
        }
    }

    let mut env_notes = Vec::new();
    let mut extra_issues = Vec::new();

    // 1. Check receive directory
    if config.receive_dir.exists() {
        env_notes.push(format!(
            "接收目录正常存在：{}",
            config.receive_dir.display()
        ));
    } else {
        extra_issues.push(DiagnosticIssue {
            severity: Severity::Warn,
            title: "接收文件存储目录尚不存在".into(),
            count: 1,
            evidence: config.receive_dir.display().to_string(),
            cause: "自定义目录尚未创建或所在磁盘暂不可用。".into(),
            suggestion: "点击「打开目录」或重新选择一个有效且可写的文件夹。".into(),
        });
    }

    // 2. Check active IPv4 interfaces for proxy TUN / virtual adapters
    if let Ok(ifaces) = mi_core::discovery::interfaces() {
        let summary: Vec<String> = ifaces
            .iter()
            .map(|i| format!("{} ({})", i.name, i.address))
            .collect();
        env_notes.push(format!(
            "可用局域网网卡：{}",
            if summary.is_empty() {
                "未检测到".into()
            } else {
                summary.join(", ")
            }
        ));
    }
    if let Ok(all) = if_addrs::get_if_addrs() {
        let suspects: Vec<String> = all
            .into_iter()
            .filter_map(|iface| {
                let if_addrs::IfAddr::V4(v4) = iface.addr else {
                    return None;
                };
                let [a, b, ..] = v4.ip.octets();
                let lower = iface.name.to_ascii_lowercase();
                let is_tun = (a == 198 && (b == 18 || b == 19))
                    || lower.contains("clash")
                    || lower.contains("mihomo")
                    || lower.contains("wintun")
                    || lower.contains("sing-box")
                    || lower.contains("singbox")
                    || lower.contains("flclash")
                    || lower.contains("nekoray")
                    || lower.contains("verge")
                    || lower == "meta"
                    || lower.starts_with("meta ")
                    || lower.contains("vpn");
                is_tun.then(|| format!("{} ({})", iface.name, v4.ip))
            })
            .collect();
        if !suspects.is_empty() {
            env_notes.push(format!(
                "已检测到代理 / 虚拟 TUN 网卡（已自动启用物理网卡 IP_UNICAST_IF 绕过）：{}",
                suspects.join(", ")
            ));
        }
    }

    // 3. Windows-only checks: leftover official services + firewall rule + Explorer shell menus.
    #[cfg(target_os = "windows")]
    {
        let (ctx_ok, sendto_ok) = crate::shell_menu::registration_status();
        env_notes.push(format!(
            "资源管理器入口：经典右键={} · 发送到={}",
            if ctx_ok { "已注册" } else { "未注册" },
            if sendto_ok { "已注册" } else { "未注册" }
        ));
        if let Some(conflicts) = detect_official_services() {
            extra_issues.push(DiagnosticIssue {
                severity: Severity::Error,
                title: "检测到原版小米互联后台服务同时运行".into(),
                count: conflicts.len(),
                evidence: conflicts.join(", "),
                cause: "原版服务与本独立 Rust 版同时监听/应答互传请求时可能产生端口或会话冲突。"
                    .into(),
                suggestion:
                    "如需完全独立运行，请在系统服务中停用或卸载原版小米互联服务后再重启本程序。"
                        .into(),
            });
        } else {
            env_notes.push("原版小米互联服务冲突检查：未检测到残留运行".into());
        }
        match has_windows_firewall_rule() {
            Some(true) => {
                env_notes.push("Windows 防火墙规则：已检测到 mi-hyperconnect 放行规则".into())
            }
            Some(false) => {
                extra_issues.push(DiagnosticIssue {
                    severity: Severity::Warn,
                    title: "未检测到 mi-hyperconnect 防火墙入站放行规则".into(),
                    count: 1,
                    evidence: "netsh advfirewall 未检索到包含 mi-hyperconnect 的规则".into(),
                    cause: "若 Windows 防火墙启用且网络为默认拒绝入站，手机/平板向电脑发文件时 TCP 连接可能超时。".into(),
                    suggestion: "在管理员 PowerShell 中仅针对本程序添加「专用网络 / 本地子网」TCP/UDP 入站允许规则（无需关闭全局防火墙）。".into(),
                });
            }
            None => {}
        }
    }

    analyze_log_text(
        &text,
        log_file.display().to_string(),
        size,
        env_notes,
        extra_issues,
    )
}

#[cfg(target_os = "windows")]
fn run_hidden_cmd(program: &str, args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(program)
        .args(args)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "windows")]
fn detect_official_services() -> Option<Vec<String>> {
    let stdout = run_hidden_cmd("tasklist", &["/FO", "CSV", "/NH"])?;
    let mut found = Vec::new();
    for name in [
        "micont_service.exe",
        "MiPcContinuityService.exe",
        "MiPcContinuity.exe",
    ] {
        if stdout
            .to_ascii_lowercase()
            .contains(&name.to_ascii_lowercase())
        {
            found.push(name.to_string());
        }
    }
    (!found.is_empty()).then_some(found)
}

#[cfg(target_os = "windows")]
fn has_windows_firewall_rule() -> Option<bool> {
    let stdout = run_hidden_cmd(
        "netsh",
        &["advfirewall", "firewall", "show", "rule", "name=all"],
    )?;
    let lower = stdout.to_ascii_lowercase();
    Some(lower.contains("mi-hyperconnect") || lower.contains("mihyperconnect"))
}

/// Synthetic preview report used by `--preview-step 4` so screenshots never leak personal logs.
pub fn demo_report() -> DiagnosticReport {
    let sample = "\
2026-12-20T14:08:40Z INFO mi_hyperconnect::daemon: mDNS instant device discovered: Xiaomi Pad (192.168.1.25:54626) via 192.168.1.10\n\
2026-12-20T14:08:41Z INFO ui: Lyra 会话建立成功：Xiaomi Pad (192.168.1.25)\n\
2026-12-20T14:10:22Z INFO mi_core::features::mishare: [mishare] task completed: files=1 bytes=65536\n\
2026-12-20T14:13:08Z INFO session: [session] inbound Close full=12345 service=pcmanager:miLyraShareTransfer phase=2 reason=Some(36018)\n\
2026-12-20T14:14:50Z INFO ui: 已同步来自对端的文本剪贴板。\n";
    analyze_log_text(
        sample,
        r"C:\Users\Demo\AppData\Local\aurum807\mi-hyperconnect-lite\data\logs\daemon.log".into(),
        18 * 1024,
        vec![
            "可用局域网网卡：以太网 (192.168.1.10)".into(),
            "原版小米互联服务冲突检查：未检测到残留运行".into(),
        ],
        Vec::new(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_36018_timeouts_and_success_counts() {
        let log = "\
2026-12-20T14:08:40Z INFO ui: 发现设备：Pad (192.168.5.18)
2026-12-20T14:08:40Z INFO ui: Lyra 会话建立成功：Pad (192.168.5.18)
2026-12-20T14:10:22Z INFO mi_core::features::mishare: [mishare] task completed: files=1 bytes=65536
2026-12-20T14:13:08Z INFO session: [session] inbound Close full=1 service=pcmanager:miLyraShareTransfer phase=2 reason=Some(36018)
2026-12-20T14:14:00Z ERROR ui: 接收失败：timed out waiting for phone to connect MiExpress TCP channel
2026-12-20T14:14:50Z INFO ui: 已同步来自对端的文本剪贴板。
";
        let report = analyze_log_text(log, "daemon.log".into(), 1024, vec![], vec![]);
        assert_eq!(report.overall, Severity::Error);
        assert_eq!(report.stats.discovered_events, 1);
        assert_eq!(report.stats.sessions_connected, 1);
        assert_eq!(report.stats.transfers_completed, 1);
        assert_eq!(report.stats.transfers_failed, 1);
        assert_eq!(report.stats.code_36018_count, 1);
        assert_eq!(report.stats.tcp_timeout_count, 1);
        assert_eq!(report.stats.clipboard_sync_count, 1);
        assert!(report.issues.iter().any(|i| i.title.contains("36018")));
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.title.contains("入站 MiExpress"))
        );
    }

    #[test]
    fn redacts_usernames_and_secrets_in_feedback_report() {
        let raw = r#"path=C:\Users\alice\AppData\Local\logs\daemon.log /home/bob/data token=secret999 {"auth":"topsecret123","serviceToken": "tokabc"} passToken=xyz"#;
        let masked = redact_sensitive(raw);
        assert!(!masked.contains("alice"));
        assert!(!masked.contains("bob"));
        assert!(!masked.contains("secret999"));
        assert!(!masked.contains("topsecret123"));
        assert!(!masked.contains("tokabc"));
        assert!(!masked.contains("xyz"));
        assert!(masked.contains(r"C:\Users\***\AppData"));
        assert!(masked.contains("/home/***/data"));
    }

    #[test]
    fn does_not_misread_million_byte_transfer_as_error_1000000() {
        let log = "2026-12-20T14:10:22Z INFO mi_core::features::mishare: [mishare] task completed: files=1 bytes=1000000\n";
        let report = analyze_log_text(log, "daemon.log".into(), 256, vec![], vec![]);
        assert_eq!(report.overall, Severity::Ok);
        assert_eq!(report.stats.tcp_timeout_count, 0);
        assert_eq!(report.stats.transfers_completed, 1);
    }

    #[test]
    fn clean_log_reports_ok_severity() {
        let log = "2026-12-20T14:10:22Z INFO mi_core::features::mishare: [mishare] task completed: files=1 bytes=65536\n";
        let report = analyze_log_text(log, "daemon.log".into(), 512, vec![], vec![]);
        assert_eq!(report.overall, Severity::Ok);
        assert!(report.issues.is_empty());
        assert_eq!(report.overall_label(), "未发现异常");
    }
}

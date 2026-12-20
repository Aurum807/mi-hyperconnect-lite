# Changelog

## v2.1.0 (2026-12-20)

**纯 Rust 原生跨平台版 · 零原厂依赖 · 清晰高 DPI 悬浮窗 · 内置日志诊断**

### 新增功能
- **设置页内置「解析日志 / 日志诊断与反馈」**：手动扫描本地 `daemon.log`（及轮转备份 `daemon.log.1`），自动识别 `36018`（MiShare P2P/LAN 冲突）、MiExpress 入/出站 TCP 超时、mDNS 组播异常、证书认证失败、代理 TUN 虚拟网卡、原版服务并发冲突及缺失防火墙规则，并给出原因与建议。支持**一键复制隐私脱敏后的 Markdown 反馈报告**（自动隐藏用户名、令牌、Cookie 与剪贴板内容）。
- **剪贴板同步悬浮窗显示真实内容**：支持多行自动换行文本预览（最多 3 行 / 140 字符 + 字数/行数统计）、图片缩略图预览（`52×52` 圆角 + 分辨率与大小）以及文件数量与文件名提示；传输悬浮窗与剪贴板提示支持独立点击关闭。
- **跨平台非 Windows Popup Stub 与 `--preview-step 4` 诊断弹窗演示模式**。

### 修复与优化
- **彻底修复后台悬浮窗模糊**：在进程启动入口启用 Windows `Per-Monitor V2` DPI 感知，并使用 `MonitorFromPoint` + `GetDpiForMonitor` 按真实显示器缩放渲染；将 `UpdateLayeredWindow` 上的 ClearType 子像素文字改为纯灰度 DIB 遮罩抗锯齿合成，消除彩边、发虚与透明孔洞。
- **修复剪贴板图片回声循环与状态错位**：收发双方共享图片哈希与 `GetClipboardSequenceNumber()` 去重，并在同步图片后重置上次文本缓存；避免连续复制相同内容时漏同步或回传。
- **修复 LAN KCP 空闲 20ms 轮询**：将 `LanLink::next_flush_delay()` 改为无锁原子提示驱动，消除与 `recv()` 持有互斥锁时的频繁唤醒，进一步降低后台空载 CPU 占用。
- **修复 Windows 日志轮转句柄占用**：在 `rename` 前显式 flush 并释放 `BufWriter<File>` 句柄，确保超过 5 MB 时正常轮转至 `daemon.log.1`。
- **修复 `pcmanager:miLyraShareTransfer` 协议细节与可观测性**：入站 `LogicalSync` 回复改为回显对端请求的 `trust`（不再强制将 `TRUST_MISHARE (48)` 降级为 `TRUST_PAIR (16)`），`NetworkDevice` 填写真实本机 `lan_ip`，并补充 `LogicalSync` / `ServiceRequest` / `peer_services` / `36018` 的清晰诊断日志；降低逐帧 `data frame` 日志级别至 `DEBUG`。
- **降低 mDNS 瞬时 goodbye 噪声**：当当前已建立 Lyra 会话的设备发出瞬时离开通知时保留连接态，避免频繁刷屏“离开/发现”。
- **修复日志诊断多项边界**：避免把传输字节数 `1000000` 误判为错误码 `1000000`；`daemon.ipc` 改用 `write_private_file_sync` 私有权限写入；扩展 `redact_kv` 覆盖更多分隔格式。

### 合规与发布细节
- 更新 `README.md` 为双语 NekoDrop 风格说明，明确标注非官方 / 个人开源 / 零原厂二进制 / 零官方 Logo 免责声明、与旧版 `v1.4.x` 边界、可复现内存基准脚本与 SHA-256 校验值。

---

## v2.0.0 (2026-12-20)
- **完全用纯 Rust 重写（`mi-proto` / `mi-core` / `mi-hyperconnect`）**：零小米原版二进制依赖、零 OpenSSL、零 FFmpeg、零 `.NET`，单个原生可执行文件跨 Windows 与 Linux。
- **进程分离架构**：`--daemon` 单实例常驻宿主（Tokio + 认证 loopback IPC + Win32 系统托盘双击唤起 + 原生大圆角悬浮窗），设置窗口关闭即释放全部 GPU 与中文字体内存。
- **性能优化**：常驻 `MdnsWatcher`、自适应 `ikcp_check`、SHA-256 与 8 通道 TCP 握手并行、256 KB 分块 + 1 MB TCP 缓冲、Windows 虚拟/代理网卡过滤。

## v1.4.2 及更早版本
- 旧版 C# / WinForms 轻量外壳（依赖官方原版 `MiPcContinuity.exe` 底层服务）。历史 Release 与源代码标签保留在仓库历史中供回溯。

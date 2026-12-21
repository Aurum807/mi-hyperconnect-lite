# Changelog

## v2.2.1 (2026-12-21)

**彻底修复手机/平板 → 电脑 `36018` 连接失败（原生 Windows Wi-Fi Direct GC）· 统一 `MiSans` 字体与清晰悬浮窗**

### 根因与重大修复
- **彻底解决 `36018`（手机/平板无法向电脑发送文件）**：
  - 通过逐项 A/B 对照实测定位出 HyperOS CN 的真实要求：`PhysicalSync` 必须携带 `WifiCapabilities`（`0x00601840`），否则手机在认证完成 3–36 ms 后即拒绝发出 `ServiceRequest` 并返回 `36018`。
  - 补全 `crates/core/src/proximity.rs` 的 `WifiCapabilities` 编码，并新增原生纯 Rust Windows P2P 接入模块 `crates/core/src/transport/p2p_win.rs`：
    - 自动检测本机 Wi-Fi 网卡与硬件开关（无无线网卡的台式机保持纯 LAN 模式）；
    - 收到手机 `LinkUpgradeFrame::ServerAvailable`（如 5 GHz WPA2-PSK `DIRECT-...` SoftAP）后，通过隐藏 `netsh wlan` 临时接入 `192.168.49.x` 子网（**临时 XML 配置文件在 `add profile` 后立即删除，绝不落盘明文密码或打印日志**）；
    - 次链路 UDP/KCP 同样通过 `IP_UNICAST_IF` 绑定至 P2P 无线网卡，**全程不断开有线以太网**，并在传输结束/断开后自动删除临时配置、恢复原 Wi-Fi SSID；
    - 在 `discovery.rs` 排除临时 `192.168.49.0/24` P2P 子网，防止 mDNS 绑定或重复发现同一台手机产生冗余会话；
    - **双网卡与单 Wi-Fi 稳态保护**：双网卡电脑优先将主 LAN 会话绑定至非 WLAN 有线网卡，并在 `p2p_win` 执行 SoftAP 切换、直连传输及恢复原 Wi-Fi 期间（`is_p2p_busy()` / `LinkKind::Direct`）拦截 `NetworkChanged` 对活跃会话与接收任务的误取消；
    - **缩短 P2P 建连前等待**：并行读取原 SSID 与写入/导入临时配置，DHCP 轮询间隔由 `160 ms` 降至 `40 ms`；未命中热点时 `350 ms` 快速重试（已发起关联后 `2.5 s` 再重试，避免打断握手）。
  - **实机验证（`Xiaomi 17 Pro` → 电脑）**：12.24 MB 文件经 8 通道 MiExpress TCP **`292 ms` 完成（约 `40 MB/s`）**，传完 3 秒自动恢复原 Wi-Fi `今川金`。

### 界面与排版优化
- **统一优先加载 `MiSans` 字体**：主界面与原生悬浮窗优先加载系统 `MiSans-Regular.otf`（缺省自动回退 `Microsoft YaHei UI` / `NotoSansCJK`）。
- **彻底修复剪贴板与传输悬浮窗字体发虚、笔画粗细不均、圆角过大的问题**：
  - 改用纯 Rust `ab_glyph` 直接光栅化 `MiSans`（取代 GDI 遮罩/ClearType），并放大字号约 30%（正文/标题 `16 px`、标签/底栏 `13 px`）；
  - 外框圆角从 `20 px` 收敛至利落的 `12 px`（剪贴板内框 `8 px`）。

---

## v2.2.0 (2026-12-20)

**多设备同时在线 · 代理/TUN 物理网卡直连绕过 · 独立发送文件窗口 · 资源管理器右键与「发送到」菜单**

### 新增功能
- **多设备同时在线会话池**：将后台单设备 `active_session` 重构为多设备并行会话池（`BTreeMap<(Ipv4Addr, u16), ConnectedPeer>`），局域网内的手机、平板等多台小米设备可同时建立 Lyra 会话并同时在设备互传列表中看到电脑，解决“连了手机就看不到平板”的问题。
- **集中式跨设备剪贴板广播与中继**：改为单一系统剪贴板监听器（`GetClipboardSequenceNumber()`），电脑复制后自动广播至全部已连接设备；来自任意一台设备的文本/图片剪贴板会同步到电脑并无回声中继至其他在线设备（附带文本与图片哈希去重防抖）。
- **独立浅色「发送文件」窗口（`--send-ui`）**：支持拖拽文件/文件夹、多文件添加、文件夹递归展开（最多 500 个常规文件，跳过符号链接）、自绘手机/平板/电脑矢量图标、实时「已连接 / 已发现」状态徽章、发送进度条与失败一键解析日志。同时加入系统托盘右键菜单首项「发送文件...」以及设置页底栏入口。
- **Windows 资源管理器右键菜单与「发送到」自动集成**：
  - 第一层「发送到」：`%APPDATA%\Microsoft\Windows\SendTo\小米互联发送.lnk`（支持多选一次传入全部文件）。
  - 第二层经典菜单（「显示更多选项」）：`HKCU\Software\Classes\*\shell\MiHyperConnectLiteSend` 与 `Directory\shell\MiHyperConnectLiteSend`（标题「用小米互联发送」，使用纯 Win32 `advapi32` API 注册避免 `*` 通配符展开），并通过 IPC `pending_send_files` 队列把多选启动合并到同一个发送窗口，避免丢文件或弹多个窗口。
  - 在设置页「系统开关」卡片新增「右键菜单与「发送到」入口」开关（默认开启），并同步更新 `一键卸载还原.bat` 自动清理全部注册表项与快捷方式。
- **代理 / TUN 物理网卡直连绕过（`transport/net_bypass.rs`）**：
  - 在 Windows 上通过 `GetIpAddrTable` / `GetIfEntry` 精确识别并排除 TUN/PPP/环回/虚拟网卡（即使网卡被重命名），并在所有 LAN UDP/KCP 与 MiExpress TCP 出站套接字上设置 `IP_UNICAST_IF`（网络字节序），将局域网互传流量强制固定到物理网卡，开着 Clash / Mihomo / sing-box 等代理或 TUN 模式时也可直接走物理网卡直连（无需关闭系统代理）。
  - 扩展虚拟/代理网卡名称黑名单（`meta`、`sing-box`、`flclash`、`nekoray`、`verge`、`shadowsocks`、`surge`、`hiddify`、`vpn` 等），并将 RFC 2544 `198.18.0.0/15` 透明代理源 IP 纳入 AES-128-GCM 鉴权后的 MiExpress 入站白名单。
  - 添加 Windows `MIB_IPADDRROW`（24 B）与 `MIB_IFROW`（860 B）ABI 尺寸单元测试，并实机校验 `GetIpAddrTable` / `GetIfEntry` 返回值。

### 修复与优化
- **修复日志缓冲导致启动与短命令日志延迟落盘**：初始化 `last_flush` 并在 `INFO`/`WARN`/`ERROR` 行后立即刷新 `BufWriter`，确保 `daemon.log` 与设置页「解析日志」即时可见。
- **增强 `36018` / `LogicalSync` / `CertificateAuth` 可观测性**：入站 `LogicalSync` 回显对端 `timeout_ms` 与 `trust`，补充非敏感元数据日志，并在 `diagnostics.rs` 新增资源管理器入口状态与 `IP_UNICAST_IF` 物理网卡绕过提示。
- **桌面端打包增强**：新增 `发送文件.bat` 快捷启动脚本，优化 `WIN_H_SETTINGS` / `WIN_H_SEND` 留白与 `--preview-step 5` 发送窗口演示模式。

### 验证说明
- `cargo test --workspace`：**38/38 通过**（`mi-core`: 21，`mi-hyperconnect`: 6，`mi-proto`: 11）。
- 实机验证（Windows 11 x64，125% DPI）：`--daemon` 空载常驻 **`20.18 MB` WS / `2.67 MB` Private WS / `3.54 MB` Commit / `0.00%` Avg CPU**（10 秒采样）。

---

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

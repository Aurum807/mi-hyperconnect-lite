<p align="center">
  <img src="docs/images/logo.svg" width="96" alt="Mi HyperConnect Lite">
</p>

<h1 align="center">小米互联轻量版 · Mi HyperConnect Lite (Rust)</h1>

<p align="center">
  <b>Same drop, standalone &amp; ultra-light — native Xiaomi HyperConnect file transfer &amp; cross-device clipboard sync on Windows &amp; Linux with zero official binaries.</b><br>
  <b>同样的互传，彻底独立更轻盈 —— 纯 Rust 原生驱动小米互联双向文件互传与跨设备剪贴板同步，零原厂依赖、实测常驻仅 ~22 MB（专用内存 ~3 MB）。</b>
</p>

<p align="center">
  <a href="https://github.com/Aurum807/mi-hyperconnect-lite/releases/latest">下载最新版</a> ·
  <a href="#界面预览">界面预览</a> ·
  <a href="#核心亮点">核心亮点</a> ·
  <a href="#架构与性能基准">性能基准</a> ·
  <a href="#快速安装推荐">快速安装</a> ·
  <a href="#常见问题排查">常见问题</a> ·
  <a href="CHANGELOG.md">更新日志</a>
</p>

<p align="center">
  <img alt="Platform Windows and Linux" src="https://img.shields.io/badge/Platform-Windows%20%7C%20Linux-0078D4">
  <img alt="Daemon RAM 22MB" src="https://img.shields.io/badge/RAM-~22%20MB%20(Private%20~3%20MB)-16A34A">
  <img alt="Zero Official Dependencies" src="https://img.shields.io/badge/Dependencies-Zero%20(Pure%20Rust)-2563EB">
  <img alt="Release v2.1.0" src="https://img.shields.io/badge/Release-v2.1.0-6366F1">
  <img alt="License MIT" src="https://img.shields.io/badge/License-MIT-0EA5E9">
</p>

<p align="center">
  <b>反馈与建议</b>：使用过程中有任何问题、Bug 反馈或功能建议，欢迎在设置页点击「解析日志 → 复制反馈报告」后发邮件至 <a href="mailto:lizijin542@gmail.com"><b>lizijin542@gmail.com</b></a>，或在 GitHub 提交 Issue。
</p>

> [!WARNING]
> **非官方 / 合规与定位说明**
> - 本项目为**个人开源、非商业**的独立协议兼容实现，与小米公司无任何隶属、授权或合作关系。
> - 仓库与 Release **不包含**任何小米官方闭源二进制、DLL、驱动或官方 Logo 商标资产；使用本项目自绘双向箭头图标（`docs/images/logo.svg`）。
> - **与旧版 `v1.4.x` 的明确边界**：旧版 `v1.4.x` 是基于官方 `MiPcContinuity.exe`（约 1 GB 安装体）的轻量外壳；自 `v2.0.0` 起已用 **纯 Rust 原生协议栈** 重写，**完全脱离原版独立运行**。若电脑仍安装原版小米互联，建议先停用/卸载原版，避免双服务端口与会话冲突。
> - **官方来源与签名说明**：本项目仅通过 [GitHub Releases](https://github.com/Aurum807/mi-hyperconnect-lite/releases) 发布，无任何第三方下载站。因暂未购买商业代码签名证书，下载后可能触发 Windows SmartScreen 提示；请先核对 Release 附带的 **`SHA256SUMS.txt`**，右键 `.zip` 属性勾选「解除锁定」后再解压，也可从源码本机编译。
> - **隐私与最小权限**：账号凭证与证书仅保存在本机私有目录（`%LOCALAPPDATA%\aurum807\mi-hyperconnect-lite\`），不上传任何第三方服务器；仅绑定本地局域网 IPv4 接口用于 mDNS 发现与加密传输。反馈报告会自动脱敏用户名、令牌与剪贴板内容。

> [!IMPORTANT]
> 本项目底层协议与 framing 定义基于 MIT 开源项目 [ZeroFormStudio/HyperClix](https://github.com/ZeroFormStudio/HyperClix) 与 `skywind3000/kcp`（详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)）。

---

## 界面预览

延续简洁清爽的 **浅色模式三步向导 + 可扩展设置中心**，新增 **日志诊断与反馈** 弹窗；全部窗口启用 Windows 11 原生 DWM 圆角与 `Per-Monitor V2` 高 DPI 抗锯齿渲染。

<table>
  <tr>
    <th align="center">① 账号登录</th>
    <th align="center">② 功能与设置（托盘默认）</th>
    <th align="center">③ 启动运行</th>
    <th align="center">④ 日志诊断与反馈</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/images/step-1-login.png" width="210" alt="第一界面：账号登录"></td>
    <td align="center"><img src="docs/images/step-2-settings.png" width="210" alt="第二界面：功能与设置"></td>
    <td align="center"><img src="docs/images/step-3-launch.png" width="210" alt="第三界面：启动运行"></td>
    <td align="center"><img src="docs/images/step-4-diagnostics.png" width="210" alt="日志诊断与反馈"></td>
  </tr>
  <tr>
    <td align="center"><sub>内置小米账号扫码登录<br>实时加载昵称与圆形头像</sub></td>
    <td align="center"><sub>自定义接收目录、剪贴板/悬浮窗<br>自启与托盘开关，双击托盘即开</sub></td>
    <td align="center"><sub>汇总确认后一键转入纯后台<br>自动关闭窗口释放 GPU/字体内存</sub></td>
    <td align="center"><sub>手动解析常见失败原因<br>一键复制脱敏报告方便反馈</sub></td>
  </tr>
</table>

<sub>*预览图为内置 <code>--preview-step 1|2|3|4</code> 导出的真实渲染界面，采用示例演示数据，不含任何个人隐私信息。*</sub>

---

## 核心亮点

- **彻底脱离原版 · 实测 ~22 MB 内存（专用 ~3 MB）**：完全移除官方 `hyperConnect.exe` 与 `MiPcContinuity.exe`，采用 **纯后台单实例守护 (`--daemon`) + 按需 GUI (`--settings`)** 进程分离架构。关闭设置窗口后 OpenGL / 中文字体 / 纹理内存即刻归零，后台常驻 CPU 仅 **0.16%**。
- **高 DPI 原生圆角悬浮窗 + 剪贴板真实内容预览**：
  - 启动即启用 Windows `Per-Monitor V2` DPI 感知，使用纯灰度遮罩抗锯齿合成文字，彻底告别高分屏模糊与 ClearType 彩边。
  - **剪贴板同步提示** 直接展示 **多行文本内容（最多 3 行 / 140 字符 + 字数/行数）**、**图片 `52×52` 圆角缩略图（分辨率与大小）** 或文件信息；传输悬浮窗与剪贴板提示支持独立点击关闭。
- **设置页内置「解析日志 / 日志诊断与反馈」**：手动扫描本地 `daemon.log`（及 `daemon.log.1`），一键识别 `36018`（MiShare 链路/P2P 冲突）、TCP 入/出站超时、mDNS 组播异常、证书错误、代理 TUN 网卡、原版服务冲突与防火墙缺失，并生成**自动脱敏用户名/令牌**的 Markdown 报告方便直接反馈。
- **稳定快速发现与传输**：常驻单实例 `MdnsWatcher`（冷启动 ~1.2 s 建连，断网换网即刻重置发现通道），无锁原子 `ikcp_check` 自适应休眠（消除 20ms 空闲轮询），SHA-256 与 8 通道 TCP 握手并行，256 KB 分块 + 1 MB 缓冲。
- **零侵入与纯 Rust 跨平台**：全部 OpenSSL 调用已替换为 RustCrypto（`p256` / `ecdsa` / `x509-cert` / `aes-gcm`），零 C/OpenSSL/FFmpeg/.NET 运行库依赖，原生面向 **Windows & Linux**。

---

## 架构与性能基准

### 实测基准（可复现脚本）

```powershell
powershell -ExecutionPolicy Bypass -File scripts\bench-memory.ps1 -SampleSeconds 10
```

测试环境：Windows 11 x64（125% DPI），已卸载原版小米互联服务，关闭设置窗口后纯 `--daemon` 空载采样 10 秒：

| 版本 / 模式 | 分发体积 | Working Set | Private WS | Commit | 空载平均 CPU | 外部依赖 |
| :--- | :---: | :---: | :---: | :---: | :---: | :--- |
| 官方原版 `hyperConnect.exe` | ~1,026 MB | ~670 MB | — | — | — | Electron + 闭源 DLL |
| 旧版 C# 壳 `v1.4.2` + `MiPcContinuity.exe` | 225 KB + 193.3 MB 引擎 | 104.7 MB | 58.3 MB | — | — | .NET 4.x + 原版安装 |
| `v2.0.0` Rust 后台 (`--daemon`) | 9.80 MB | 21.1–26.6 MB | 3.11–4.70 MB | 4.06–4.70 MB | 0.63% | 零原厂 / 零 OpenSSL |
| **`v2.1.0` Rust 后台 (`--daemon`)** | **9.89 MB** | **22.39 MB** | **3.15 MB** | **4.12 MB** | **0.16%** | **仅系统 DLL** |

### 分层架构

| 分层 | Crate / 组件 | 职责 |
| :--- | :--- | :--- |
| **线协议层** | `crates/proto` (`mi-proto`) | `prost` 0.14 编译的 Lyra / Auth / Mirror / MiExpress TLV 与纯 Rust AES-128-GCM |
| **独立协议核** | `crates/core` (`mi-core`) | 常驻 `MdnsWatcher`、无锁提示 KCP/LAN 传输、P-256 ECDH/ECDSA 双向认证、扫码登录、MiShare 双向传输、Universal Clipboard、5 MB 自动轮转日志 |
| **桌面端与守护进程** | `crates/app` (`mi-hyperconnect`) | `--daemon` 守护 + 认证 loopback IPC + Win32 托盘双击唤起 + 原生 DPI 抗锯齿悬浮窗 + 浅色 `egui` 设置中心 + 日志诊断器 |

---

## 快速安装（推荐）

### 方式一：下载 Release 一键包（无需配置环境）

1. **建议先停用/卸载原版小米互联**（如无安装可跳过），避免原版 `micont_service` / `MiPcContinuityService` 冲突。
2. 前往 [**GitHub Releases**](https://github.com/Aurum807/mi-hyperconnect-lite/releases/latest) 下载 **`MiHyperConnectLite-v2.1.0-win64.zip`** 与 **`SHA256SUMS.txt`**（完整变更见 [CHANGELOG.md](CHANGELOG.md)）。
3. **核对校验值（推荐）**：
   ```powershell
   Get-FileHash -Algorithm SHA256 .\MiHyperConnectLite-v2.1.0-win64.zip
   ```
4. **解除锁定并完整解压**：右键 `.zip` → **属性 → 勾选底部「解除锁定」→ 确定**，解压到固定目录（切勿在压缩包内直接运行）。
5. 双击 **`启动小米互联轻量版.bat`**（或 `mi-hyperconnect.exe`），按三步向导扫码登录、选择接收目录并点击「启动服务并关闭窗口」。
6. **（可选）防火墙放行**：若手机/平板向电脑发文件超时，可运行包内的 **`配置防火墙放行(可选).bat`**，仅对 `mi-hyperconnect.exe` 添加「专用网络 / 本地子网」TCP+UDP 入站放行规则（绝不关闭系统全局防火墙）。

### 方式二：从源码自行编译（Windows / Linux）

需要 Rust 工具链、`protoc`（Protobuf 编译器）与 C 编译器（编译内置 `ikcp.c`）：

```powershell
git clone https://github.com/Aurum807/mi-hyperconnect-lite.git
cd mi-hyperconnect-lite
cargo test --workspace
cargo build --release
```

Linux 用户需先安装 `protobuf-compiler pkg-config libgtk-3-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libwayland-dev libdbus-1-dev`。

---

## 常用启动参数

- `mi-hyperconnect`：启动/连接后台服务并打开浅色向导与功能设置窗口
- `mi-hyperconnect --daemon`：纯后台单实例守护模式（含托盘、双击唤起、高 DPI 圆角悬浮窗）
- `mi-hyperconnect --settings`：直接唤起设置中心（关闭即释放全部 GUI 内存）
- `mi-hyperconnect --status`：打印配置、账号与局域网发现设备
- `mi-hyperconnect --send <文件...>`：直发文件到局域网首个小米设备
- `mi-hyperconnect --preview-step 1|2|3|4`：示例数据预览 3 个主界面与日志诊断弹窗

---

## 一键卸载与还原

1. 右键系统托盘图标 → **退出小米互联轻量版**，或双击包内 **`一键卸载还原.bat`**（自动结束进程并清理 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\MiHyperConnectLite` 自启项）。
2. 如曾运行 `配置防火墙放行(可选).bat`，可在管理员 PowerShell 运行 `scripts\config-firewall.ps1 -Remove` 移除规则。
3. 如需彻底删除本地凭证、配置与日志，手动删除以下目录即可：
   - `%LOCALAPPDATA%\aurum807\mi-hyperconnect-lite`
   - `%APPDATA%\aurum807\mi-hyperconnect-lite`

---

## 常见问题排查

- **传输失败时如何快速定位？** 双击托盘打开 **「功能与设置」** → 点击底部 **「解析日志」** → 查看自动诊断结果，点击 **「复制反馈报告」** 粘贴至 GitHub Issue 或发送至 `lizijin542@gmail.com`。
- **平板/手机 → 电脑发文件失败并提示 `36018`（MiShare P2P/LAN 冲突）**：请先确认已停用/卸载原版小米互联 `micont_service` 与 `MiPcContinuityService`，升级至 `v2.1.0` 后复现一次并点击「解析日志」导出报告（本版已回显 `LogicalSync trust` 并补充对端服务能力 hex 日志，方便持续适配不同 HyperOS 机型）。
- **连接超时 / 无法发现设备**：确认电脑与手机/平板同一局域网、无 AP 隔离、电脑网络为「专用网络」，并在 Clash/Mihomo 等代理中开启 **绕过局域网（`192.168.0.0/16`）**。
- **Windows SmartScreen 提示「已保护你的电脑」**：个人开源项目暂未购买商业代码签名证书，核对 `SHA256SUMS.txt` 后右键解除锁定或点击「更多信息 → 仍要运行」即可。
- **诊断日志位置**：`%LOCALAPPDATA%\aurum807\mi-hyperconnect-lite\data\logs\daemon.log`（超过 5 MB 自动轮转至 `daemon.log.1`）。

---

## 免责声明

- 本项目为个人开源、非商业的独立实现，与小米科技有限责任公司无任何隶属或授权关系。
- 「小米」「小米互联」等相关商标与版权归小米科技有限责任公司所有。
- 本项目不包含任何小米官方专有二进制文件、DLL 或商标 Logo，不收集或上传任何用户数据或账号凭据。

## License

[MIT](LICENSE)

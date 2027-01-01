<p align="center">
  <img src="docs/images/logo.svg" width="96" alt="Mi HyperConnect Lite">
</p>

<h1 align="center">小米互联轻量版 · Mi HyperConnect Lite (Rust)</h1>

<p align="center">
  <b>Same drop, standalone &amp; ultra-light — native Xiaomi HyperConnect file transfer (50–60 MB/s) &amp; cross-device clipboard sync on Windows &amp; Linux with zero official binaries.</b><br>
  <b>同样的互传，彻底独立更轻盈 —— Rust 原生驱动小米互联多设备同时在线、双向互传（实测最快 50–60 MB/s）与剪贴板同步，零原厂二进制与零 OpenSSL（仅内置 skywind3000/kcp 单文件 C 实现 ikcp.c），v2.2.2 实测常驻约 22.2 MB（专用内存约 3.8 MB）。</b>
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
  <img alt="Peak Speed 50-60 MB/s" src="https://img.shields.io/badge/Peak%20Speed-50--60%20MB%2Fs-F59E0B">
  <img alt="Daemon RAM 22.2MB (v2.2.2)" src="https://img.shields.io/badge/RAM-~22.2%20MB%20(Private%20~3.8%20MB)-16A34A">
  <img alt="No Official Binaries or OpenSSL" src="https://img.shields.io/badge/Binaries-Zero%20Official%20%7C%20No%20OpenSSL-2563EB">
  <img alt="Release v2.7.0" src="https://img.shields.io/badge/Release-v2.7.0-6366F1">
  <img alt="License MIT" src="https://img.shields.io/badge/License-MIT-0EA5E9">
</p>

<p align="center">
  <b>反馈与建议</b>：使用过程中有任何问题、Bug 反馈或功能建议，欢迎在设置页点击「解析日志 → 复制反馈报告」后发邮件至 <a href="mailto:lizijin542@gmail.com"><b>lizijin542@gmail.com</b></a>，或在 GitHub 提交 Issue。
</p>

> [!WARNING]
> **非官方 / 合规与定位说明**
> - 本项目为**个人开源、非商业**的独立协议兼容实现，与小米公司无任何隶属、授权或合作关系。
> - 仓库与 Release **不包含**任何小米官方闭源二进制、DLL、驱动或官方 Logo 商标资产；使用本项目自绘双向箭头图标（`docs/images/logo.svg`）。
> - **与旧版 `v1.4.x` 的明确边界**：旧版 `v1.4.x` 是基于官方 `MiPcContinuity.exe`（约 1 GB 安装体）的轻量外壳；自 `v2.0.0` 起已用 **Rust 原生协议栈** 重写（零官方闭源依赖，仅内置 `skywind3000/kcp` 单文件 C 实现 `ikcp.c`），**完全脱离原版独立运行**。若电脑仍安装原版小米互联，建议先停用/卸载原版，避免双服务端口与会话冲突。
> - **官方来源与签名说明（杀毒软件误报说明）**：本项目仅通过 [GitHub Releases](https://github.com/Aurum807/mi-hyperconnect-lite/releases) 发布，无任何第三方下载站。因暂未购买商业代码签名证书，且应用内自动更新会调用临时脚本完成旧进程退出与覆盖重启，部分杀毒软件（如 **卡巴斯基**、Windows Defender 等）可能对新版本产生**启发式误报**或提示 SmartScreen。处理建议：先核对 Release 附带的 **`SHA256SUMS.txt`** 确认文件完整未被篡改；右键 `.zip` 属性勾选「解除锁定」后再解压，或将程序目录加入杀毒软件信任/排除列表；若应用内更新被拦截，可手动从 Releases 下载压缩包校验后覆盖。也可将误报文件提交至 [Kaspersky OpenTIP](https://opentip.kaspersky.com/) 反馈，或从源码本机编译。
> - **隐私与最小权限**：账号凭证、设备私钥与配置保存在本机私有目录（`%LOCALAPPDATA%\aurum807\mi-hyperconnect-lite\`）。私有**文件**写入（`write_private_file_sync` / `open_private_append_file`）在 Windows 上会为该文件句柄设置受保护 DACL（`D:P(A;;FA;;;SY)(A;;FA;;;{sid})`，若设置失败会记录告警并继续），并拒绝符号链接/重解析点；Windows 下**目录**创建仅校验非重解析点，未单独对目录本身设置受保护 DACL（Linux/Unix 下目录为 `0700` 并校验属主与权限位，私有文件为 `0600`，支持架构上的追加文件附加 `O_NOFOLLOW | O_CLOEXEC`）。接收落盘的文件在 NTFS 分区自动写入 `Zone.Identifier`（Mark-of-the-Web，`ZoneId=3`）以保留 SmartScreen 提示。mDNS 发现会过滤虚拟/TUN/VPN/PPP/`198.18.0.0/15`/`192.168.49.0/24` 接口，仅绑定可用局域网 IPv4 接口；出站 LAN UDP/KCP 与 MiExpress TCP 绑定本机物理网卡 IPv4（Windows 附加 `IP_UNICAST_IF`）。**入站 MiExpress TCP** 监听 `0.0.0.0:0` 临时端口，但在 `accept` 层严格限制来源仅允许当前会话已认证对端 IPv4、本机地址/可用局域网接口（兼容 Clash/Mihomo 等本地透明代理）与 `198.18.0.0/15` fake-IP 代理来源，且每个分块仍经临时密钥 `AES-128-GCM` 认证加密。
> - **发现与握手隐私提示**：局域网 mDNS 发现（`_lyra-mdns._udp.local.`，`AppData`）仅浏览并解析对端广播的设备名、KCP 端口与设备类型（不对外广播未监听端口，也不解析或携带 `uid_feature`）；但在建立连接后的 `PhysicalSync` 握手中，Lyra 协议会携带 `account_id`（`uid` 的大写 SHA-256 十六进制摘要）前 4 个 ASCII 十六进制字符（16 位）作为账号匹配特征。同局域网设备若发起连接或嗅探，可能获知公开设备证书或对该短前缀做离线比对，因此建议仅在可信的专用局域网（Private Network）中使用。诊断反馈报告的自动脱敏（用户名、常见令牌、局域网 IP、IPv6、MAC、邮箱等）为尽力而为，公开分享前请人工复核。

> [!IMPORTANT]
> 本项目底层协议与 framing 定义基于 MIT 开源项目 [ZeroFormStudio/HyperClix](https://github.com/ZeroFormStudio/HyperClix) 与 `skywind3000/kcp`（详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)）。

---

## 界面预览

延续简洁清爽的 **浅色模式三步向导 + 可扩展设置中心**，新增独立 **发送文件** 窗口（支持拖拽、文件夹与多设备直发）；全部窗口启用 Windows 11 原生 DWM 圆角与 `Per-Monitor V2` 高 DPI 抗锯齿渲染。

<table>
  <tr>
    <th align="center">① 账号登录</th>
    <th align="center">② 功能与设置</th>
    <th align="center">③ 启动运行</th>
    <th align="center">④ 日志诊断与反馈</th>
    <th align="center">⑤ 发送文件窗口</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/images/step-1-login.png" width="175" alt="第一界面：账号登录"></td>
    <td align="center"><img src="docs/images/step-2-settings.png" width="175" alt="第二界面：功能与设置"></td>
    <td align="center"><img src="docs/images/step-3-launch.png" width="175" alt="第三界面：启动运行"></td>
    <td align="center"><img src="docs/images/step-4-diagnostics.png" width="175" alt="日志诊断与反馈"></td>
    <td align="center"><img src="docs/images/step-5-send.png" width="175" alt="独立发送文件窗口"></td>
  </tr>
  <tr>
    <td align="center"><sub>内置小米账号扫码登录<br>实时加载昵称与圆形头像</sub></td>
    <td align="center"><sub>接收目录、剪贴板/悬浮窗<br>自启、托盘与右键菜单开关</sub></td>
    <td align="center"><sub>汇总确认后转入纯后台<br>释放全部 GPU/字体内存</sub></td>
    <td align="center"><sub>手动解析常见失败原因<br>一键复制脱敏反馈报告</sub></td>
    <td align="center"><sub>拖拽文件/文件夹直发<br>右键与「发送到」一键唤起</sub></td>
  </tr>
</table>

<sub>*预览图为内置 <code>--preview-step 1|2|3|4|5|6</code> 导出的真实渲染界面（<code>6</code> 为右键紧凑发送模式），采用示例演示数据，不含任何个人隐私信息。*</sub>

---

## 核心亮点

- **动画效果与浅色界面全面升级（`v2.7.0`）**：设置中心二级页支持 `240ms` `ease_out_cubic` 滑入/渐隐过渡；首页与设置列表内置 `egui_glow` 双通道渐进式高斯毛玻璃模糊（滚动淡入淡出更自然）；分组卡片、鼠标映射与右键菜单选项支持逐列错峰展开动画；Windows 托盘在双击模式下升级为自绘 `16pt` 圆角浅色菜单（零 GPU 后台），点击「妙享桌面」平滑滑入二级手机列表；应用内更新成功后自动展示一次更新日志，修复高 DPI 下底部描边裁切并统一为全宽蓝色圆角关闭按钮。
- **妙享桌面独立模块（`mi-mirror-v1.0.2`，Windows x64 / ARM64）**：主程序保持轻量免安装、零官方二进制；可选模块独立托管于 [**Aurum807/mi-hyperconnect-modules**](https://github.com/Aurum807/mi-hyperconnect-modules)。Windows 主程序已按架构分别内置经过校验的 `mi-mirror-v1.0.2`（支持底部悬浮三键圆角亚克力样式、三键常显设置、鼠标右键/中键/双侧键映射及键盘转发），缺失或升级时支持 **GitHub 直连 / 国内加速镜像（`gh-proxy.com`）** 下载与离线本地 `.zip` 安装，并由 `mi-mirror-extract.exe` 在本机离线提取校验官方组件（绝不运行官方安装包）。
- **模块开放范围说明**：旧版内置 BLE 蓝牙后端已移除，**当前版本暂不支持通过蓝牙发起跨局域网互传**，请在同一局域网内传输文件。新版蓝牙附近发现（`mi-ble`）、手机相机（`mi-camera`）、手机通知（`mi-notify`）仍处开发阶段，**`v2.7.0` 正式版扩展中心仅开放妙享桌面（`mi-mirror`）**，生产版 EXE 亦不内嵌这三个模块的 ZIP 包。
- **应用内一键配置 Windows 防火墙（零脚本防杀软误报，`v2.5.0` 新增）**：在「功能与设置」新增 **「Windows 防火墙入站放行 → 一键配置」**，采用 100% 原生 Windows COM API（`INetFwPolicy2` / `INetFwRule`）+ 自提权，零 PowerShell/CMD 派生，兼容卡巴斯基等安全软件不误报，一键放行局域网 / 热点 / Wi-Fi 直连本地子网入站规则。
- **小米云端设备名同步、退出自动解绑与剪贴板定向同步**：启动/登录/改名时同步自定义名称至小米云端，退出账号时先尝试云端解绑本机设备以减少手机端残留旧电脑图标；支持**剪贴板按设备白名单定向同步**与**实验性局域网 PC 传 PC 开关**（默认关闭）；Windows 10 自动开启原生标题栏并优化混合 DPI 多屏坐标与窗口高度。
- **多设备同时在线 & 彻底脱离原版（v2.2.2 实测 ~22.2 MB 内存 / 专用 ~3.8 MB）**：后台采用多设备并行会话池，手机、平板等多台小米设备可同时建立 Lyra 会话并同时看到电脑；关闭设置/发送窗口后 GPU 与字体内存立即归零，空载平均 CPU 低至 **0.00%–0.31%**。
- **开代理 / TUN 也能走物理网卡直连**：通过 Windows `GetIpAddrTable` / `GetIfEntry` 过滤 TUN/PPP/虚拟网卡（即使被重命名），并在全部 LAN UDP/KCP 与 MiExpress TCP 出站套接字上设置 `IP_UNICAST_IF`，让局域网互传流量绕过 Clash / Mihomo / sing-box 等代理或 TUN 路由直连物理网卡，无需关闭系统代理。
- **双模式浅色「发送文件」窗口 + 球状设备排列 + 资源管理器全套入口**：支持第一层「发送到 → 小米互联发送」、第二层经典菜单「显示更多选项 → 用小米互联发送」（紧凑模式仅显示文件名与设备球，点击即发并在完成时展示 2 秒蓝勾/红叉覆盖层后自动切回可添加文件模式）、系统托盘首项「发送文件...」及设置页顶部快捷按钮。
- **窗口位置记忆 & 托盘「双击 / 右键」滑块**：分别记忆设置窗口与发送窗口位置（多屏边界自动钳制且多进程互不覆盖）；设置页支持切换托盘「左键双击打开设置（带圆角浅色右键菜单：妙享桌面二级手机菜单 / 传文件 / 最多 2 个可自定义快捷栏目 / 打开主界面 / 退出）」或「右键单击直达设置（不弹右键菜单）」。「妙享桌面」仅在对应模块就绪时显示且仅列出支持投屏的手机（自动屏蔽平板与电脑）。
- **便携模式与自定义数据目录（`v2.7.0` 新增）**：在「功能与设置 → 本机与存储」支持切换 **默认模式（AppData）**、**便携模式（程序所在目录 `portable-data/`，相对路径解析、不依赖工作目录）** 与 **自定义目录**。路径解析优先级为：`--data-dir` / `MI_HC_DATA_DIR` > `<程序目录>/storage-bootstrap.json` > `<程序目录>/portable.flag`（或 `portable.txt`）> `<默认数据目录>/storage-bootstrap.json` > 系统默认 AppData。迁移采用暂存复制、SHA-256 校验、跨进程迁移文件锁、引导提交与故障恢复日志机制；不会自动移动或删除用户接收文件目录；目标盘拔出或失效时保留原配置并进入恢复提示，避免静默创建空账号。自动更新与卸载还原脚本不会删除便携数据或自定义目录。
- **纯局域网接收（可选）** 如果电脑能发文件到手机，反向传输却在请求 Wi-Fi 直连后超时，可在「账号与登录」选择「纯局域网接收」并重新扫码。也可从「功能与设置 → 文件传输 → 手机与平板传输模式」进入。首次登录默认使用标准模式。
  - 纯局域网模式为手机和平板使用单独的电脑身份（`OTHER_PC`），文件传输只声明局域网能力，不尝试 Wi-Fi 直连或切到手机热点。请让两端处于同一可互通的局域网。无需开启「局域网 PC 互传」。
  - 两种模式分别保存设备记录，退出登录只处理当前身份。切换前请先完成传输，扫码成功后会重建连接。选回「标准模式」并扫码可恢复原来的高速传输选项。取消切换会保留原登录。
  - 该模式只通过局域网发布本机名称，手机可能显示默认名称。运行日志里的 LAN 128 / LAN1 256 表示对端请求局域网，P2P 32 表示对端仍请求直连。部分设备可能拒绝局域网传输。
- **Windows 高速传输与 Wi-Fi 保持（`v2.7.0`）** 默认使用局域网。新增实验性 STA + P2P 并发支持，优先保留现有 Wi-Fi 连接。开启「高速传输」后可展开两个子选项，收起时保留选择。检测到可用的空闲无线网卡时优先使用它连接手机热点。无线网卡已联网时按下表处理。

  | 优先保留当前 Wi-Fi | 允许切换 Wi-Fi | 已联网时的行为 |
  | --- | --- | --- |
  | 开 | 关 | 默认尝试 Windows 原生直连，失败时保留原网络 |
  | 开 | 开 | 尝试原生直连，协商失败且时间允许时改连手机热点 |
  | 关 | 开 | 跳过原生直连，允许改连手机热点 |
  | 关 | 关 | 保留现有网络，优先走局域网 |

  原生直连需要 Windows 已完成 Wi-Fi Direct 配对，且手机及网卡支持。小米账号授权或蓝牙配对不能代替该条件。保留原网络时，部分要求直连的手机可能无法传输。切到手机热点可能暂时断网，结束后程序会尝试恢复原连接。
- **统一 `MiSans` 字体 + `ab_glyph` 自适应超清悬浮窗**：主界面与悬浮窗优先加载系统 `MiSans`，悬浮窗采用纯 Rust `ab_glyph` 光栅化（`12 px` 利落圆角、笔画均匀无模糊），依据设备名长度动态加宽卡片避免机型截断，并支持多行文本预览、`58×58` 圆角图片缩略图与多端剪贴板无回声中继。
- **设置页内置「解析日志 / 日志诊断与反馈」**：手动扫描本地 `daemon.log`（若存在亦涵盖 `ui.log` / `cli.log`），一键识别 `36018`、TCP 超时、mDNS 异常、证书错误、防火墙缺失与右键菜单状态，并生成自动脱敏的 Markdown 报告（尽力而为，公开分享前建议复核）方便反馈。
- **零侵入与跨平台**：全部 OpenSSL 调用已替换为 RustCrypto（`p256` / `ecdsa` / `x509-cert` / `aes-gcm`），零官方二进制 / OpenSSL / FFmpeg / .NET 运行库依赖（仅内置 `skywind3000/kcp` 单文件 C 实现 `ikcp.c`），原生面向 **Windows & Linux**。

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
| `v2.1.0` Rust 后台 (`--daemon`) | 9.89 MB | 22.39 MB | 3.15 MB | 4.12 MB | 0.16% | 仅系统 DLL |
| `v2.2.0` Rust 后台 (`--daemon`) | 10.0 MB | 20.18 MB | 2.67 MB | 3.54 MB | 0.00% | 仅系统 DLL |
| **`v2.2.2` Rust 后台 (`--daemon`)** | **10.23 MB** | **22.20 MB** | **3.75 MB** | **4.79 MB** | **0.31%** | **仅系统 DLL** |

> 性能口径说明：上表 Rust 后台内存数据为 **关闭设置窗口后纯 `--daemon` 空闲监听状态**（未连接活跃传输）采样 10 秒所得；已连接与传输中峰值内存未单独做自动化采样；当前版本 `v2.7.0` 含后续模块化、动画、安全与可靠性加固，尚未单独复测内存基线。实测传输峰值速度 **`50–60 MB/s`**（Wi-Fi Direct 5 GHz SoftAP / 局域网 8 通道加密 MiExpress TCP；不同手机、路由器与无线网卡环境会有差异）。

### 平台功能矩阵

| 功能 | Windows 10 (1607+) / 11 x64 | Windows 11 ARM64（`v2.7.0` 统一正式版） | Linux x86_64 |
| :--- | :---: | :---: | :---: |
| 局域网 mDNS 发现 / 多设备同时在线 | ✅ | ✅（待真机验证） | ✅ |
| 局域网双向互传 / 跨设备剪贴板（含定向白名单） | ✅ | ✅（待真机验证） | ✅ |
| 实验性局域网 PC 传 PC（默认关闭，按需开启） | ✅ | ✅（待真机验证） | ✅ |
| 蓝牙附近发现（`mi-ble`） | 开发中，v2.7.0 正式版暂不开放 | 开发中，v2.7.0 正式版暂不开放 | — |
| 手机通知扩展（`mi-notify`） | 开发中，v2.7.0 正式版暂不开放 | 开发中，v2.7.0 正式版暂不开放 | — |
| 手机相机扩展（`mi-camera`） | 开发中，v2.7.0 正式版暂不开放 | 开发中，v2.7.0 正式版暂不开放 | — |
| 妙享桌面扩展（`mi-mirror`） | ✅（`mi-mirror-v1.0.2` x64） | ✅（`mi-mirror-v1.0.2` ARM64 原生提取器 + AnyCPU 桥；官方 `MiScreenShare.exe` 为隔离 x64 子进程依赖 Win11 Prism 仿真，待真机验证） | — |
| 应用内原生 COM 防火墙一键 UAC 放行 | ✅ | ✅（待真机验证） | — |
| `IP_UNICAST_IF` 物理网卡直连绕过代理 | ✅ | ✅（待真机验证） | —（按系统路由） |
| 5 GHz Wi-Fi Direct SoftAP 接收（`wlanapi.dll`） | ✅ | ✅（待真机验证） | —（仅 LAN 模式） |
| `Zone.Identifier`（Mark-of-the-Web）安全标记 | ✅（NTFS） | ✅（NTFS） | — |
| 私有文件权限保护 | DPAPI 加密凭证 + 受保护 DACL（`D:P`） | DPAPI 加密凭证 + 受保护 DACL（`D:P`） | 目录 `0700` / 文件 `0600` |
| 原生高 DPI 圆角悬浮窗（`MiSans` + `ab_glyph`） | ✅ | ✅（待真机验证） | —（日志输出） |
| 资源管理器经典右键菜单 / 发送到入口 | ✅ | ✅（待真机验证） | — |
| 系统托盘交互 | 双击模式带右键菜单（打开/发送/退出）；右键模式直开设置 | 同 x64 | 带菜单（支持显示图标） |

### 分层架构

| 分层 | Crate / 组件 | 职责 |
| :--- | :--- | :--- |
| **线协议层** | `crates/proto` (`mi-proto`) | `prost` 0.14 编译的 Lyra / Auth / Mirror / MiExpress TLV 与 RustCrypto `AES-256-GCM` 帧加密 |
| **独立协议核** | `crates/core` (`mi-core`) | 常驻 `MdnsWatcher`、无锁提示 KCP/LAN 传输（内置 `skywind3000/kcp` 单文件 `ikcp.c`）、P-256 ECDH/ECDSA 双向认证、`AES-128-GCM`（MiExpress）/ `AES-256-GCM`（通用）、扫码登录、MiShare 双向传输、Universal Clipboard、5 MB 自动轮转日志 |
| **桌面端与守护进程** | `crates/app` (`mi-hyperconnect`) | `--daemon` 守护 + 认证 loopback IPC + Win32 托盘双击唤起 + 原生 DPI 抗锯齿悬浮窗 + 浅色 `egui` 设置中心 + 日志诊断器 |

---

## 快速安装（推荐）

### 方式一：下载 Release 一键包（无需配置环境）

1. **建议先停用/卸载原版小米互联**（如无安装可跳过），避免原版 `micont_service` / `MiPcContinuityService` 冲突。
2. 前往 [**GitHub Releases `v2.7.0`（Latest）**](https://github.com/Aurum807/mi-hyperconnect-lite/releases/latest) 下载对应平台安装包与 **`SHA256SUMS.txt`**：Windows x64 下载 **`mi-hyperconnect-win64.zip`**，Windows 11 ARM64 下载 **`mi-hyperconnect-win-arm64.zip`**，Linux x86_64 下载 **`mi-hyperconnect-linux-x86_64.tar.gz`**（`v2.7.0` 起已统一包含 ARM64 正式资产，并兼容历史 `arm64-v2.7.0` 独立标签通道；完整变更见 [CHANGELOG.md](CHANGELOG.md)）。
3. **核对校验值（推荐）**：
   ```powershell
   Get-FileHash -Algorithm SHA256 .\mi-hyperconnect-win64.zip
   ```
4. **解除锁定并完整解压**：右键 `.zip` → **属性 → 勾选底部「解除锁定」→ 确定**，解压到固定目录（切勿在压缩包内直接运行）。
5. 双击 **`启动小米互联轻量版.bat`**（或 `mi-hyperconnect.exe`），按三步向导扫码登录、选择接收目录并点击「启动服务并关闭窗口」。
6. **（推荐）防火墙入站放行**：若手机/平板向电脑发文件失败或超时，可直接在应用内 **「功能与设置 → Windows 防火墙入站放行 → 一键配置」** 点击放行（纯原生 COM 接口 + UAC 授权，无脚本），或运行包内的 **`配置防火墙放行(可选).bat`**，仅对 `mi-hyperconnect.exe` 添加本地子网 TCP+UDP 入站放行规则（绝不关闭系统全局防火墙）。

### 方式二：从源码自行编译（Windows / Linux）

需要 **Rust ≥ 1.92**（`edition = "2024"`、`rust-version = "1.92"`）、`protoc`（Protobuf 编译器）与 C 编译器（编译内置 `skywind3000/kcp` 的 `ikcp.c`）：

```powershell
git clone https://github.com/Aurum807/mi-hyperconnect-lite.git
cd mi-hyperconnect-lite
cargo test --workspace
cargo build --release
```

Linux 用户需先安装 `protobuf-compiler pkg-config libgtk-3-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libwayland-dev libdbus-1-dev libxdo-dev`。

交叉编译 Windows ARM64（`aarch64-pc-windows-msvc`）需要 VS2022 MSVC ARM64 工具/CRT、`clang`（`ring 0.17.14` 编译 ARM64 汇编必需）与 `protoc`：

```powershell
rustup target add aarch64-pc-windows-msvc --toolchain stable-x86_64-pc-windows-msvc
cargo +stable-x86_64-pc-windows-msvc check --locked --target aarch64-pc-windows-msvc --workspace
cargo +stable-x86_64-pc-windows-msvc build --release --locked --target aarch64-pc-windows-msvc -p mi-hyperconnect
```

---

## 常用启动参数

- `mi-hyperconnect`：启动/连接后台服务并打开浅色向导与功能设置窗口
- `mi-hyperconnect --daemon`：纯后台单实例守护模式（含托盘、双击唤起、高 DPI 圆角悬浮窗）
- `mi-hyperconnect --settings`：直接唤起设置中心（关闭即释放全部 GUI 内存）
- `mi-hyperconnect --send-ui [文件或文件夹...]`：打开浅色「发送文件」窗口（支持拖拽、多选合并与多设备选择）
- `mi-hyperconnect --status`：打印配置、账号与局域网发现设备
- `mi-hyperconnect --send <文件...>`：直发文件到局域网首个小米设备（无界面 CLI）
- `mi-hyperconnect --preview-step 1|2|3|4|5|6`：示例数据预览全部 6 个界面（含诊断弹窗、完整/右键紧凑发送窗口）

---

## 一键卸载与还原

1. 打开设置中心（双击或右键托盘图标，依设置而定）→ 点击底部 **「退出程序」**，或双击包内 **`一键卸载还原.bat`**（自动结束进程并清理 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\MiHyperConnectLite` 自启项、经典右键菜单与「发送到」快捷方式）。
2. 如曾运行 `配置防火墙放行(可选).bat`，可在管理员 PowerShell 运行 `scripts\config-firewall.ps1 -Remove` 移除规则。
3. 如需彻底删除本地凭证、配置与日志，手动删除以下目录即可：
   - `%LOCALAPPDATA%\aurum807\mi-hyperconnect-lite`
   - `%APPDATA%\aurum807\mi-hyperconnect-lite`

---

## 常见问题排查

- **传输失败时如何快速定位？** 双击或右键托盘打开 **「功能与设置」** → 点击底部 **「解析日志」** → 查看自动诊断结果，点击 **「复制反馈报告」** 复核无敏感信息后粘贴至 GitHub Issue 或发送至 `lizijin542@gmail.com`。
- **手机或平板向电脑发送时出现 36018** 请检查两端局域网是否互通、电脑无线网卡是否可用。部分手机要求建立直连，开启高速传输后仍需系统配对、驱动和手机支持并发。若手机拒绝 LAN 回退，文件可能发送失败。
- **连接超时 / 无法发现设备**：确认电脑与手机/平板同一局域网、无 AP 隔离、电脑网络为「专用网络」；`v2.2.x` 已在 Windows 上通过 `IP_UNICAST_IF` 自动绕过代理/TUN 走物理网卡直连，如路由器或软件防火墙仍拦截组播，可在 Clash/Mihomo 等代理中同时开启 **绕过局域网（`192.168.0.0/16`）**。
- **Windows SmartScreen 提示「已保护你的电脑」**：个人开源项目暂未购买商业代码签名证书，核对 `SHA256SUMS.txt` 后右键解除锁定或点击「更多信息 → 仍要运行」即可。
- **诊断日志位置**：`%LOCALAPPDATA%\aurum807\mi-hyperconnect-lite\data\logs\` 下按进程角色分别写入 `daemon.log`、`ui.log` 与 `cli.log`（启用可选 `mi-mirror` 模块后另写 `mi-mirror.log`；超过限制自动轮转至 `.log.1`）。
- **妙享桌面可选模块常见问题**：
  - 旧版显示「待提取依赖」时，更新主程序后在「扩展中心」点击「一键安装并启用」。
  - 提示「官方安装包签名校验失败」或「SHA-256 不一致」：请确认使用小米官方渠道下载的未篡改安装包；若官方发布新版本导致哈希变更，可在命令行使用 `mi-mirror-extract.exe --allow-signed-newer --source <安装包>`（仍严格校验小米官方数字签名）。
  - 卸载妙享桌面模块：在「扩展中心 → 卸载」即可一键移除（可勾选同时清理已提取的官方运行依赖），不影响局域网文件互传与剪贴板功能。

---

## 免责声明

- 本项目为个人开源、非商业的独立实现，与小米科技有限责任公司无任何隶属或授权关系。
- 「小米」「小米互联」等相关商标与版权归小米科技有限责任公司所有。
- 本项目不包含任何小米官方专有二进制文件、DLL 或商标 Logo；作者不运营任何后端服务器，绝不向作者或第三方收集/上传文件、剪贴板或账号凭据，程序仅与同局域网/直连设备及小米官方登录/资料接口通信。

## License

[MIT](LICENSE)

## Windows 扩展安装与本机设置

在「功能与设置」展开「设备与扩展」。进入「本机与存储」可修改设备名和文件接收目录。进入「扩展中心」可管理妙享桌面。首次安装优先校验并使用内置包，缺失或校验失败时按所选来源优先尝试下载，失败后尝试另一来源。妙享桌面会自动查找本机组件与安装包，必要时从小米官网下载约 408 MB，校验完成后自动启用。

Windows x64 / ARM64 主程序已分别内置经 SHA-256 校验的 `mi-mirror-v1.0.2` 对应架构 ZIP，无需单独复制 module-cache。小米官方运行组件不包含在主程序中，三个未完成扩展（`mi-ble`、`mi-camera`、`mi-notify`）亦未内嵌至生产版主程序中。

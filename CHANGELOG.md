# 更新日志 (Changelog)

本项目遵循语义化版本规范，记录每个版本的修复、改进与兼容性说明。

## [v1.4.2] - 2026-12-19

### 新增与优化
- **双击托盘默认打开全新「功能与设置」自定义中心**：
  - 双击系统托盘图标、右键默认加粗项「功能与设置...」，以及后台已运行时再次双击 `MiHyperConnectLite.exe`，均直接打开可自定义的 **「功能与设置」中心**（顶部展示当前账号连接状态栏与「账号与登录 →」入口；`--login` 与首次安装仍走三步向导）。
- **新增 4 项真实可自定义功能开关（即时生效并持久化至 `state.json`）**：
  - **跨设备剪贴板同步**（实时下发 `crossDeviceClipboardEnabled` RPC，并在重连与启动时遵守用户偏好）；
  - **自动接收来文件**（免确认弹窗，收到发送请求后自动接收）；
  - **显示传输进度悬浮窗**（关闭后静默接收，不打扰桌面）；
  - **接收完成后打开目录**（单批接收完成后自动打开保存文件夹，内置 2.5 秒防抖避免多窗口刷屏）。
- **同步更新预览图**：`docs/images/step-2-settings.png` 更新为完整「功能与设置」中心实机渲染效果。

---

## [v1.4.1] - 2026-12-19

### 紧急修复
- 修复 `XiaomiQrLoginClient.FetchUserProfileAsync` 将 `JavaScriptSerializer.DeserializeObject` 返回的 `object[]` 强转为 `ArrayList` 导致 `usersCard` 结果始终为空、头像无法自动下载的问题（改用 `System.Collections.IList` 兼容）。

---

## [v1.4.0] - 2026-12-19

### 重大更新与修复
- **彻底修复扫码登录后仍不显示账号头像的问题**：
  - 查明根因：小米扫码登录 `longPolling` 接口不返回 `nickName` / `icon`，且官方 `smart_share_log` 中留存的旧头像链接哈希已过期返回 **HTTP 404**；
  - 新增 `XiaomiQrLoginClient.FetchUserProfileAsync` 调用小米官方公开 `usersCard` 接口（不携带任何 Token/Cookie），自动拉取最新昵称与合法 HTTPS 头像地址（`IsAllowedXiaomiAvatarUrl` 校验）；
  - 新增 `UiHelper.SaveResizedAvatarPng` 自动居中裁剪缩放至 ≤192px 并原子缓存至本机 `%LOCALAPPDATA%\mi-hyperconnect-lite\icons\`，配合 `.urlhash` 哈希校验与 30 秒失败退避，旧链接 404 时会自动回退 `usersCard` 刷新并持久化至 DPAPI `account.dat`。
- **重构为三步极简浅色向导界面（告别按钮堆砌）**：
  - **第一界面 (`AccountLoginForm`)**：专注账号登录状态与内置扫码，居中大圆形头像 + 昵称 + 在线设备胶囊，轻量文字操作行（切换账号 / 退出登录 / 刷新）+ 单一主按钮。
  - **第二界面 (`SettingsForm`)**：统一收纳「接收文件存储位置」（含可用空间、浏览、打开目录、快捷预设）、「开机自动启动（默认开启）」与「在系统托盘显示图标」两个现代圆角开关，以及扩展功能卡片（后续新增功能统一收纳于此页）。
  - **第三界面 (`LaunchReadyForm`)**：汇总账号、目录、启动偏好与底层引擎状态，单一主按钮「启动服务并关闭窗口」，一键启用引擎（首次含隐私同意）、应用变更路径并自动关闭窗口转入后台静默运行。
- **全面升级抗锯齿圆角渲染与文档预览**：
  - 新增 `RoundedButton`、`RoundedPillLabel`、`RoundedCardPanel`、`ModernToggle` 与 `ResolveOpaqueBackColor` 透明父背景解析，彻底消除 `Control.Region` 锯齿；
  - 新增 `--preview-step 1|2|3` 隐私安全预览图导出模式（仅使用示例演示数据），并将三界面实机渲染预览与双语介绍同步更新至 `README.md` 与 GitHub 仓库简介。

---

## [v1.3.3] - 2026-12-19

### 体验优化
- **显示真实小米账号昵称与头像**：
  - 针对原生 `interconnect.getAccountStatus` 不返回昵称与头像的限制，新增只读解析本机官方 `smart_share_log` 的 `[Account] GetUserInfo success` 字段（仅提取 `name` 与官方 HTTPS `icon`，不接触或记录任何 `token`），让已通过原版登录的用户也能直接看到真实昵称与圆形头像。
  - 修复 `AccountLoginForm.UpdateAvatar` 只读本地缓存不主动下载的问题：当本地尚无缓存且头像地址为小米官方 HTTPS 域名（`.mi-img.com` / `.xiaomi.com` 等）时，自动异步下载缓存至 `%LOCALAPPDATA%\mi-hyperconnect-lite\icons\` 并即时刷新为圆形头像；未加载完成前显示昵称首字圆标。
- **新增「开机自动启动」与「在系统托盘显示图标」开关**：
  - 在启动页与「自定义文件存储路径」窗口中均同步提供 **开机自动启动（默认开启）** 与 **在系统托盘显示图标（默认开启）** 两个实时开关；
  - 隐藏托盘图标后仍可通过双击 `MiHyperConnectLite.exe` 或 `打开登录界面.bat` 随时唤起窗口；关闭开机自启会同时清理 `HKCU\Run` 与计划任务 `MiHyperConnectLite`。

---

## [v1.3.2] - 2026-12-19

### 修复与交互改进
- **真正关闭启动页并进入独立「自定义文件存储路径」窗口 (`SavePathForm`)**：
  - 将「启用底层互传与剪贴板引擎」升级为 **「启用引擎并进入路径设置 →」**；点击并成功启用后，**立即关闭启动窗口（`AccountLoginForm`）** 并弹出全新的独立浅色 **「自定义文件存储路径」** 窗口（带绿色已启用提示）。
  - 点击启动页的 **「自定义文件存储路径 →」** 同样会关闭启动页并打开该独立窗口；窗口内新增 **「完成并后台运行」** 与 **「← 返回启动页」** 按钮，阶段切换更清晰。
- **全面升级圆角视觉效果**：
  - 全部 5 个窗口（启动页、路径设置页、设备选择窗、来文件确认弹窗、传输进度悬浮窗）启用 **Windows 11 原生 DWM 抗锯齿圆角 + 细灰描边 + 原生阴影**（Windows 10 自动回退圆角裁剪）；
  - 为信息卡片、输入框、主次按钮、快捷预设按钮、设备卡片、悬浮窗任务行及进度条统一加入圆角，并修复极窄进度条 `AddArc` 边界防护。

---

## [v1.3.1] - 2026-12-19

### 体验优化
- **优化 `1000000` 建连超时弹窗文案与排版**：
  - 将经实测确认的首要原因 **「对端代理/VPN 是否绕过局域网」** 置于提示第一位；
  - 精简提示文本并略微增加失败卡片高度，彻底消除高 DPI 下末尾文字被截断的问题。
- **完善排查文档**：`README.md` 补充手机/平板代理（VPN）绕过局域网及分应用绕过（`com.miui.mishare.connectivity` / `com.xiaomi.mi_connect_service`）指引。

---

## [v1.3.0] - 2026-12-19

### 新增特性
- **自定义文件存储路径界面（双阶段页面流转）**：
  - 在第一页面（账号与运行状态页）显示当前接收文件保存位置，并新增 **「自定义文件存储路径 →」** 按钮；点击后会关闭第一页面，平滑切换进入独立的浅色「自定义文件存储路径」设置阶段（同时支持托盘菜单「自定义文件存储路径...」直达及 `Esc` /「← 返回第一页」）。
  - 提供当前生效路径与磁盘可用空间展示、手动输入 + 系统文件夹浏览（`FolderBrowserDialog`）、快捷位置预设（`D:\小米互联服务`、`下载\接收`、`桌面`、`下载目录`）、目录创建与写入权限实时探针校验，以及一键打开当前目录。
  - 保存时同时写入 `state.json`、`HKCU\SOFTWARE\MI\AIoT\MiDrop\download_path` 注册表项并同步调用官方 `interconnect.setFeatureSetting`（`fileTransferSaveDirectory` 与 `downloadPath`）；默认勾选保存后自动平滑重启底层 `MiPcContinuity.exe`（若无传输在进行）并校验回读，确保与原版小米互联共享且立即生效。
- **互传连接失败可见性与排障提示**：
  - 新增监听 `interconnect.analytics.transferConnectResult`、`interconnect.analytics.transferResult`、`interconnect.nativeError` 与 `interconnect.permissionRequired` 事件；当手机/平板建连失败（如 Lyra 数据通道握手超时 `errorCode=1000000`）时，不再静默无提示，而是弹出加高换行、清晰可读的浅色失败卡片（延长展示至 7 秒，悬停可达 16 秒）。
  - 针对 `1000000` 超时自动给出具体排查建议（同局域网、对端亮屏解锁，以及本机运行中的杀毒软件/防火墙如卡巴斯基、火绒等是否拦截 `MiPcContinuity.exe` 入站端口）。
  - 新增只读网络摘要（`interconnect.getNetworkStatus` + 本机网卡状态），在状态页与 `install.ps1` 安装时对「公用网络」给出温和排查提醒（不擅自修改防火墙或安全软件）。

### 稳定性加固（独立于原版主程序运行）
- **后台看门狗与指数退避重连**：`EnsureContinuityConnectedAsync` 自动检测 `micont_service` / `MiPcContinuityService` 健康状态（服务停止时不再空转重启）；对未连接的孤立 `MiPcContinuity.exe`（>18 秒）执行温和重启，重启前轮询等待旧进程彻底退出（最长 2.5 秒），并采用 5s→10s→20s→40s→60s 指数退避，连接成功后清零。
- **管道重连并发防护与状态恢复**：为 `HandlePipeConnectionChanged` 增加代际号 `_pipeConnGen` 防止断线重连竞态；每次重连自动恢复隐私同意、账号同步、跨设备剪贴板与自定义接收路径；兼容解析 `getFeatureSettings` 的嵌套 `settings` 对象结构；为 `InterconnectPipeHost` 补充握手异常与 `ObjectDisposedException` 防护。
- **修复「重试连接」按钮逻辑缺陷**：修正 `AccountLoginForm` 在底层未连接状态下点击「重试连接」却误打开扫码登录页的问题，改为真实触发后台重连并刷新状态。
- **修复刚启动时账号状态误报未登录**：原生 `MiPcContinuity.exe` 启动后约需 1~2 秒异步完成 `GetUserInfo`，现自动短暂等待重试并在握手后补刷一次状态，消除首屏闪烁。
- **原子状态持久化**：`StateStore.Save` 改用临时文件 `.tmp` + `File.Replace` 原子写入，防止异常退出导致 `state.json` 损坏。
- **托盘状态细化**：系统托盘悬停提示实时反映「已就绪 / 正在连接引擎 / 系统服务异常 / 原版运行中 / 已避让管家」。

---

## [v1.2.0] - 2026-12-19

### 新增特性
- **内置官方小米账号扫码登录模块**：
  - 移植官方小米互联 `native-login.ts` 的纯 HTTPS 扫码登录协议（`account.xiaomi.com/longPolling/loginUrl`，`sid=miclaw`），无需再跳转原版 Electron 窗口即可直接在浅色界面内显示二维码、倒计时并轮询登录结果。
  - 登录成功后立即通过 **Windows DPAPI (`CurrentUser`)** 将账号凭据加密持久化至 `%LOCALAPPDATA%\mi-hyperconnect-lite\account.dat`（磁盘零明文 Token，不接触或存储密码），并在启动、重连及启用引擎时自动调用 `interconnect.syncAccount` 同步至底层 `MiPcContinuity.exe`。
  - 支持一键「切换账号（内置扫码）」与「退出登录」（同时清除本机 DPAPI 凭据、本地头像缓存并同步通知底层退出）。
- **本机图标自动提取缓存 + 原创矢量重绘设备图标**：
  - 启动时自动从本机已安装的官方小米互联目录提取 `midrop_logo.ico` 缓存至 `%LOCALAPPDATA%\mi-hyperconnect-lite\icons\`（即使未通过 `install.ps1` 直接双击 EXE 也能正常显示本机图标；开源仓库与 Release 包不包含任何官方版权素材）。
  - 全面重绘 128×128 高 DPI 抗锯齿矢量设备图标（手机 / 平板 / 笔记本，区分我的设备蓝色与附近设备灰蓝色），并在账号状态卡片中支持本机缓存圆形头像或矢量默认头像。

### 问题修复与体验改进
- **修复原版运行期间误报「未连接到底层互联服务」**：打开原版小米互联后，`FetchAccountStatusAsync()` 现在会优先识别让权状态并展示柔和蓝色提示「原版小米互联运行中 · 轻量版已主动让出通道」，同时提供一键 **「结束原版并切回轻量版」** 按钮（后台异步执行不卡 UI）。
- **运行态联动刷新**：当检测到原版 `hyperConnect.exe` 启动或退出时，若状态窗口处于打开状态会自动刷新显示；补充非敏感诊断日志记录 `getAccountStatus` 状态字段。
- **TLS 1.2 显式启用**：启动时强制开启 `SecurityProtocolType.Tls12`，保证旧版 Windows 10 环境下稳定访问小米账号 HTTPS 接口。
- **构建依赖与文档**：`build.ps1` 新增 `/reference:System.Security.dll`；`README.md` 补充 Windows SmartScreen「未签名软件」提示说明与解压前「解除锁定」指引。

---

## [v1.1.0] - 2026-12-19

针对全新电脑安装场景与官方小米互联服务底层（`MiSmartShareDLL.dll` / `app.asar`）进行了 **5 轮全面审计与修复**，显著提升稳定性、兼容性与安全性。

### 第 1 轮：核心协议、界面生命周期与资源泄漏修复
- **移除不存在的原生 RPC 调用**：移除向底层发起的无效 `interconnect.login` / `interconnect.logout` 调用（保留对原生反向请求的响应），避免点击登录报错。
- **重构浅色账号与状态界面 (`AccountLoginForm`)**：
  - 分离账号状态查询与在线设备数刷新，避免设备刷新失败污染登录状态。
  - 增加底层环境摘要（系统服务状态、官方组件检测、冲突状态）。
  - 明确引导用户通过原版小米互联完成扫码登录 / 切换 / 退出账号；仅在用户显式勾选同意隐私政策后调用 `interconnect.acceptPrivacyConsent` 启用底层引擎，并持久化状态至 `%LOCALAPPDATA%\mi-hyperconnect-lite\state.json`。
- **取消重连强制弹窗**：不再在每次管道重连时自动弹出登录界面，仅在首次启动、`--login` 或双击托盘图标时打开。
- **窗口生命周期与异步异常防护**：为全部 4 个窗体拦截 `OnFormClosing` 转为隐藏（仅退出程序时 `AllowClose()`），补齐 `IsDisposed` 检查与全部 `async void` 的 `try/catch`；新增全局 UI/AppDomain 崩溃日志记录至 `daemon.log`。
- **彻底修复 GDI/句柄泄漏**：统一缓存并释放 `Font` / `Icon` / `Region` / `Bitmap` 与控件子树，并调用 `DestroyIcon` 释放非托管图标句柄。
- **非阻塞来文件确认弹窗**：使用浅色 `TransferConfirmForm` 替代会阻塞 UI 线程的 `MessageBox.Show`。
- **动态组件定位与环境检测 (`HyperConnectLocator`)**：优先从注册表 `App Paths\MiPcContinuity.exe`（`HKLM` / `WOW6432Node` / `HKCU`）定位官方安装目录，支持自定义盘符；读取 `HKCU\SOFTWARE\MI\AIoT\MiDrop\download_path` 作为接收目录回退值；使用 `ServiceController` 检测 `micont_service` 与 `MiPcContinuityService`。
- **命名管道安全性加固**：通过 `PipeSecurityHelper` 将两个命名管道（原生互通管道与发送队列管道）限制为仅当前用户 SID 可访问。
- **路径解析与进度渲染优化**：修复 `CommandLineToArgvW` 解析 `"D:\"` 等盘符根目录边界情况；进度值兼容 `0~100` 与 `0~1` 归一化，并增加 ~120ms 刷新节流。
- **后台线程拉起原生引擎**：将 `MiPcContinuity.exe` 启动/重启移出 UI 线程，防止主界面卡顿。
- **原创图标与程序清单**：新增原创多分辨率矢量图标 `assets\app.ico`（16~256px）及 `assets\app.manifest`（`PerMonitorV2`、`asInvoker`、Common Controls v6），编译启用 `/warn:4 /warnaserror+` 并写入完整程序集版本信息。
- **安装/卸载/启动脚本升级**：阻止在临时目录直接运行安装脚本；修正官方图标提取路径为 `Assets\midrop_logo.ico`；新增 `backup\install_state.json` 精确记录安装前状态；计划任务注册失败时自动降级到 `HKCU\Run`；启动脚本采用纯 ASCII + CRLF 并校验压缩包是否完整解压。

### 第 2 轮：冲突判定、弹窗重叠、国际化与线程退出竞态修复
- **修正小米电脑管家冲突判定**：对照官方 `app.asar` 的 `InterconnectConflict` 逻辑，改用「`XiaomiPCManager.exe` 运行中」或「`InterconnectConflict\XiaomiPCManager == 1` 且 `InstallPath\XiaomiPcManager.exe` 真实存在」，避免卸载残留键或 `MiclawSupport` 字段导致误锁定。
- **修复悬浮窗重叠**：`ProgressPopupForm` 与 `TransferConfirmForm` 改为联动定位，当同时显示时确认窗自动堆叠在进度窗上方。
- **区域设置与类型转换安全**：新增 `ValueHelper` 安全解析布尔/整型/长整型/浮点值，所有数值解析均显式使用 `CultureInfo.InvariantCulture`，杜绝非英语区域下解析异常或 `FormatException`。
- **修复退出竞态**：`ExitDaemon()` 在释放 `WaitHandle` 与 `CancellationTokenSource` 前等待后台监听任务退出（超时 1s），并捕获 `ObjectDisposedException`。
- **消除大对象堆 (LOH) 分配**：发送队列管道读取由一次性 `char[256 * 1024]` 改为 `char[4096]` 分块读取并限制上限。
- **异常堆栈保留与体验优化**：`CallRpcAsync` 中 `throw ex;` 改为 `throw;`；修复 `_statusBadge.Region` 释放问题；为登录窗与设备选择窗标题栏等区域绑定拖动；托盘「查看运行日志」在日志尚未生成时自动打开日志目录并气泡提示；在让权/冲突/启动原版时同步收起确认弹窗。
- **脚本健壮性增强**：`build.ps1` 动态使用 `$env:WINDIR` 并回退 32 位 .NET Framework 路径；`uninstall.ps1` 放弃全局静默错误并兼容 v1.0.0 遗留 `backup\hkcu_run.reg` 还原；`open-hyperconnect.ps1` 改为轮询等待进程退出而非固定延时。

### 第 3 轮：并发状态机、来文件队列与高 DPI 布局修复
- **防止传输状态回退**：规范化 `canceled`/`cancelled` 等终态别名；禁止终态被迟到的 `running` 覆盖，也禁止 `running` 被迟到的 `pending` / `waitingPeerConfirm` 覆盖，防止进度条倒退或闪烁；修复 `sendFileTransfer` 返回与 `transferProgress` 抢跑覆盖的问题。
- **多设备来文件请求排队**：`TransferConfirmForm` 支持多条请求排队依次显示（显示 `(+N)` 角标），在对应任务进入 `running` / 终态或管道断开时自动消除。
- **优化传输超时阈值**：将 `pending` / `waitingPeerConfirm` 超时从 15s 提升至 90s，`running` 提升至 60s，避免用户思考或切换热点期间弹窗提前消失。
- **静默拉起与大批量多选**：右键 `--send` 若守护进程未启动则传 `--silent` 静默拉起，避免首次运行弹窗抢占设备选择框；`TrySendToPipe` 支持超过 200KB 路径列表自动分片发送；`--send` 无参数时安全退出。
- **界面防并发竞态与滚动布局修复**：为 `AccountLoginForm.RefreshStatusAsync()` 与 `DevicePickerForm.ReloadDevicesAsync()` 添加代际号防止旧请求覆盖新界面；略微加宽设备选择框并调整卡片间距，避免出现垂直滚动条时 3 列突变为 2 列；修复卡片悬停闪烁；在 `ProtocolMismatch` 后续匹配 `1.0` 时自动复位；统一释放 `Process.GetProcessesByName` 返回的对象句柄。

### 第 4 轮：纯净环境、特殊路径与注册表通配符致命 Bug 修复
- **彻底修复 `HKCU:\Software\Classes\*\shell` 通配符展开问题**：PowerShell `-Path` 会将 `*` 当作通配符扫描全部注册表扩展名子键导致严重卡顿甚至挂起；`install.ps1` 与 `uninstall.ps1` 全部改用 `.NET Registry` API（耗时从 >5s 降至 ~3ms）彻底规避。
- **全脚本支持 `[` `]` 特殊路径**：所有 4 个 PowerShell 脚本的文件与常规注册表操作全部改为 `-LiteralPath`，并补齐 `$env:WINDIR` 空值回退。
- **修复 v1.0.0 升级备份丢失问题**：首次从 v1.0.0 升级安装时（已有 `backup\hkcu_run.reg` 但无 `install_state.json`），自动解析旧备份中原始的 `com.xiaomi.hyperConnect` 自启值且不覆盖旧备份；并使用单遍正则正确还原转义引号与反斜杠。
- **临时目录检测与快捷方式加固**：改为基于 `[IO.Path]::GetTempPath()`、`AppData\Local\Temp`、`INetCache` 精确判断临时解压预览目录；确保 `SendTo` 目录存在、为 `IconLocation` 显式附加 `,0`（兼容含逗号路径）并释放 COM 对象；`.bat` 入口保留脚本退出码。

### 第 5 轮：全量回归验证
- 完成源码静态安全与回归扫描（零 `throw ex;`、零裸 `Convert.ToBoolean`/`Convert.ToInt32`、零区域敏感 `TryParse`、零硬编码盘符路径、零不存在 RPC 调用、零个人隐私或官方版权素材泄漏）。
- 验证全部 4 个 `.ps1` 脚本 UTF-8 BOM 与 AST 语法零错误、3 个 `.bat` 文件纯 ASCII 且零孤立 LF。
- 通过 `/warn:4 /warnaserror+` 编译生成 `MiHyperConnectLite.exe`，核验文件版本 `1.1.0.0`、内嵌多分辨率图标与清单。
- 单元测试通过含 `[ ]` 括号路径与转义引号的 UTF-16 LE `hkcu_run.reg` 解析校验。

---

## [v1.0.0] - 2026-12-19

- 首次发布独立开源版本「小米互联轻量版」。
- 实现常驻低内存双向文件互传、跨设备剪贴板同步（文字 / 图片 / 文件）、右键菜单与「发送到」集成、浅色悬浮进度窗 / 设备选择窗 / 登录状态窗及一键安装与卸载还原脚本。

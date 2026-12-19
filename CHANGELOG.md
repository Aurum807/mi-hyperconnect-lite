# 更新日志 (Changelog)

本项目遵循语义化版本规范，记录每个版本的修复、改进与兼容性说明。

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

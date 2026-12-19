<p align="center">
  <img src="docs/images/logo.svg" width="96" alt="Mi HyperConnect Lite">
</p>

<h1 align="center">小米互联轻量版 · Mi HyperConnect Lite</h1>

<p align="center">
  <b>Same drop, ~600 MB lighter — native Xiaomi HyperConnect file transfer &amp; cross-device clipboard sync on Windows without the heavy Electron app.</b><br>
  <b>同样的互传，少占 ~600 MB —— 无需常驻重型主程序，原生驱动小米互联双向文件互传与跨设备剪贴板同步，零侵入、可一键还原。</b>
</p>

<p align="center">
  <a href="https://github.com/Aurum807/mi-hyperconnect-lite/releases/latest">下载最新版</a> ·
  <a href="#界面预览">界面预览</a> ·
  <a href="#核心亮点">核心亮点</a> ·
  <a href="#架构与内存对比">架构对比</a> ·
  <a href="#快速安装推荐">快速安装</a> ·
  <a href="#常见问题排查">常见问题</a> ·
  <a href="CHANGELOG.md">更新日志</a>
</p>

<p align="center">
  <img alt="Windows 10/11" src="https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D4?logo=windows&logoColor=white">
  <img alt="RAM ~90MB" src="https://img.shields.io/badge/RAM-~90%20MB%20(%E2%88%92600%20MB)-16A34A">
  <img alt="Zero Dependencies" src="https://img.shields.io/badge/Dependencies-Zero%20(.NET%204.x)-2563EB">
  <img alt="Release v1.4.2" src="https://img.shields.io/badge/Release-v1.4.2-6366F1">
  <img alt="MIT License" src="https://img.shields.io/badge/License-MIT-0EA5E9">
</p>

<p align="center">
  <b>反馈与建议</b>：使用过程中有任何问题、Bug 反馈或功能建议，欢迎发邮件至 <a href="mailto:lizijin542@gmail.com"><b>lizijin542@gmail.com</b></a>，或在 GitHub 提交 Issue。
</p>

> [!NOTE]
> **官方来源与签名说明**：本项目仅通过 [GitHub Releases](https://github.com/Aurum807/mi-hyperconnect-lite/releases) 发布，无任何第三方下载站。由于为个人开源项目、暂未购买付费代码签名证书，浏览器下载的压缩包可能会触发 Windows SmartScreen 提示；下载后可右键 `.zip` 属性勾选「解除锁定」或点击「更多信息 → 仍要运行」，每个 Release 均附带 **SHA256** 校验值供核对，也可直接运行 `scripts\build.ps1` 本机零依赖编译。

---

## 界面预览

全新 **三步极简浅色向导**，每个界面只聚焦一件事，拒绝按钮堆砌；全部窗口启用 **Windows 11 原生 DWM 圆角 + 抗锯齿圆角控件**。

<table>
  <tr>
    <th align="center">① 账号登录</th>
    <th align="center">② 功能与设置（托盘默认界面）</th>
    <th align="center">③ 启动运行</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/images/step-1-login.png" width="260" alt="第一界面：账号登录"></td>
    <td align="center"><img src="docs/images/step-2-settings.png" width="260" alt="第二界面：偏好设置"></td>
    <td align="center"><img src="docs/images/step-3-launch.png" width="260" alt="第三界面：启动运行"></td>
  </tr>
  <tr>
    <td align="center"><sub>极简聚焦内置小米账号扫码登录<br>实时加载真实昵称与圆形头像</sub></td>
    <td align="center"><sub>自定义存储路径、4 项功能开关与自启/托盘开关<br>双击托盘图标默认直接打开此页</sub></td>
    <td align="center"><sub>配置汇总确认后一键启动后台服务<br>并自动关闭窗口，平时静默常驻</sub></td>
  </tr>
</table>

<sub>*预览图为内置 <code>--preview-step</code> 导出的真实渲染界面，采用示例演示数据，不含任何个人隐私信息。*</sub>

---

## 核心亮点

- **后台内存直降 ~600 MB**：彻底剥离重型 Electron 主界面（`hyperConnect.exe`，常驻 ~670 MB），仅由轻量原生 C# 守护进程配合官方底层 `MiPcContinuity.exe` 后台静默运行，总内存仅约 **90 MB**。
- **原生双向文件互传**：
  - **手机 / 平板 → 电脑**：自动接收并弹出高 DPI 浅色圆角悬浮进度窗（不抢焦点、完成后自动消失、支持一键打开目录与取消传输）。
  - **电脑 → 手机 / 平板**：资源管理器右键任意文件或文件夹 →「用小米互联发送」或「发送到 → 小米互联发送」，弹出浅色设备选择窗口一键发送。
- **跨设备剪贴板同步**：自动保活原生 `dist_clipboard` 通道，支持 **纯文本、富文本、截图 / 图片与剪贴板文件** 双向同步。
- **内置官方扫码登录 + 真实头像同步**：
  - 直接对接小米账号官方 HTTPS 扫码登录接口（`sid=miclaw`），凭据采用 **Windows DPAPI** 本机加密保存，不接触或保存任何密码。
  - 通过官方公开 `usersCard` 接口自动补齐最新昵称与头像并缩放缓存至本机 `%LOCALAPPDATA%\mi-hyperconnect-lite\icons\`（解决旧日志头像链接失效 404 问题），开源包不包含任何官方版权素材。
- **三步极简向导 + 可扩展设置页**：
  - **第一界面** 专注账号登录；**第二界面** 收纳自定义接收存储位置、开机自动启动（默认开启）、系统托盘显示开关及后续全部新增功能；**第三界面** 汇总确认并一键启动服务、自动关闭窗口转入后台。
- **独立稳定与无缝让权**：内置 `MiPcContinuity.exe` 看门狗、指数退避重连与 `1000000` 建连超时可见提示；按需打开原版小米互联（如妙享桌面）时自动让出管道，退出后自动恢复轻量后台。
- **零侵入、可一键还原**：不修改 `C:\Program Files\MI\` 下任何官方文件，所有右键菜单与自启项均位于当前用户空间（`HKCU`）。

---

## 架构与内存对比

| 对比项 | 官方原版主程序 (`hyperConnect.exe`) | 小米互联轻量版 (`MiHyperConnectLite.exe`) |
| :--- | :---: | :---: |
| **常驻内存** | ~670 MB（含 Electron / Chromium） | **~90 MB**（节省约 600 MB） |
| **双向文件互传** | ✅ 支持 | ✅ 原生协议完整保留 |
| **跨设备剪贴板（文字 / 图片 / 文件）** | ✅ 支持 | ✅ 原生通道自动保活 |
| **内置扫码登录 / 真实头像** | ✅ 支持 | ✅ 官方 HTTPS 扫码 + DPAPI 加密 |
| **自定义接收目录 / 自启 / 托盘开关** | ✅ 支持 | ✅ 独立浅色设置页实时同步 |
| **妙享桌面 / 跨屏协同** | ✅ 支持 | 按需启动原版时自动让权，退出即恢复 |
| **外部运行库依赖** | 内置 Electron | **零依赖**（Windows 自带 .NET 4.x） |

| 分层 | 组件 | 职责 |
| :--- | :--- | :--- |
| **浅色桌面 UI 与守护进程** | `MiHyperConnectLite.exe` (C# / WinForms) | 三步向导、DWM 圆角悬浮进度窗、设备选择窗、系统托盘与看门狗 |
| **原生命名管道桥接** | `\\.\pipe\miclaw-interconnect-generic-<md5>` | 仅限当前用户 SID 访问，4 字节大端长度前缀 + JSON-RPC 2.0 握手 |
| **底层传输引擎** | 官方 `MiPcContinuity.exe` | 负责局域网发现、文件传输、跨设备剪贴板（无需改动官方目录） |

---

## 快速安装（推荐）

### 方式一：下载 Release 一键包（无需配置环境）

1. 确保电脑已安装官方 **小米互联服务**（Windows 版 `2.0.x`）。
2. 前往 [**GitHub Releases**](https://github.com/Aurum807/mi-hyperconnect-lite/releases/latest) 下载最新的 **`MiHyperConnectLite-v1.4.2-win64.zip`**（完整变更见 [CHANGELOG.md](CHANGELOG.md)）。
3. **解除锁定并完整解压**：右键 `.zip` 文件 → **属性 → 勾选底部「解除锁定」→ 确定**，再完整解压到固定目录（例如 `D:\Tools\MiHyperConnectLite`，切勿在压缩包预览窗口内直接运行）。
4. 双击运行 **`一键安装.bat`**。
5. 按照三步向导完成配置即可：
   - **① 账号登录**：点击「扫码登录小米账号」用手机/平板扫码（已有官方登录态可直接「下一步」）；
   - **② 偏好设置**：自定义接收文件存储位置，按需切换「开机自动启动」（默认开启）与「在系统托盘显示图标」；
   - **③ 启动运行**：确认摘要后点击「启动服务并关闭窗口」，即可静默后台运行。

### 方式二：从源码自行编译（零第三方依赖）

Windows 10/11 自带 .NET Framework 4.x 编译器，无需安装 Visual Studio：

```powershell
git clone https://github.com/Aurum807/mi-hyperconnect-lite.git
cd mi-hyperconnect-lite
powershell -ExecutionPolicy Bypass -File .\scripts\build.ps1
```

然后双击 `一键安装.bat` 即可。

---

## 日常使用

- **电脑 → 手机 / 平板**：在资源管理器中右键单个/多个文件或文件夹 →（Win11 点击「显示更多选项」）→ **「用小米互联发送」**，或 **「发送到 → 小米互联发送」**。
- **手机 / 平板 → 电脑**：像平时一样使用小米互传发送，电脑右下角自动弹出浅色圆角进度悬浮窗，完成后自动隐藏。
- **跨设备剪贴板**：在手机或电脑上复制文字、截图、图片或文件，到另一端直接粘贴即可。
- **托盘菜单**：双击系统托盘图标（或右键选择加粗默认项 **「功能与设置...」**）直接打开功能自定义界面，可随时调整接收目录、跨设备剪贴板、自动接收、悬浮窗显示、接收后打开目录、开机自启及托盘图标显示；菜单内也可切换 **账号与登录 / 启动运行状态 / 打开原版小米互联服务 / 查看运行日志**。若隐藏了托盘图标，直接再次双击 `MiHyperConnectLite.exe` 即可唤起功能与设置界面。

---

## 一键卸载与还原

双击运行目录中的 **`一键卸载还原.bat`**，脚本会自动：
1. 停止轻量版进程（若小米电脑管家运行中则不会强杀其底层进程）并移除所有开机自启项（计划任务及 `HKCU\Run`）；
2. 清理自定义右键菜单与「发送到」快捷方式，并无残留还原 `MiDropExtMenu`；
3. 按安装前真实状态恢复原版小米互联开机自启配置。

---

## 常见问题排查

- **Windows 弹出「已保护你的电脑 / SmartScreen」**：个人开源软件暂无付费代码签名证书，可右键 `.zip` 属性勾选「解除锁定」后再解压，或点击「更多信息 → 仍要运行」；也可直接用方式二本机编译。
- **平板或手机发文件到电脑失败 / 提示连接超时 (`1000000`)**：
  1. **首要检查对端代理 / VPN**：请开启 **「绕过局域网」**（对 `192.168.0.0/16` 直连），并将 **小米互传**（`com.miui.mishare.connectivity`）、**互联互通服务**（`com.xiaomi.mi_connect_service`）、**跨屏协同**（`com.xiaomi.mirror`）加入分应用绕过；可先临时断开代理测试确认。
  2. 确认电脑与手机/平板处于同一局域网（关闭访客网络或 AP 隔离），且建连期间对端保持**亮屏解锁**。
  3. 检查 Windows 网络类型：若当前网络为「公用网络」，建议改为「专用网络」。
  4. 若安装有 **卡巴斯基、火绒、360** 等安全软件，请确认未拦截 `MiPcContinuity.exe` 的入站 TCP 高位端口。
  5. 可右键托盘图标「查看运行日志」，或检查 `C:\ProgramData\MI\AIoT\Log\smart_share_log.txt`。
- **提示未检测到官方底层组件 / 服务异常**：请确认已安装官方小米互联服务并至少打开过一次，检查系统服务 `micont_service` 与 `MiPcContinuityService` 是否正在运行。
- **安装了小米电脑管家**：检测到小米电脑管家正在运行或已启用互联接管标记时，轻量版会自动避让；退出管家后自动恢复。
- **Win11 右键找不到「用小米互联发送」**：与原版一样位于第二层右键菜单（点击「显示更多选项」），也可直接使用「发送到 → 小米互联发送」。
- **查看诊断日志**：`%LOCALAPPDATA%\mi-hyperconnect-lite\daemon.log`。

---

## 免责声明

- 本项目为第三方开源轻量化外壳与进程调度工具，依赖用户本机已合法安装的官方小米互联服务底层组件，不包含任何官方专有二进制文件或版权图标素材。
- 「小米」「小米互联」等相关商标与版权归小米科技有限责任公司所有。
- 本项目不收集、不上传任何用户数据或账号凭据。

## License

[MIT](LICENSE)

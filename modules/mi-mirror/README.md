# 妙享桌面可选模块 (`mi-mirror`)

本模块为 **小米互联轻量版 (RS)** 的可选独立进程扩展，负责与小米官方 `MiScreenShare.exe` 通信并提供：

- 独立进程隔离与经过双向 HMAC-SHA256 认证的 `mirror-ipc-v1` 本机回环 IPC
- 官方投屏画面渲染与键鼠/滚轮/键盘原生消息转发（保留原始时间戳与触控元数据）
- 底部「后台 / 主页 / 返回」悬浮导航栏（跟随官方顶部栏显隐，支持 Per-Monitor V2 高 DPI 与多显示器）
- 本地官方依赖提取与校验工具 `mi-mirror-extract.exe`（**纯离线解析，绝不执行官方安装包**，校验数字签名、版本与 SHA-256）

## 合规声明

**本模块压缩包不包含任何小米官方二进制文件（`MiScreenShare.exe`、`libmirror.dll`、`avcodec.dll` 等）。**  
用户须从小米官方渠道获取安装包后，在 RS 应用内「模块下载与管理」点击提取，或双击 `提取官方依赖.bat` 运行 `mi-mirror-extract.exe` 在本机完成提取与数字签名校验。

## 命令行提取用法

```bat
mi-mirror-extract.exe --source "C:\path\to\HyperConnect_AI.exe"
```

可选参数：
- `--out <目录>`：自定义提取目录（默认 `%LOCALAPPDATA%\aurum807\mi-hyperconnect-lite\data\modules\mi-mirror-runtime\Xiaomi`）
- `--verify-only`：仅校验已提取目录的完整性与签名
- `--allow-signed-newer`：当官方安装包版本更新导致哈希与清单不同时，仍严格验证小米官方 Authenticode 数字签名后允许提取
- `--json`：输出 JSON 行进度事件

## 卸载

在 RS 应用内「模块下载与管理 → 妙享桌面 → 卸载」即可一键卸载（可选择同时清除已提取的官方运行依赖），不会影响 RS 的局域网文件互传与剪贴板功能。

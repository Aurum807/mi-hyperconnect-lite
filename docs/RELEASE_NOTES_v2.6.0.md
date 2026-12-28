# Release Notes — `v2.6.0` & `mi-mirror-v1.0.0`

> 状态：本地已构建与验证完毕，**尚未推送 GitHub 或创建正式 Release**（待确认后分别发布主程序 Tag `v2.6.0` 与模块 Tag `mi-mirror-v1.0.0`）。

---

## 一、主程序 Release：`v2.6.0`

**亮点摘要**：正式升级为模块化扩展架构，主程序继续保持轻量免安装、零官方二进制；新增应用内 **「模块下载与管理」** 页面（支持 GitHub 直连 / 国内加速镜像 `gh-proxy.com`）、独立进程 `mi-mirror` 可选模块接入，并整合修复近期 GitHub Issues（`#36`、`#20`、`#22/#26`、`#34/#35`）。

### 主要更新
- **模块化主程序轻量化**：移除宿主内嵌的 D3D11/DXGI/MediaFoundation 视频渲染依赖，未安装可选模块时零妙享桌面入口、零 `CAST` 通道监听、不影响原有局域网互传与剪贴板功能。
- **应用内「模块下载与管理」二级页面**：内置 `mi-mirror` GitHub Releases 下载地址与 SHA-256，支持切换 **GitHub 直连 / 国内镜像 (`gh-proxy.com`)**、进度条与取消下载、离线本地 `.zip` 安装、版本兼容检查、检查更新、一键回退上一版本及卸载（可选一并清理官方运行依赖）。
- **首页自动感知「妙享桌面」入口**：模块安装且依赖就绪后自动出现首页「妙享桌面」卡片与二级设备选择页（实时反映投屏状态，无需 `.flag` 文件或环境变量）。
- **安全与隔离**：独立进程通信采用双向 HMAC-SHA256 认证的 `mirror-ipc-v1` 回环协议，并挂载 Windows Job Object（`KILL_ON_JOB_CLOSE`），插件异常退出不影响主程序，不留残留进程。
- **整合修复**：
  - `#36`：修复 Windows 防火墙规则枚举漏读 `VT_DISPATCH` 及路径环境变量展开问题。
  - `#20`：修复澎湃机型认证后明文 `PeerPortRequest`（对端非零 `full` ID）被误拒问题。
  - `#22/#26`：修复单 Wi-Fi 笔记本切换手机 SoftAP 时旧 LAN 套接字 `10049` 错误误拆会话问题。
  - `#34/#35`：修复 Windows 注册 `"PNG"`、32bpp `CF_DIB`/`CF_DIBV5`（全零 alpha / 回退）及单图 `CF_HDROP` 截图剪贴板读取。
  - 保留 `BUG-1/2/3`、`R2-L01` 与退出账号服务撤回（`WithdrawForLogout`）修复。

### 主程序发布产物
- `mi-hyperconnect-win64.zip`（Windows 10/11 x64 免安装）— `6,000,807` 字节 · SHA-256 `a3d325b8516860fb59593fe93c9c7ff71a0d17902130b99aafd71b2fa5874ccd`
- `mi-hyperconnect-linux-x86_64.tar.gz`（Linux x86_64，由 GitHub Actions 自动构建）

---

## 二、独立模块 Release：`mi-mirror-v1.0.0`（可选，Prerelease，不抢占 `/releases/latest`）

**合规说明**：**本模块压缩包不包含任何小米官方闭源二进制文件**（`MiScreenShare.exe`、`libmirror.dll`、`avcodec.dll` 等）。用户须从本机小米官方互联安装包中通过内置 `mi-mirror-extract.exe` 离线提取并校验（绝不执行官方安装包）。

### 模块包含内容
- `mi-mirror.exe`：独立进程官方投屏桥接与高 DPI 悬浮底部导航栏（后台 / 主页 / 返回）。
- `mi-mirror-extract.exe`：零外部依赖的官方安装包离线提取与数字签名/SHA-256 校验工具（基于纯 Rust `sevenz-rust2`）。
- `module-manifest.json`：模块清单（`schema_version: 1`、`api_version: mirror-ipc-v1`、`min_host_version: 2.6.0`、文件校验与 15 项官方依赖指纹）。
- `README.md`、`LICENSE`、`THIRD_PARTY_NOTICES.md`。

### 模块发布产物
- `mi-mirror-win64.zip`：`540,014` 字节 · SHA-256 `9b864272098c7265f6e4e24d64df6136fcb492760e82e928c8866dc1dafac80f`
- `mi-mirror-extract-win64.zip`：`520,584` 字节 · SHA-256 `b8b39bda8d1f8c765a24765ea7a4609227bdd3658ecbe4101c5dcea61908ba5d`
- `mi-mirror-SHA256SUMS.txt`

### 发布顺序建议
1. 先推送并发布 `mi-mirror-v1.0.0`（设置为 `prerelease: true` 且 `make_latest: false`），确保内置下载链接立即生效且不会干扰主程序自动更新检查。
2. 再推送 `main` 分支与 `v2.6.0` Tag，由 GitHub Actions 自动构建发布 `mi-hyperconnect-win64.zip` 与 `mi-hyperconnect-linux-x86_64.tar.gz`。

# Apple 端小米互传（实验性）

共用 SwiftUI 界面和 Rust 的 `mi-apple` 静态库，支持 Apple 芯片 Mac、iPhone 和 iPad。当前范围是前台收发文件。没有后台接收、系统接收扩展、剪贴板同步或 Wi-Fi Direct。首次认证需要联网登录同一个小米账号，文件经局域网传输。

## 构建

使用 Apple 芯片 Mac、包含目标 SDK 的 Xcode、Python 3.11 以上、`protoc` 和支持仓库所需版本的 Rust。按需安装对应 Rust 标准库。以下命令在仓库根目录运行。

```sh
rustup target add aarch64-apple-darwin aarch64-apple-ios aarch64-apple-ios-sim
python3 apple/build.py macosx
python3 apple/build.py iphoneos
python3 apple/build.py iphonesimulator
```

- macOS 14 以上的构建输出为 `dist/apple/macosx/MiTransfer.app`。
- iOS / iPadOS 17 以上使用同一份 `dist/apple/iphoneos/MiTransfer.ipa`。脚本使用本机临时签名，真机需用自己的开发签名或 AltStore 重新签名。覆盖升级需使用相同账号和应用标识。
- 模拟器产物位于 `dist/apple/iphonesimulator/Payload/MiTransfer.app`。蓝牙发现和局域网互传需要真机验证。
- 传入 `--skip-ipa` 可只构建应用。传入 `--library /path/to/libmi_apple.a` 可复用对应目标的静态库。

## 如何使用

1. 两端连入允许互访的可信 Wi-Fi。小米端开启小米互传，选择「仅同账号设备」。Apple 端扫码登录同一账号，允许本地网络。初次登录按「其他电脑」注册，可能新增一条账号设备记录。
2. 启用「启动和换网时自动连接」。在小米设备不公布局域网地址时，可自愿启用「近距离自动发现」，允许蓝牙并保持两台设备亮屏、靠近。也可手动扫描，或输入已知的局域网地址和端口进行认证。
3. 为区分多台设备，MacBook 或 iPad 用户可选「启用 MacBook 身份」或「启用 iPad 身份」。确认后会向小米申请该机型的独立身份，账号中可能新增一条设备记录。启用后点「本机互传名称 → 改名」。支持单行中文，最多 64 个 UTF-8 字节。保存后重新连接已验证的设备。若收发异常，可关闭新身份切回原来的电脑身份。iPhone 暂用原电脑身份。
4. **发送到小米**　选中目标，点「发送文件」选择一个普通文件，按对方设备提示确认。
5. **从小米接收**　先连接并验证目标，在 Apple 端点「接收一次 → 允许本次接收」，再从小米端的分享面板选择这台设备。仅允许对应设备的下一批文件，开始等待上限 2 分钟，最多 256 个文件及 8 GiB。保持应用在前台。Mac 收件目录为「下载 → 小米互传」，移动端在「文件 → 我的 iPad / iPhone → 小米互传」中查看。

## 同账号下的发现和身份边界

- 优先复用已认证的地址，也支持 Bonjour 的 `_lyra-mdns._udp`。在实测平板的仅同账号模式下，搜索包可能存在，但没有可解析的服务地址。
- 已开启近距离自动发现且记录不可用时，先检查账号提示。遇到不带账号提示的普通广播，仅在唯一、近距离、重复观测的候选满足条件时尝试连接。握手前候选设备可能看到本机名称和短标识，建议避免在名称中写入隐私信息。
- 蓝牙广播、设备名称和 IP 都不作为授信依据。连接先校验同账号身份，再通过协商结果取得局域网端点。蓝牙和 Wi-Fi 上的已验证设备公钥指纹必须匹配。自动恢复已有记录时还要匹配原指纹。换机需手动忘记原地址并重新选择。
- 前台连接不会自动接收文件。进入后台会结束待机连接。登录凭据、证书和最近一次连接记录存放在本机应用支持目录。退出登录会移除本机身份，云端设备需在小米账号中管理。

## 分享面板复现

以下为移植过程中实际观察到的行为。不同系统或互传组件版本可能使用其他显示规则。

| 组件 | 实测版本 |
| --- | --- |
| Xiaomi Pad 9 Pro Max | M367FC，代号 `yingtian` |
| HyperOS | **`OS4.0.7.0.XBMCNXM`**（国行），Android 17，API 37，安全补丁 2026-08-01 |
| 小米互传 `com.miui.mishare.connectivity` | `5.5.2_20261215_1841`（50502） |
| 系统分享面板 `com.android.intentresolver` | `2021-11`（0） |
| 小米互联 `com.xiaomi.mi_connect_service` | `6.0.510.10`（60005101） |
| `com.xiaomi.mirror` | `18.06.01-26.11.24`（180601） |

1. 保持「仅同账号设备」，在 MacBook 与 iPad 上使用「其他电脑」（`OTHER_PC = 21`）身份连接。在小米文件管理中选一个非敏感文件，打开「分享」，无需发送。
2. 即使名称不同，两个条目都会显示「我的／笔记本」。断开 Mac，确认相应条目消失。重新连接后标签仍相同。仅从互联服务收到新名称的日志无法判断最终显示结果。
3. 在各自设备上启用 MacBook（14）和 iPad（12）身份。两者使用分别签发的证书，保留原身份。分享面板应能区分笔记本和平板图标。实测 Mac 从「MacBook Pro」改成「书桌 Mac」再恢复，分享面板同步更新。两台同时在线时实测显示「我的／MacBook」和「我的／iPad」。
4. 原电脑身份（4）在此设备上回传时曾要求 Wi-Fi Direct，出现 36018。切到「其他电脑」（21）后验证过局域网双向收发。身份选择和显示名称影响不同环节，应分开测试。

**验证边界**　上述实机观察来自基于 v2.2.3 的移植构建。iPad Pro 11 英寸（第 4 代）另已实测无历史地址的同账号自动发现。对接 v2.3.2 后，接收改用明确的单次授权回调。仍需在该基线上回归真机双向传输、跨真实路由器换网和 iPhone 真机。不将模拟器构建或图标出现视为文件传输成功。

## 测试

```sh
cargo test --locked --lib -p mi-core -p mi-proto -p mi-apple
mkdir -p target
xcrun swiftc -parse-as-library apple/LyraBeacon.swift apple/Tests/LyraBeaconTests.swift -o target/lyra-check
target/lyra-check
xcrun swiftc -parse-as-library apple/TransferName.swift apple/Tests/TransferNameTests.swift -o target/name-check
target/name-check
```

蓝牙广播格式、分帧和蓝牙到局域网的协商参考 HyperClix，详见[第三方声明](../THIRD_PARTY_NOTICES.md)。

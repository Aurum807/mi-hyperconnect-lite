# Third-Party Notices

This project includes pure-Rust protocol definitions, framing codecs, and core interoperability modules adapted from:

## ZeroFormStudio/HyperClix
- Repository: https://github.com/ZeroFormStudio/HyperClix
- License: MIT License
- Copyright (c) 2026 linglitel

Modifications made for Mi HyperConnect Lite (Rust Edition):
- Replaced OpenSSL bindings with pure-Rust RustCrypto crates (`aes-gcm`, `p256`, `ecdsa`, `x509-cert`, `der`, `sha1`, `sha2`, `hkdf`, `subtle`) to support zero-C-dependency cross-platform builds on Windows and Linux.
- Scoped `crates/core` to cross-platform LAN discovery (`mdns-sd`), KCP transport, QR account login + `usersCard` avatar lookup, Lyra session management, MiShare/MiExpress bidirectional file transfer, and Universal Clipboard protocol sync.
- Built a native Light-Mode `eframe`/`egui` + `tray-icon` + CLI cross-platform frontend (`crates/app`) implementing the 3-step setup wizard and customizable feature hub.

No proprietary Xiaomi binaries, DLLs, SDKs, or copyrighted assets are included in this repository or its release packages.

## skywind3000/kcp
- Vendored under `crates/core/vendor/kcp/` (`ikcp.c`, `ikcp.h`)
- License: MIT License

# Third-Party Notices

This project includes protocol definitions, framing codecs, and core interoperability modules adapted from or vendoring the following third-party open-source projects:

## ZeroFormStudio/HyperClix
- Repository: https://github.com/ZeroFormStudio/HyperClix
- License: MIT License
- Copyright (c) 2026 linglitel

Modifications made for Mi HyperConnect Lite (Rust Edition):
- The Apple GATT transport adapts the BLE fragment format and BLE-to-LAN bootstrap from HyperClix 94b9a26. CoreBluetooth handles characteristic discovery, writes and notifications, with the verified device key pinned across the two connections.
- The Apple client uses the Lyra advertisement format and account hint from HyperClix's BLE scanner, adapted to Swift and CoreBluetooth. The hint alone never authorizes a transfer.
- Replaced OpenSSL bindings with RustCrypto crates (`aes-gcm`, `p256`, `ecdsa`, `x509-cert`, `der`, `sha1`, `sha2`, `hkdf`, `subtle`) to support OpenSSL-free cross-platform builds on Windows and Linux (only `skywind3000/kcp`'s single-file C implementation `ikcp.c` is compiled via `cc`).
- Scoped `crates/core` to cross-platform LAN discovery (`mdns-sd`), KCP transport, QR account login + `usersCard` avatar lookup, Lyra session management, MiShare/MiExpress bidirectional file transfer, and Universal Clipboard protocol sync.
- Built a native Light-Mode `eframe`/`egui` + `tray-icon` + CLI cross-platform frontend (`crates/app`) implementing the 3-step setup wizard and customizable feature hub.

MIT License notice for ZeroFormStudio/HyperClix:

```text
MIT License

Copyright (c) 2026 linglitel

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

No proprietary Xiaomi binaries, DLLs, SDKs, or copyrighted assets are included in this repository or its release packages.

## skywind3000/kcp
- Repository: https://github.com/skywind3000/kcp
- Vendored under `crates/core/vendor/kcp/` (`ikcp.c`, `ikcp.h`, `LICENSE`)
- License file: [crates/core/vendor/kcp/LICENSE](crates/core/vendor/kcp/LICENSE)
- License: MIT License
- Copyright (c) 2017 Lin Wei (skywind3000 at gmail.com)

MIT License notice (copied verbatim from `crates/core/vendor/kcp/LICENSE`):

```text
MIT License

Copyright (c) 2017 Lin Wei (skywind3000 at gmail.com)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

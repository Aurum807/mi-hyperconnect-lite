"""Build Apple silicon apps from the Rust bridge and shared SwiftUI front end."""
import argparse
import os
import plistlib
import shutil
import struct
import subprocess
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
platforms = {
    "macosx": ("aarch64-apple-darwin", "arm64-apple-macos14.0"),
    "iphoneos": ("aarch64-apple-ios", "arm64-apple-ios17.0"),
    "iphonesimulator": ("aarch64-apple-ios-sim", "arm64-apple-ios17.0-simulator"),
}

def run(*args):
    subprocess.run(args, cwd=ROOT, check=True)

def icon(destination, mac):
    # Reuse the original embedded PNG without changing the artwork.
    data = (ROOT / "crates/app/assets/app.ico").read_bytes()
    count = struct.unpack_from("<H", data, 4)[0]
    sizes = {}
    for i in range(count):
        width, _, _, _, _, _, length, offset = struct.unpack_from("<BBBBHHII", data, 6+i*16)
        png = data[offset:offset+length]
        if png.startswith(b"\x89PNG"):
            sizes[width or 256] = png
    if mac:
        entries = b""
        for dim, key in ((16,b"icp4"),(32,b"icp5"),(64,b"icp6"),(128,b"ic07"),(256,b"ic08")):
            if dim in sizes:
                entries += key + struct.pack(">I", len(sizes[dim])+8) + sizes[dim]
        (destination/"AppIcon.icns").write_bytes(b"icns"+struct.pack(">I",len(entries)+8)+entries)
    else:
        (destination/"AppIcon.png").write_bytes(sizes[max(sizes)])

def build(sdk, library, skip_ipa=False):
    rust_target, swift_target = platforms[sdk]
    mac = sdk == "macosx"
    if not library:
        env = os.environ.copy()
        env.setdefault("MACOSX_DEPLOYMENT_TARGET", "14.0")
        env.setdefault("IPHONEOS_DEPLOYMENT_TARGET", "17.0")
        # Leave host procedural macros intact. The linker strips unused app code below.
        env.setdefault("CARGO_PROFILE_RELEASE_STRIP", "none")
        subprocess.run(["cargo","build","--locked","--release","-p","mi-apple","--target",rust_target],
                       cwd=ROOT,env=env,check=True)
        library = ROOT/env.get("CARGO_TARGET_DIR","target")/rust_target/"release/libmi_apple.a"
    output = ROOT/"dist"/"apple"/sdk
    output.mkdir(exist_ok=True,parents=True)
    app = (output if mac else output/"Payload")/"MiTransfer.app"
    if app.exists():
        shutil.rmtree(app)
    contents = app/"Contents" if mac else app
    binaries = contents/"MacOS" if mac else app
    resources = contents/"Resources" if mac else app
    for directory in (binaries,resources):
        directory.mkdir(exist_ok=True,parents=True)
    info = dict(CFBundleDevelopmentRegion="zh_CN", CFBundleDisplayName="小米互传",
        CFBundleName="MiTransfer", CFBundleIdentifier="io.local.mitransfer.apple",
        CFBundlePackageType="APPL",CFBundleExecutable="MiTransfer",CFBundleInfoDictionaryVersion="6.0",
        CFBundleVersion="11",
        CFBundleShortVersionString=tomllib.loads((ROOT/"Cargo.toml").read_text())["workspace"]["package"]["version"],
        NSBluetoothAlwaysUsageDescription="通过蓝牙发现附近的小米设备，核实同账号身份并获取最新的 Wi-Fi 地址。不会自动收发文件。",
        NSLocalNetworkUsageDescription="发现小米设备，核验上次连接过的设备，按你的选择收发文件。",
        NSBonjourServices=["_lyra-mdns._udp"])
    if mac:
        info.update(LSMinimumSystemVersion="14.0",NSPrincipalClass="NSApplication",
                    CFBundleIconFile="AppIcon.icns",NSHighResolutionCapable=True,
                    NSDownloadsFolderUsageDescription="将你同意接收的文件保存到下载目录中的小米互传文件夹。")
    else:
        info.update(MinimumOSVersion="17.0",UIDeviceFamily=[1,2],LSRequiresIPhoneOS=True,
                    CFBundleSupportedPlatforms=["iPhoneOS" if sdk=="iphoneos" else "iPhoneSimulator"],
                    UILaunchScreen={},UIFileSharingEnabled=True,LSSupportsOpeningDocumentsInPlace=True,
                    CFBundleIconFiles=["AppIcon.png"],UISupportedInterfaceOrientations=[
                        "UIInterfaceOrientationPortrait","UIInterfaceOrientationLandscapeLeft",
                        "UIInterfaceOrientationLandscapeRight","UIInterfaceOrientationPortraitUpsideDown"])
    (contents/"Info.plist").write_bytes(plistlib.dumps(info))
    icon(resources, mac)
    for file in ("LICENSE","THIRD_PARTY_NOTICES.md"):
        shutil.copyfile(ROOT/file,resources/file)
    sdk_path = subprocess.check_output(["xcrun","--sdk",sdk,"--show-sdk-path"],text=True).strip()
    run("xcrun","--sdk",sdk,"swiftc","-parse-as-library","-O","-swift-version","5",
        "-target",swift_target,"-sdk",sdk_path,"-import-objc-header","apple/Bridge.h",
        "apple/App.swift","apple/TransferName.swift","apple/Transfer.swift","apple/LyraBeacon.swift","apple/Bluetooth.swift","apple/BluetoothLink.swift",library.resolve(),
        "-module-cache-path",str(ROOT/"target"/"swift-cache"/sdk),
        "-framework","CoreBluetooth","-framework","CryptoKit",
        "-framework","Security","-framework","SystemConfiguration","-lz","-liconv",
        "-Xlinker","-dead_strip","-o",binaries/"MiTransfer")
    run("codesign","--force","--sign","-","--timestamp=none",app)
    run("codesign","--verify","--strict",app)
    if sdk == "iphoneos" and not skip_ipa:
        run("/usr/bin/ditto","-c","-k","--norsrc","--keepParent",output/"Payload",output/"MiTransfer.ipa")
    print(app)

if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("sdk",choices=platforms)
    parser.add_argument("--library",type=Path,help="An already built mi-apple static library for this target")
    parser.add_argument("--skip-ipa",action="store_true",help="Build the device app without exporting an IPA")
    args=parser.parse_args()
    build(args.sdk,args.library,args.skip_ipa)

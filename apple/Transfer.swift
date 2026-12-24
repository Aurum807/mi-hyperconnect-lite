import Combine
import Foundation
import SwiftUI
import UniformTypeIdentifiers
import Darwin
import CoreBluetooth

func currentLANAddresses() -> [String] {
    var head: UnsafeMutablePointer<ifaddrs>?
    guard getifaddrs(&head) == 0, let first = head else { return [] }
    defer { freeifaddrs(first) }
    var result: [String] = []
    for item in sequence(first:first,next:{ $0.pointee.ifa_next }) {
        let entry = item.pointee
        guard let addr = entry.ifa_addr, addr.pointee.sa_family == AF_INET,
              entry.ifa_flags & UInt32(IFF_UP) != 0,
              String(cString:entry.ifa_name).hasPrefix("en") else { continue }
        var ip = UnsafeRawPointer(addr).loadUnaligned(as:sockaddr_in.self).sin_addr
        var buf = [CChar](repeating:0,count:Int(INET_ADDRSTRLEN))
        guard inet_ntop(AF_INET,&ip,&buf,socklen_t(buf.count)) != nil else { continue }
        let text = String(cString:buf)
        if !text.hasPrefix("169.254.") && text != "0.0.0.0" { result.append(text) }
    }
    return result.sorted()
}

struct Reply: Decodable {
    var name: String?
    var ip: String?
    var route: String?
    var packet: Data?
    var active: Bool?
    var lanProfile: Bool?
    var nativeProfile: Bool?
    var port: Int?
    var text: String?
    var signed: Bool?
    var qr: Data?
    var bytes: Double?
    var total: Double?
    var error: String?
}

enum Bridge {
    static func call(_ fields: [String:String]) -> Reply {
        do {
            let request = try JSONEncoder().encode(fields)
            let pointer = String(decoding: request, as: UTF8.self).withCString { mi_request($0) }
            defer { mi_free(pointer) }
            guard let pointer else { return Reply(error: "互传服务没有响应") }
            return try JSONDecoder().decode(Reply.self, from: Data(String(cString: pointer).utf8))
        } catch {
            return Reply(error: "无法读取互传服务的结果")
        }
    }
}

struct Peer: Identifiable, Hashable {
    let name: String
    let ip: String
    let port: Int
    let txt: String
    let instance: String
    var route: String? = nil
    // A port is part of a socket address. Never use localized number grouping.
    var address: String { "\(ip):\(port)" }
    var id: String { route ?? address }
}

final class Discovery: NSObject, ObservableObject, NetServiceBrowserDelegate, NetServiceDelegate {
    @Published var peers = [Peer]()
    @Published var note = "正在查找同一网络上的小米设备…"
    private var browser = NetServiceBrowser()
    private var resolving = [NetService]()

    func restart() {
        stop()
        note = "暂未收到小米设备的局域网地址。请连接同一 Wi-Fi，或用下方蓝牙扫描检查附近广播。"
        browser = NetServiceBrowser()
        browser.delegate = self
        browser.searchForServices(ofType: "_lyra-mdns._udp.", inDomain: "local.")
    }

    func stop() {
        browser.delegate = nil
        browser.stop()
        for service in resolving {
            service.delegate = nil
            service.stop()
        }
        resolving.removeAll()
        peers.removeAll()
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        guard resolving.count < 128 else { return }
        resolving.append(service)
        service.delegate = self
        service.resolve(withTimeout: 8)
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) {
        resolving.removeAll { $0.name == service.name }
        peers.removeAll { $0.instance == service.name }
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didNotSearch errors: [String:NSNumber]) {
        note = "无法搜索。请检查系统设置中的本地网络权限，再点刷新。"
    }

    func netServiceDidResolveAddress(_ sender: NetService) {
        guard let record = sender.txtRecordData(),
              let data = NetService.dictionary(fromTXTRecord: record).first(where: {
                  $0.key.lowercased() == "appdata"
              })?.value, data.count <= 4096 else { return }
        let txt = data.base64EncodedString()
        for raw in sender.addresses ?? [] {
            guard raw.count >= MemoryLayout<sockaddr_in>.size else { continue }
            var address = raw.withUnsafeBytes { $0.loadUnaligned(as: sockaddr_in.self) }
            guard address.sin_family == AF_INET else { continue }
            var buffer = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
            guard inet_ntop(AF_INET, &address.sin_addr, &buffer, socklen_t(buffer.count)) != nil else { continue }
            let ip = String(cString: buffer)
            let response = Bridge.call(["action":"resolve", "ip":ip, "txt":txt])
            guard let port = response.port else { continue }
            let name = response.name ?? ""
            let peer = Peer(name: name.isEmpty ? "小米设备" : name,
                            ip: ip, port: port, txt: txt, instance: sender.name)
            peers.removeAll { $0.id == peer.id || $0.instance == peer.instance }
            peers.append(peer)
            peers.sort { $0.name < $1.name }
            break
        }
    }
}

@MainActor
final class Transfers: ObservableObject {
    @Published private(set) var preferredName = TransferName.load()
    @Published private(set) var nativeReady = false
    @Published private(set) var nativeEnabled = false

    var nativeKind: String? {
        #if os(iOS)
        return UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : nil
        #else
        return "macbook"
        #endif
    }
    var nativeLabel: String { nativeKind == "ipad" ? "iPad" : "MacBook" }
    var nameHint: String {
        nativeEnabled
            ? "小米分享面板会按设备类型显示图标。名称过长时可能被截短。"
            : "当前电脑身份在部分小米分享面板中只显示为「笔记本」。"
    }

    var defaultName: String {
        #if os(iOS)
        return UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone"
        #else
        return nativeEnabled ? "MacBook" : (useLANProfile ? "Mac LAN" : "Mac")
        #endif
    }

    var transferName: String { preferredName ?? defaultName }

    func rename(_ name: String?) {
        guard !busy else { return }
        let oldName = transferName
        TransferName.save(name)
        preferredName = TransferName.load()
        guard oldName != transferName else { return }
        // A parked session retains the name negotiated during its handshake.
        // Reconnect only the already connected, authenticated peer.
        if online {
            let peer = recent
            detach()
            if let peer { run("join", peer:peer) }
        } else {
            message = "已保存互传名称，下次连接时生效。"
            hasError = false
        }
    }
    @Published var recent: Peer?
    @Published var online = false
    @Published var supportsLANProfile = false
    @Published var useLANProfile = false
    private var link: BluetoothLink?
    private var cancelled = false
    @Published var signed = false
    @Published var busy = false
    @Published private(set) var receiving = false
    @Published var message = ""
    @Published var hasError = false
    @Published var qr: Data?
    @Published var fraction: Double?
    @Published var files = [URL]()
    private var folder: URL?
    private var root: URL?

    init() {
        do {
            let fm = FileManager.default
            let base = try fm.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                  appropriateFor: nil, create: true)
            var storage = base.appendingPathComponent("MiTransferApple", isDirectory: true)
            try fm.createDirectory(at: storage, withIntermediateDirectories: true,
                                   attributes: [.posixPermissions: 0o700])
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            try storage.setResourceValues(values)
            #if os(iOS)
            try fm.setAttributes([.protectionKey: FileProtectionType.complete], ofItemAtPath: storage.path)
            let dest = try fm.url(for: .documentDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
            #else
            let dest = try fm.url(for: .downloadsDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
            #endif
            root = storage
            folder = dest.appendingPathComponent("小米互传",isDirectory:true)
            let status = Bridge.call(["action":"status","root":storage.path,"native": nativeKind ?? ""])
            signed = status.signed == true
            supportsLANProfile = status.lanProfile == true
            useLANProfile = supportsLANProfile && !UserDefaults.standard.bool(forKey:"useOriginalPCProfile")
            nativeReady = nativeKind != nil && status.nativeProfile == true
            nativeEnabled = nativeReady && !UserDefaults.standard.bool(forKey:"preferComputerIdentity")
            loadRecent()
            if folder.map({ fm.fileExists(atPath: $0.path) }) == true { listFiles() }
        } catch {
            report(error.localizedDescription)
        }
    }

    func report(_ text: String) {
        hasError = true
        message = text
    }

    func loadRecent() {
        guard signed, !busy, let root else { recent = nil; return }
        let r = Bridge.call(["action":"recent","root":root.path])
        guard let name = r.name, let ip = r.ip, let port = r.port, let route = r.route else {
            recent = nil
            return
        }
        recent = Peer(name:name,ip:ip,port:port,txt:"",instance:"",route:route)
    }

    func bluetoothTag() -> UInt16? {
        struct LoginID: Decodable { let user_id: String }
        guard signed, !busy, let root else { return nil }
        let url = root.appendingPathComponent("identity/credentials.json")
        guard let data = try? Data(contentsOf:url),
              let login = try? JSONDecoder().decode(LoginID.self,from:data) else { return nil }
        return LyraBeacon.localTag(for:login.user_id)
    }

    func listFiles() {
        guard let folder else { return }
        let items = try? FileManager.default.contentsOfDirectory(at: folder,
            includingPropertiesForKeys: [.isRegularFileKey,.isSymbolicLinkKey,.contentModificationDateKey],
            options: [.skipsHiddenFiles])
        files = (items ?? []).filter {
            let info = try? $0.resourceValues(forKeys: [.isRegularFileKey,.isSymbolicLinkKey])
            return info?.isRegularFile == true && info?.isSymbolicLink == false
        }.sorted {
            let dates = [$0, $1].map { (try? $0.resourceValues(forKeys:[.contentModificationDateKey]))?.contentModificationDate ?? .distantPast }
            return dates[0] > dates[1]
        }
    }

    func run(_ action: String, peer: Peer? = nil, source: URL? = nil, hint: NearbyScan.Hint? = nil,
             known: String? = nil, recovery:Bool = false, hold:CBPeripheral? = nil,
             failedJoin:(() -> Void)? = nil) {
        guard !busy, let root, let folder else { return }
        cancelled = false
        var args = ["action":action, "root": root.path]
        args["foreground"] = "1"
        if action == "registerNative" {
            guard let kind = nativeKind, signed, !nativeReady else { return }
            args["native"] = kind
            args["confirm"] = "yes"
        } else if nativeEnabled, let kind = nativeKind {
            args["profile"] = kind
        } else if useLANProfile { args["profile"] = "lan" }
        if let peer {
            args["ip"] = peer.ip
            args["txt"] = peer.txt
            args["route"] = peer.route
        }
        if let known { args["known"] = known }
        if recovery && hint != nil {
            args["recover"] = "1"
            args["route"] = recent?.route
        }
        if peer != nil || hint != nil || known != nil {
            args["device"] = transferName
        }
        if action == "receive" {
            guard peer?.route != nil else { report("请先连接并验证接收设备。"); return }
            args["acceptOnce"] = "yes"
            do { try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true,
                                                         attributes: [.posixPermissions: 0o700]) }
            catch { report(error.localizedDescription); return }
            args["path"] = folder.path
        }
        if let source { args["path"] = source.path }
        let access = source?.startAccessingSecurityScopedResource() ?? false
        receiving = action == "receive"
        busy = true
        hasError = false
        fraction = nil
        message = action == "login" ? "正在获取小米登录二维码…" : "正在处理…"
        Task {
            defer { withExtendedLifetime(hold) {} }
            if let hint {
                message = "正在连接附近设备的蓝牙互联服务…"
                let gatt = BluetoothLink()
                link = gatt
                do {
                    let limit = try await gatt.open(hint.id)
                    args["bleID"] = gatt.sessionID
                    args["limit"] = String(limit)
                } catch {
                    gatt.close()
                    link = nil
                    receiving = false
                    busy = false
                    report(error.localizedDescription)
                    return
                }
            }
            let fields = args
            let result = await Task.detached(priority: .userInitiated) { Bridge.call(fields) }.value
            link?.close()
            link = nil
            if access { source?.stopAccessingSecurityScopedResource() }
            qr = nil
            fraction = nil
            receiving = false
            busy = false
            if let signed = result.signed {
                self.signed = signed
                if !signed {
                    supportsLANProfile = false; useLANProfile = false
                    nativeReady = false; nativeEnabled = false
                }
            }
            online = Bridge.call(["action":"linkState"]).active == true
            loadRecent()
            if action == "registerNative", result.nativeProfile == true {
                nativeReady = true
                switchNative(true)
                return
            }
            if let failure = result.error {
                report(failure)
                if action == "join", !cancelled { failedJoin?() }
            }
            else { message = result.text ?? "" }
            if action == "receive" { listFiles() }
        }
    }

    func poll() {
        guard busy else {
            if online && Bridge.call(["action":"linkState"]).active != true {
                online = false
                message = "设备已离线，可点刷新重新连接。"
            }
            return
        }
        let update = Bridge.call(["action":"progress"])
        if let text = update.text {
            message = text
            qr = update.qr
        }
        if let bytes = update.bytes, let total = update.total, total > 0 {
            fraction = min(1,bytes / total)
        }
    }

    func cancel() {
        cancelled = true
        _ = Bridge.call(["action":"cancel"])
        link?.close()
    }

    func stopBluetooth() { if link != nil { cancel() } }
    func detach() {
        _ = Bridge.call(["action":"detach"])
        if online { message = "" }
        online = false
    }
    func switchProfile(_ lan: Bool) {
        guard supportsLANProfile && !busy && !nativeEnabled else { return }
        detach()
        useLANProfile = lan
        UserDefaults.standard.set(!lan, forKey:"useOriginalPCProfile")
        if let recent { run("join",peer:recent) }
    }
    func switchNative(_ enabled: Bool) {
        guard nativeReady, nativeKind != nil, !busy, enabled != nativeEnabled else { return }
        let reconnect = online
        detach()
        nativeEnabled = enabled
        UserDefaults.standard.set(!enabled, forKey:"preferComputerIdentity")
        message = enabled ? "已启用 \(nativeLabel) 身份。" : "已切回原来的电脑身份。"
        hasError = false
        if reconnect, let recent { run("join",peer:recent) }
    }
}

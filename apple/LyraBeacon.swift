// Lyra service-data layout adapted from HyperClix (MIT, 2026 linglitel).
// See THIRD_PARTY_NOTICES.md. A short tag is only a hint, never authentication.
import Foundation
import CryptoKit

struct LyraBeacon: Equatable {
    let type: UInt8
    let tag: UInt16?
    let name: String?

    static func localTag(for userID: String) -> UInt16? {
        guard !userID.isEmpty else { return nil }
        let bytes = Array(SHA256.hash(data: Data(userID.utf8)).prefix(2))
        return UInt16(bytes[0]) << 8 | UInt16(bytes[1])
    }

    init?(_ data: Data) {
        guard (7...1650).contains(data.count) else { return nil }
        let bytes = Array(data)
        let flags = UInt16(bytes[0]) << 8 | UInt16(bytes[1])
        type = bytes[2]
        var offset = 7
        if flags & 1 != 0 {
            guard bytes.count >= 9 else { return nil }
            tag = UInt16(bytes[7]) << 8 | UInt16(bytes[8])
            offset += 2
        } else {
            tag = nil
        }
        if flags & 2 != 0 { offset += 2 }
        if flags & 4 != 0 { offset += 3 }
        guard offset <= bytes.count else { return nil }
        var display: String?
        while offset < bytes.count {
            let head = bytes[offset]
            offset += 1
            let kind: UInt8
            let length: Int
            if head < 0xa0 {
                kind = head >> 4
                length = Int(head & 15)
            } else {
                guard offset < bytes.count else { return nil }
                kind = head
                length = Int(flags & 0x100 == 0 ? bytes[offset] >> 4 : bytes[offset])
                offset += 1
            }
            guard length <= bytes.count - offset else { return nil }
            if kind == 2 && length > 0 {
                let raw = bytes[offset..<(offset + length)]
                // Beacons often cut a UTF-8 name in the middle of its last scalar.
                let value = String(decoding: raw, as: UTF8.self)
                    .trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn:"\u{fffd}")))
                if !value.isEmpty && !value.contains("\u{fffd}") &&
                    !value.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) }) {
                    display = value
                }
            }
            offset += length
        }
        name = display
    }
}

/// One aggregate per declared class and parse outcome. These values deliberately
/// have no room for a peripheral ID, device name, address or account marker.
struct BeaconStatistics {
    enum Kind: Int, Hashable {
        case tablet, phone, other, unknown
        init(_ type: UInt8) {
            switch type {
            case 2, 3: self = .tablet
            case 1: self = .phone
            default: self = .other
            }
        }
        var title: String {
            switch self {
            case .tablet: return "平板类"
            case .phone: return "手机类"
            case .other: return "其他类型"
            case .unknown: return "类型未知"
            }
        }
    }
    enum Outcome: Int, Hashable {
        case match, different, missing, invalid, empty
        var title: String {
            switch self {
            case .match: return "账号标记相符"
            case .different: return "账号标记不同"
            case .missing: return "未附账号标记"
            case .invalid: return "广播格式无法解析"
            case .empty: return "仅有服务标识"
            }
        }
    }
    struct Key: Hashable {
        let kind: Kind
        let outcome: Outcome
    }
    struct Row: Identifiable {
        let id: Key
        var count: Int = 0
        var peak: Int?
        var signal: String { peak.map { "\($0) dBm" } ?? "无信号值" }
    }
    private var groups: [Key: Row] = [:]
    mutating func record(_ kind: Kind, _ outcome: Outcome, rssi: Int) {
        let key = Key(kind: kind, outcome: outcome)
        var row = groups[key] ?? Row(id:key)
        row.count += 1
        if (-127...20).contains(rssi) { row.peak = max(row.peak ?? -128, rssi) }
        groups[key] = row
    }
    var rows: [Row] {
        groups.values.sorted {
            ($0.id.kind.rawValue, $0.id.outcome.rawValue) < ($1.id.kind.rawValue, $1.id.outcome.rawValue)
        }
    }
    var tabletNote: String {
        if groups[Key(kind:.tablet, outcome:.match)] != nil {
            return "收到标记相符的平板类广播，仍需连接后验证身份。"
        }
        if groups.keys.contains(where: { $0.kind == .tablet }) {
            return "收到平板类广播，无法确认是否来自你的平板。"
        }
        return "未识别到平板类广播。其他类型的广播不能用来判断平板账号。"
    }
}

struct NearbyScan {
    struct Hint: Identifiable {
        let id: UUID
        let type: UInt8
        let title: String
        let signal: Int?
    }
    private var hints = [UUID: Hint]()
    private(set) var statistics = BeaconStatistics()
    private(set) var sawService = false
    private(set) var sawData = false
    private(set) var sawValid = false
    private(set) var sawUntagged = false
    private(set) var sawOtherTag = false
    private(set) var sawRadioTraffic = false
    private let localTag: UInt16
    init(localTag: UInt16) { self.localTag = localTag }

    // Drop unrelated devices immediately. Don't retain names or identities for
    // untagged, unparseable or other-account advertisements.
    mutating func observe(id: UUID, service: Bool, frames: [Data], rssi: Int) {
        sawRadioTraffic = true
        guard service || !frames.isEmpty else { return }
        sawService = true
        if frames.isEmpty { statistics.record(.unknown, .empty, rssi:rssi) }
        for frame in frames {
            sawData = true
            guard let beacon = LyraBeacon(frame) else {
                statistics.record(.unknown, .invalid, rssi:rssi)
                continue
            }
            sawValid = true
            let kind = BeaconStatistics.Kind(beacon.type)
            guard let tag = beacon.tag else {
                sawUntagged = true
                statistics.record(kind, .missing, rssi:rssi)
                continue
            }
            guard tag == localTag else {
                sawOtherTag = true
                statistics.record(kind, .different, rssi:rssi)
                continue
            }
            statistics.record(kind, .match, rssi:rssi)
            guard hints.count < 24 || hints[id] != nil else { continue }
            let fallback: String
            switch beacon.type {
            case 1: fallback = "小米手机"
            case 2, 3: fallback = "小米平板"
            default: fallback = "小米设备"
            }
            hints[id] = Hint(id: id, type:beacon.type, title: beacon.name ?? hints[id]?.title ?? fallback,
                             signal: (-127...20).contains(rssi) ? rssi : nil)
        }
    }

    var matches: [Hint] {
        hints.values.sorted { ($0.signal ?? -128) > ($1.signal ?? -128) }
    }

    var summary: String {
        if !hints.isEmpty { return "有 \(hints.count) 台设备的账号标记相符，身份尚未验证。" }
        if sawUntagged || sawOtherTag { return "本轮没有匹配的账号标记。广播可能来自其他设备。" }
        if sawValid { return "没有可显示的同账号候选。" }
        if sawData { return "收到服务数据，但无法识别广播格式。" }
        if sawService { return "收到服务标识，未收到可识别的设备数据。" }
        return sawRadioTraffic ? "蓝牙扫描正常，未收到支持的小米广播。" : "未收到蓝牙广播。请检查蓝牙和系统权限。"
    }
}

/// The tablet's legacy, connectable advertisement can reach Apple devices even
/// when the separate extended Lyra service data never arrives. No tag here
/// authenticates a user. Keep only ephemeral IDs and radio quality for one scan.
struct CloseRange {
    private struct Sample {
        var count = 0
        var latest = 0.0
        var signal = 0
    }
    private var samples: [UUID:Sample] = [:]
    private var rejected = Set<UUID>()
    private var overflow = false
    private(set) var ambiguous = false

    static func legacy(serviceListed:Bool, length:Int?, manufacturer:Data?) -> Bool {
        guard serviceListed, length == 24, let manufacturer, manufacturer.count == 22 else { return false }
        return manufacturer.prefix(2) == Data([0x8f,0x03])
    }
    mutating func observe(id:UUID, connectable:Bool, legacy:Bool, tagged:Bool, mismatch:Bool,
                          rssi:Int, now:Double) {
        if mismatch {
            if rejected.count >= 32 { overflow = true; return }
            rejected.insert(id)
            samples.removeValue(forKey:id)
            return
        }
        guard connectable, legacy || tagged, !rejected.contains(id), (-62 ... -1).contains(rssi) else { return }
        if samples.count >= 16 && samples[id] == nil { overflow = true; return }
        var s = samples[id] ?? Sample()
        s.count += 1
        s.latest = now
        s.signal = rssi
        samples[id] = s
    }
    mutating func unique(now:Double, tagged:[NearbyScan.Hint]) -> NearbyScan.Hint? {
        ambiguous = overflow || samples.count > 1
        guard !ambiguous, let (id, s) = samples.first, s.count >= 2, now >= s.latest, now - s.latest <= 3 else { return nil }
        return tagged.first { $0.id == id } ?? NearbyScan.Hint(id:id,type:0,title:"附近的小米设备",signal:s.signal)
    }
}

/// Trigger once after local IPv4 addresses have settled. Ignore short flaps
/// and VPN changes. We do not need SSIDs or location permission.
struct LocalNetworkChange {
    private var stable: [String]?
    private var pending: [String]?
    private var since = 0.0
    mutating func update(_ ips:[String], now:Double) -> Bool {
        if stable == nil { stable = ips; return false }
        if ips == stable { pending = nil; return false }
        if pending != ips { pending = ips; since = now; return false }
        guard now - since >= 1.5 else { return false }
        stable = ips
        pending = nil
        return !ips.isEmpty
    }
}

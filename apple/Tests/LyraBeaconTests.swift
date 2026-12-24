// Run with swiftc apple/LyraBeacon.swift apple/Tests/LyraBeaconTests.swift -o ... (no accounts or radio needed).
import Foundation

@main
struct LyraBeaconTests {
    static func main() {
        let uidTag = LyraBeacon.localTag(for:"abc")!
        precondition(uidTag == 0xba78 && LyraBeacon.localTag(for:"") == nil)
        let header: [UInt8] = [0,1,3,0,0,0,0,0xba,0x78]
        let pad = Data(header + [0x23] + Array("Pad".utf8))
        let result = LyraBeacon(pad)!
        precondition(result.name == "Pad" && result.tag == uidTag && result.type == 3)
        for n in 0..<9 { precondition(LyraBeacon(pad.prefix(n)) == nil) }
        for n in 10..<pad.count { precondition(LyraBeacon(pad.prefix(n)) == nil) }
        precondition(LyraBeacon(Data(header + [0xa0])) == nil)
        precondition(LyraBeacon(Data(header + [0xa0,0x30,0])) == nil)
        precondition(LyraBeacon(Data(header + [0x22,0x0a,0x0d]))?.name == nil)
        precondition(LyraBeacon(Data(header + [0x23,0x41,0xe7,0x9a]))?.name == "A")
        precondition(LyraBeacon(Data([0,7,3,0,0,0,0,0xba,0x78])) == nil)
        let extended = Data([1,7,3,0,0,0,0,0xba,0x78,1,2,3,4,5,0xa1,2,4,5,0x21,65])
        precondition(LyraBeacon(extended)?.name == "A")
        let id = UUID()
        var scan = NearbyScan(localTag:uidTag)
        scan.observe(id:id,service:false,frames:[],rssi:-99)
        precondition(!scan.sawService && scan.sawRadioTraffic)
        precondition(scan.statistics.rows.isEmpty && scan.statistics.tabletNote.contains("未识别"))
        scan.observe(id:id,service:true,frames:[],rssi:-80)
        precondition(scan.sawService && !scan.sawData)
        precondition(scan.statistics.rows.first?.id.outcome == .empty)
        scan.observe(id:id,service:true,frames:[Data([0]),Data(repeating:1,count:2000)],rssi:-89)
        precondition(scan.sawData && !scan.sawValid)
        precondition(scan.statistics.rows.first { $0.id.outcome == .invalid }?.count == 2)
        let unknown = Data([0,0,3,0,0,0,0,0x21,65])
        var other = pad
        other[7] = 0
        scan.observe(id: UUID(),service:true,frames:[unknown,other],rssi:-34)
        precondition(scan.sawOtherTag && scan.sawUntagged && scan.matches.isEmpty)
        let anonymous = scan.statistics.rows.filter { $0.id.kind == .tablet }
        precondition(anonymous.map { $0.id.outcome } == [.different,.missing])
        precondition(anonymous.allSatisfy { $0.count == 1 && $0.peak == -34 })
        precondition(scan.statistics.tabletNote.contains("无法确认"))
        precondition(!String(describing:anonymous).contains("Pad"))
        scan.observe(id:id,service:false,frames:[pad],rssi:127)
        precondition(scan.matches.count == 1 && scan.matches[0].signal == nil)
        precondition(scan.statistics.rows.first?.peak == nil)
        precondition(scan.statistics.tabletNote.contains("仍需连接"))
        scan.observe(id:id,service:true,frames:[Data(header)],rssi:-41)
        precondition(scan.matches.count == 1 && scan.matches[0].title == "Pad" && scan.matches[0].signal == -41)
        for _ in 0..<50 { scan.observe(id:UUID(),service:true,frames:[pad],rssi:-90) }
        precondition(scan.matches.count == 24)
        let row = scan.statistics.rows[0]
        precondition(row.id.kind == .tablet && row.id.outcome == .match)
        precondition(row.count == 52 && row.signal == "-41 dBm")
        precondition(!String(describing:scan.statistics.rows).contains(id.uuidString))
        precondition(BeaconStatistics.Kind(1) == .phone && BeaconStatistics.Kind(99) == .other)
        precondition(BeaconStatistics.Kind(2) == .tablet)
        let m = Data([0x8f,0x03] + Array(repeating:0,count:20))
        precondition(CloseRange.legacy(serviceListed:true,length:24,manufacturer:m))
        precondition(!CloseRange.legacy(serviceListed:false,length:24,manufacturer:m))
        precondition(!CloseRange.legacy(serviceListed:true,length:23,manufacturer:m))
        precondition(!CloseRange.legacy(serviceListed:true,length:24,manufacturer:Data(repeating:1,count:22)))
        var close = CloseRange()
        func heard(_ device:UUID, _ level:Int, _ t:Double, mismatch:Bool=false) {
            close.observe(id:device,connectable:true,legacy:true,tagged:false,mismatch:mismatch,rssi:level,now:t)
        }
        heard(id,-75,0)
        heard(id,-49,1)
        precondition(close.unique(now:1,tagged:[]) == nil)
        heard(id,-47,2)
        precondition(close.unique(now:3,tagged:[])?.id == id)
        precondition(close.unique(now:6,tagged:[]) == nil)
        heard(UUID(),-41,2)
        precondition(close.unique(now:3,tagged:[]) == nil && close.ambiguous)
        close = CloseRange()
        heard(id,-40,1)
        heard(id,-40,2,mismatch:true)
        heard(id,-40,3)
        heard(id,-40,4)
        precondition(close.unique(now:5,tagged:[]) == nil)
        var state = LocalNetworkChange()
        precondition(!state.update(["192.168.1.20"],now:0))
        precondition(!state.update([],now:1))
        precondition(!state.update(["192.168.1.20"],now:2))
        precondition(!state.update(["10.7.2.5"],now:3))
        precondition(!state.update(["10.7.2.5"],now:4))
        precondition(state.update(["10.7.2.5"],now:5))
        precondition(!state.update(["10.7.2.5"],now:10))
        precondition(!state.update([],now:11))
        precondition(!state.update([],now:13))
        precondition(!state.update(["10.7.2.5"],now:14))
        precondition(state.update(["10.7.2.5"],now:16))
        print("PASS • ordinary Xiaomi advertisements, proximity, ambiguity, mismatched tags, staleness and network changes")
        var seed: UInt32 = 7953
        for n in 0..<4096 {
            let bytes: [UInt8] = (0..<(n % 137)).map { _ in
                seed = seed &* 1664525 &+ 1013904223
                return UInt8(truncatingIfNeeded:seed >> 20)
            }
            _ = LyraBeacon(Data(bytes))
        }
        print("PASS • anonymous counts and signal, account tags, truncation, TLV, UTF-8, deduplication, cap and 4096 malformed-input checks")
    }
}

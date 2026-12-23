// Manual Mac integration check. Only attempt the selected Bonjour peer.
// Reuses the app's signed-in identity and bridge. No file path or transfer operation.
import Foundation

@main
struct ConnectionCheck {
    static func main() {
        let args = CommandLine.arguments
        guard args.count == 3 else {
            print("Usage: connection-check <expected IPv4> <expected device name>")
            exit(64)
        }
        let discovery = Discovery()
        discovery.restart()
        defer { discovery.stop() }
        let deadline = Date().addingTimeInterval(9)
        while Date() < deadline {
            if let peer = discovery.peers.first(where:{ $0.ip == args[1] && $0.name == args[2] }) {
                let base = FileManager.default.urls(for:.applicationSupportDirectory, in:.userDomainMask)[0]
                let root = base.appendingPathComponent("MiTransferApple", isDirectory:true)
                let start = Date()
                let result = Bridge.call(["action":"check", "root":root.path, "device":"Mac",
                                          "ip":peer.ip, "txt":peer.txt])
                print("已匹配指定设备。握手测试耗时 \(Int(Date().timeIntervalSince(start)*1000)) ms")
                print(result.error ?? result.text ?? "无结果")
                if result.error != nil || result.text == nil { exit(1) }
                return
            }
            RunLoop.current.run(until:Date().addingTimeInterval(0.08))
        }
        print("没有收到指定设备的互传服务，未连接。")
        exit(2)
    }
}

import CoreBluetooth
import Combine
import Foundation
import SwiftUI

// Discovery is passive. At the end of an opted-in foreground scan, one
// eligible candidate can be handed to the independent authentication path.
final class BluetoothDiscovery: NSObject, ObservableObject, CBCentralManagerDelegate {
    @Published private(set) var running = false
    @Published private(set) var notice = ""
    @Published private(set) var matches = [NearbyScan.Hint]()
    @Published private(set) var nearby: NearbyScan.Hint?
    private var closeRange = CloseRange()
    private var localTag: UInt16?
    private var onUnique: ((NearbyScan.Hint) -> Void)?
    private let ordinary = CBUUID(string:"FDAA")
    private var retained: [UUID:CBPeripheral] = [:]
    func reference(_ id:UUID) -> CBPeripheral? { retained[id] }
    @Published private(set) var statistics = BeaconStatistics()
    @Published var showingStatistics = false
    private var scan: NearbyScan?
    private var manager: CBCentralManager?
    private var timeout: Timer?
    private var forget: Timer?
    private let services = Set([CBUUID(string:"FCC0"), CBUUID(string:"FC66")])

    func start(tag: UInt16?, onUnique: ((NearbyScan.Hint) -> Void)? = nil) {
        reset()
        guard let tag else {
            notice = "无法读取本机账号标记，请检查登录状态。"
            return
        }
        scan = NearbyScan(localTag: tag)
        self.localTag = tag
        self.onUnique = onUnique
        running = true
        notice = "等待系统蓝牙权限…"
        manager = CBCentralManager(delegate:self, queue:.main,
                                   options:[CBCentralManagerOptionShowPowerAlertKey:false])
        timeout = Timer.scheduledTimer(withTimeInterval: 45, repeats:false) { [weak self] _ in
            self?.finish("蓝牙尚未就绪。请在系统允许访问后重试。")
        }
    }

    func reset() {
        stopRadio()
        forget?.invalidate()
        forget = nil
        matches = []
        nearby = nil
        closeRange = CloseRange()
        onUnique = nil
        localTag = nil
        retained.removeAll()
        statistics = BeaconStatistics()
        showingStatistics = false
        notice = ""
    }

    private func stopRadio() {
        running = false
        timeout?.invalidate()
        timeout = nil
        manager?.delegate = nil
        if manager?.state == .poweredOn && manager?.isScanning == true { manager?.stopScan() }
        manager = nil
        scan = nil
    }

    func finish(_ error: String? = nil, elapsed: Bool = false) {
        guard running else { return }
        let continuation = onUnique
        onUnique = nil
        let candidate = elapsed && error == nil
            ? closeRange.unique(now: ProcessInfo.processInfo.systemUptime,tagged:matches) : nil
        if let candidate, !matches.contains(where: { $0.id == candidate.id }) { nearby = candidate }
        if let error { notice = error }
        else if !elapsed { notice = "已停止搜索。" }
        else if closeRange.ambiguous { notice = "附近有多个候选，已暂停自动连接。请将目标设备靠近后再试。" }
        else if nearby != nil { notice = "检测到近距离小米广播，需要通过同账号验证才能连接。" }
        else if continuation != nil && candidate == nil { notice = "未找到唯一的近距离候选。请保持平板亮屏、蓝牙开启，靠近后点刷新。" }
        else { notice = scan?.summary ?? "已结束搜索。" }
        statistics = scan?.statistics ?? BeaconStatistics()
        stopRadio()
        if let candidate, let continuation { continuation(candidate); return }
        if !matches.isEmpty || nearby != nil {
            forget = Timer.scheduledTimer(withTimeInterval: 60, repeats:false) { [weak self] _ in
                self?.reset()
                self?.notice = "本轮扫描已结束，蓝牙候选已清空。"
            }
        } else { retained.removeAll() }
    }

    func centralManagerDidUpdateState(_ central: CBCentralManager) {
        guard central === manager, running else { return }
        switch central.state {
        case .unknown: break
        case .resetting: finish("系统正在重置蓝牙，请稍后再试。")
        case .unsupported: finish("当前设备不支持低功耗蓝牙扫描。")
        case .unauthorized: finish("尚无蓝牙权限。请在系统设置的「隐私与安全性 → 蓝牙」中允许小米互传。")
        case .poweredOff: finish("蓝牙已关闭，开启后可重新扫描。")
        case .poweredOn:
            guard !central.isScanning else { return }
            let automatic = onUnique != nil
            notice = automatic ? "正在查找近距离同账号设备，约 5 秒…" : "正在扫描附近的小米广播，最多 20 秒…"
            // Some devices put the UUID only in Service Data, not in the
            // advertised service list. Filter immediately in the callback.
            central.scanForPeripherals(withServices:nil, options:[CBCentralManagerScanOptionAllowDuplicatesKey:true])
            timeout?.invalidate()
            timeout = Timer.scheduledTimer(withTimeInterval:automatic ? 5 : 20, repeats:false) { [weak self] _ in self?.finish(elapsed:true) }
        @unknown default: finish("无法识别系统蓝牙状态。")
        }
    }

    func centralManager(_ central: CBCentralManager, didDiscover peripheral: CBPeripheral,
                        advertisementData: [String:Any], rssi RSSI: NSNumber) {
        guard central === manager && running else { return }
        let uuids = advertisementData[CBAdvertisementDataServiceUUIDsKey] as? [CBUUID] ?? []
        let values = advertisementData[CBAdvertisementDataServiceDataKey] as? [CBUUID:Data] ?? [:]
        let frames = services.compactMap { values[$0] }
        let legacy = CloseRange.legacy(serviceListed:uuids.contains(ordinary), length:values[ordinary]?.count,
                                    manufacturer:advertisementData[CBAdvertisementDataManufacturerDataKey] as? Data)
        let tags = frames.compactMap { LyraBeacon($0)?.tag }
        let tagged = tags.contains { $0 == localTag }
        let mismatch = tags.contains { $0 != localTag }
        let connectable = advertisementData[CBAdvertisementDataIsConnectable] as? Bool == true
        closeRange.observe(id:peripheral.identifier,connectable:connectable,legacy:legacy,tagged:tagged,
                           mismatch:mismatch,rssi:RSSI.intValue,now:ProcessInfo.processInfo.systemUptime)
        if (legacy || tagged) && !mismatch && retained.count < 24 && (tagged || (-62 ... -1).contains(RSSI.intValue)) {
            retained[peripheral.identifier] = peripheral
        }
        if mismatch { retained.removeValue(forKey:peripheral.identifier) }
        scan?.observe(id: peripheral.identifier, service: !services.isDisjoint(with: uuids),
                      frames: frames, rssi: RSSI.intValue)
        if (!frames.isEmpty || !services.isDisjoint(with: uuids)), let scan {
            statistics = scan.statistics
            if !scan.matches.isEmpty { matches = scan.matches }
        }
    }
}

private struct AnonymousReport: View {
    let statistics: BeaconStatistics
    var body: some View {
        VStack(alignment:.leading,spacing:10) {
            Text(statistics.tabletNote).font(.callout).fixedSize(horizontal:false,vertical:true)
            ForEach(statistics.rows) { row in
                Divider()
                HStack(alignment:.firstTextBaseline,spacing:10) {
                    VStack(alignment:.leading,spacing:3) {
                        Text(row.id.kind.title).font(.subheadline.weight(.medium))
                        Text(row.id.outcome.title).font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer(minLength:4)
                    VStack(alignment:.trailing,spacing:3) {
                        Text(row.signal).font(.subheadline.monospacedDigit())
                        Text("\(row.count) 次").font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                    }
                }.accessibilityElement(children:.combine)
            }
            Divider()
            Text("每行统计同类广播的接收次数与最强信号。设备可能重复广播。类型来自广播声明，无法确认机型或身份。")
                .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
        }.padding(.vertical,6)
    }
}

struct BluetoothPanel: View {
    @ObservedObject var radio: BluetoothDiscovery
    let busy: Bool
    let networkCount: Int
    let connect: (NearbyScan.Hint) -> Void
    let start: () -> Void

    var body: some View {
        VStack(alignment:.leading,spacing:10) {
            HStack {
                Label("蓝牙发现",systemImage:"antenna.radiowaves.left.and.right").font(.headline)
                Spacer()
                if radio.running { ProgressView().controlSize(.small) }
                Button(radio.running ? "停止" : "扫描 20 秒") {
                    if radio.running { radio.finish() } else { start() }
                }.buttonStyle(.bordered).disabled(busy && !radio.running)
            }
            Text(radio.notice.isEmpty ? "可用蓝牙获取当前 Wi-Fi 地址。收发文件前会验证两条连接的设备身份。" : radio.notice)
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
            if let hint = radio.nearby {
                Button("验证附近的小米设备") { connect(hint) }.buttonStyle(.bordered).disabled(busy)
            }
            ForEach(radio.matches) { hint in
                HStack {
                    Image(systemName:"dot.radiowaves.left.and.right")
                    Text(hint.title).lineLimit(1)
                    Spacer()
                    if let signal = hint.signal { Text("\(signal) dBm").monospacedDigit() }
                    Button("连接") { connect(hint) }.buttonStyle(.bordered).disabled(busy)
                }.font(.callout)
            }
            if !radio.matches.isEmpty {
                Text("点连接后先核验同账号，再通过 Wi-Fi 复核设备身份。不会自动传输文件。")
                    .font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
            }
            if !radio.notice.isEmpty {
                Text("局域网广播 \(networkCount)  ·  蓝牙候选 \(radio.matches.count + (radio.nearby == nil ? 0 : 1))")
                    .font(.caption).monospacedDigit().foregroundStyle(.secondary)
            }
            if !radio.statistics.rows.isEmpty {
                DisclosureGroup(isExpanded:$radio.showingStatistics) {
                    AnonymousReport(statistics:radio.statistics)
                } label: {
                    Label("匿名诊断", systemImage:"chart.bar").font(.subheadline.weight(.medium))
                }
            }
            if !radio.running && networkCount == 0 && !radio.statistics.rows.isEmpty && radio.nearby == nil && radio.matches.isEmpty {
                Text("若平板没有广播，请先尝试上方已验证的设备，或保持亮屏后重试。")
                    .font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
            }
        }.padding(14).background(.quaternary.opacity(0.55),in:RoundedRectangle(cornerRadius:14))
    }
}

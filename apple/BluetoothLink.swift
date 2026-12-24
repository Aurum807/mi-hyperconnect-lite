import CoreBluetooth
import Foundation

// A radio hint is untrusted, including a matching short account tag.
// The Rust session verifies the certificate on both transports.
final class BluetoothLink: NSObject, CBCentralManagerDelegate, CBPeripheralDelegate {
    let sessionID = UUID().uuidString
    private let services = ["FCC0","0000FCC0-36A2-11EA-8467-484D7E99A198"].map { CBUUID(string:$0) }
    private let txID = CBUUID(string:"00000001-09DA-4BED-9652-F507366FCFC5")
    private let rxID = CBUUID(string:"00000002-09DA-4BED-9652-F507366FCFC5")
    private var central: CBCentralManager?
    private var selected: UUID?
    private var peripheral: CBPeripheral?
    private var writer: CBCharacteristic?
    private var reader: CBCharacteristic?
    private var pending: CheckedContinuation<Int, Error>?
    private var timeout: Timer?
    private var timer: Timer?
    private var started = false
    private var awaiting = false
    private var writeMode = CBCharacteristicWriteType.withResponse
    private var openServices = 0

    func open(_ id: UUID) async throws -> Int {
        try await withCheckedThrowingContinuation { reply in
            selected = id
            pending = reply
            central = CBCentralManager(delegate:self,queue:.main)
            timeout = Timer.scheduledTimer(timeInterval:15,target:self,selector:#selector(expired),userInfo:nil,repeats:false)
        }
    }

    @objc private func expired() { close("蓝牙连接超时。请靠近平板并重新扫描。") }

    func close(_ reason: String = "已取消蓝牙连接") {
        timer?.invalidate(); timer = nil
        timeout?.invalidate(); timeout = nil
        if started {
            _ = Bridge.call(["action":"bleEnd","bleID":sessionID])
            started = false
        }
        if let p = peripheral {
            p.delegate = nil
            central?.cancelPeripheralConnection(p)
        }
        central?.delegate = nil
        central = nil
        peripheral = nil
        reader = nil
        writer = nil
        let reply = pending
        pending = nil
        reply?.resume(throwing:NSError(domain:"MiTransfer.BLE",code:1,userInfo:[NSLocalizedDescriptionKey:reason]))
    }

    func centralManagerDidUpdateState(_ c: CBCentralManager) {
        guard c === central, let id = selected, c.state != .unknown else { return }
        guard c.state == .poweredOn else { close("请打开蓝牙并允许应用访问。"); return }
        guard peripheral == nil else { return }
        guard let p = c.retrievePeripherals(withIdentifiers:[id]).first else {
            close("候选已失效，请重新扫描。")
            return
        }
        peripheral = p
        p.delegate = self
        c.connect(p,options:nil)
    }

    func centralManager(_ c:CBCentralManager, didConnect p:CBPeripheral) {
        guard p === peripheral else { return }
        p.discoverServices(services)
    }
    func centralManager(_ c:CBCentralManager,didFailToConnect p:CBPeripheral,error:Error?) {
        if p === peripheral { close("蓝牙设备未响应，请重新扫描。") }
    }
    func centralManager(_ c:CBCentralManager,didDisconnectPeripheral p:CBPeripheral,error:Error?) {
        if p === peripheral { close("蓝牙设备已断开。") }
    }
    func peripheral(_ p:CBPeripheral,didDiscoverServices error:Error?) {
        guard p === peripheral else {return}
        let found = (p.services ?? []).filter { services.contains($0.uuid) }
        guard error == nil && !found.isEmpty else {close("设备没有提供兼容的小米互联蓝牙服务。");return}
        openServices = found.count
        for s in found { p.discoverCharacteristics([txID,rxID],for:s) }
    }
    func peripheral(_ p:CBPeripheral,didDiscoverCharacteristicsFor service:CBService,error:Error?) {
        guard p === peripheral && writer == nil else {return}
        openServices -= 1
        let list = service.characteristics ?? []
        guard error == nil, let tx = list.first(where:{$0.uuid==txID}),
            let rx = list.first(where:{$0.uuid==rxID}), rx.properties.contains(.notify),
            tx.properties.contains(.write) || tx.properties.contains(.writeWithoutResponse) else {
            if openServices == 0 { close("设备未提供可用的蓝牙收发通道。") }
            return
        }
        writer = tx
        reader = rx
        writeMode = tx.properties.contains(.write) ? .withResponse : .withoutResponse
        p.setNotifyValue(true,for:rx)
    }
    func peripheral(_ p:CBPeripheral,didUpdateNotificationStateFor characteristic:CBCharacteristic,error:Error?) {
        guard p === peripheral && characteristic === reader && pending != nil else {return}
        // .withResponse may include a long-write limit above the negotiated ATT payload.
        let limit = min(480,p.maximumWriteValueLength(for:writeMode),p.maximumWriteValueLength(for:.withoutResponse))
        guard error == nil, characteristic.isNotifying, limit>8 else {close("无法开启蓝牙通知。");return}
        timeout?.invalidate(); timeout = nil
        let reply = pending
        pending = nil
        timer = Timer.scheduledTimer(timeInterval:0.02,target:self,selector:#selector(drain),userInfo:nil,repeats:true)
        reply?.resume(returning:limit)
    }
    @objc private func drain() {
        guard !awaiting, let p=peripheral, let tx=writer,
            writeMode == .withResponse || p.canSendWriteWithoutResponse else {return}
        let r = Bridge.call(["action":"bleNext","bleID":sessionID])
        if r.active != true {
            if started || r.error != nil { close() }
            return
        }
        started = true
        guard let packet = r.packet else {return}
        awaiting = writeMode == .withResponse
        p.writeValue(packet,for:tx,type:writeMode)
    }
    func peripheral(_ p:CBPeripheral,didWriteValueFor characteristic:CBCharacteristic,error:Error?) {
        guard p === peripheral && characteristic === writer else {return}
        if error != nil { close("蓝牙写入失败。");return }
        awaiting = false
        drain()
    }
    func peripheralIsReady(toSendWriteWithoutResponse p:CBPeripheral) {
        if p === peripheral { drain() }
    }
    func peripheral(_ p:CBPeripheral,didUpdateValueFor characteristic:CBCharacteristic,error:Error?) {
        guard p === peripheral && characteristic === reader && started else {return}
        guard error == nil, let data=characteristic.value, data.count<=512 else {close("蓝牙读取失败。");return}
        let r = Bridge.call(["action":"blePush","bleID":sessionID,"packet":data.base64EncodedString()])
        if r.error != nil { close("蓝牙收发通道已关闭。") }
    }
}

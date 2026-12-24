import Combine
import SwiftUI
import UniformTypeIdentifiers

@main
struct MiTransferApp: App {
    @StateObject private var client = Transfers()
    var body: some Scene {
        #if os(macOS)
        Window("小米互传", id: "main") {
            Home(client: client).frame(minWidth: 540, minHeight: 580)
        }
        .defaultSize(width: 660, height: 735)
        #else
        WindowGroup { Home(client: client) }
        #endif
    }
}

private final class PresentationState: ObservableObject {
    @Published var editingName = false
    @Published var registerNative = false
    @Published var checkedAtLaunch = false
    @Published var knownAddress = ""
    @Published var enteringAddress = false
    @Published var selected: String?
    @Published var showingPicker = false
    @Published var logout = false
    @Published var receive = false
    @Published var pendingPeer: Peer?
    @Published var askNearby = false
    var suspended = false
    var network = LocalNetworkChange()
    var lastNetworkCheck = 0.0
    var pendingNetworkRefresh = false
    var pendingNearScan = false
    var lastAutoAttempt = -100.0
}

private struct TransferNameEditor: View {
    @ObservedObject var client: Transfers
    @Environment(\.dismiss) private var dismiss
    @State private var draft: String
    @FocusState private var focused: Bool

    init(client: Transfers) {
        self.client = client
        _draft = State(initialValue:client.transferName)
    }

    private var name: String? { TransferName.cleaned(draft) }
    private func save() {
        guard let name, !client.busy else { return }
        client.rename(name == client.defaultName ? nil : name)
        dismiss()
    }

    var body: some View {
        VStack(alignment:.leading,spacing:16) {
            Text("修改互传名称").font(.title2.bold())
            TextField("本机互传名称",text:$draft)
                .textFieldStyle(.roundedBorder).focused($focused)
                .onSubmit { save() }
            if name == nil {
                Text("请输入单行名称，最多 64 个 UTF-8 字节。")
                    .font(.footnote).foregroundStyle(.red)
            } else {
                Text(client.nameHint + "近距离发现时附近的候选设备也可能看到名称，请避免使用个人信息。")
                    .font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
            }
            if client.online {
                Text("保存新名称后会重新连接当前设备。")
                    .font(.footnote).foregroundStyle(.secondary)
            }
            HStack {
                Button("恢复默认") { draft = client.defaultName }
                    .disabled(draft == client.defaultName)
                Spacer()
                Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("保存") { save() }
                    .keyboardShortcut(.defaultAction)
                    .buttonStyle(.borderedProminent)
                    .disabled(name == nil || client.busy)
            }
        }
        .padding(24)
        #if os(macOS)
        .frame(width:420)
        #else
        .presentationDetents([.medium,.large])
        #endif
        .onAppear { focused = true }
    }
}

struct Home: View {
    @ObservedObject var client: Transfers
    @StateObject private var discovery = Discovery()
    @StateObject private var bluetooth = BluetoothDiscovery()
    @Environment(\.scenePhase) private var phase
    @StateObject private var presentation = PresentationState()
    private let timer = Timer.publish(every: 0.3, on: .main, in: .common).autoconnect()
    private let accent = Color(red: 0.01, green: 0.48, blue: 0.43)
    @AppStorage("verifyRecentAtLaunch") private var autoCheck = true
    @AppStorage("nearbyAutoDiscovery") private var nearAuto = false
    private var devices: [Peer] {
        guard let saved = client.recent else { return discovery.peers }
        return [saved] + discovery.peers.filter { $0.ip != saved.ip || $0.port != saved.port }
    }
    private var peer: Peer? { devices.first { $0.id == presentation.selected } }

    private func nearScan() {
        // A stale address can fail synchronously while the launch window is
        // still in the background. Run on the next foreground tick, after
        // busy-state observers have finished tearing down other scans.
        presentation.pendingNearScan = true
    }

    private func startNearScan() {
        presentation.pendingNearScan = false
        guard nearAuto, client.signed, !client.busy, !client.online, phase == .active,
              !presentation.suspended else { return }
        client.hasError = false
        client.message = ""
        presentation.lastAutoAttempt = ProcessInfo.processInfo.systemUptime
        bluetooth.start(tag:client.bluetoothTag()) { hint in
            guard nearAuto, client.signed, !client.busy, !client.online, !presentation.suspended,
                  phase != .background else { return }
            client.run("negotiate",hint:hint,recovery:true,hold:bluetooth.reference(hint.id))
        }
    }

    private func refresh(verify: Bool, changed:Bool = false) {
        discovery.restart()
        guard !client.busy else { return }
        if verify {
            presentation.suspended = false
            presentation.pendingNearScan = false
            bluetooth.reset()
        }
        if changed { client.detach() }
        guard let last = client.recent else {
            presentation.selected = nil
            if verify { nearScan() }
            return
        }
        presentation.selected = last.id
        if verify && changed && nearAuto { nearScan() }
        else if verify { client.run("join", peer:last, failedJoin:{ nearScan() }) }
    }

    private func tick() {
        let wasOnline = client.online
        client.poll()
        guard !presentation.editingName, !presentation.registerNative else { return }
        guard client.signed, phase == .active, !presentation.suspended else { return }
        if presentation.pendingNearScan && !client.busy && !presentation.askNearby &&
           !presentation.showingPicker && !presentation.receive && !presentation.logout && !presentation.enteringAddress {
            startNearScan()
            return
        }
        guard autoCheck else { return }
        let now = ProcessInfo.processInfo.systemUptime
        if now - presentation.lastNetworkCheck >= 1 {
            presentation.lastNetworkCheck = now
            if presentation.network.update(currentLANAddresses(),now:now) {
                presentation.pendingNetworkRefresh = true
            }
        }
        guard !client.busy, !presentation.showingPicker, !presentation.receive, !presentation.logout,
              !presentation.enteringAddress else { return }
        if presentation.pendingNetworkRefresh {
            presentation.pendingNetworkRefresh = false
            refresh(verify:true,changed:true)
        } else if wasOnline && !client.online && !bluetooth.running && now - presentation.lastAutoAttempt > 20 {
            nearScan()
        }
    }

    private func stopAuto() {
        presentation.suspended = true
        presentation.pendingNetworkRefresh = false
        presentation.pendingNearScan = false
        bluetooth.reset()
    }

    @ViewBuilder
    private func qrImage(_ data: Data) -> some View {
        #if os(iOS)
        if let image = UIImage(data: data) {
            Image(uiImage: image).interpolation(.none).resizable().scaledToFit()
        }
        #else
        if let image = NSImage(data: data) {
            Image(nsImage: image).interpolation(.none).resizable().scaledToFit()
        }
        #endif
    }

    var body: some View {
        ScrollView {
            VStack(alignment:.leading,spacing:26) {
                HStack {
                    VStack(alignment:.leading,spacing:7) {
                        Label("小米互传",systemImage:"arrow.left.arrow.right")
                            .font(.largeTitle.bold())
                        Text("Mi HyperConnect Lite · 非官方移植版 · 构建 \(Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "–")").font(.subheadline).foregroundStyle(.secondary)
                    }
                    Spacer()
                    if client.signed {
                        Button("退出登录") { presentation.logout = true }.disabled(client.busy)
                    }
                }
                if !client.signed {
                    VStack(spacing:18) {
                        if let image = client.qr {
                            qrImage(image).frame(width:220,height:220).padding(8).background(.white)
                        } else {
                            Image(systemName:"iphone.and.arrow.forward.inward")
                                .font(.system(size:50,weight:.light)).foregroundStyle(accent).padding(.top,12)
                            Text("连接你的小米设备").font(.title2.bold())
                            Text("用同一小米账号扫码，以「其他电脑」身份注册本机，在同一局域网收发文件。登录凭据和设备证书仅存放在本机。")
                                .foregroundStyle(.secondary).multilineTextAlignment(.center).lineSpacing(4)
                                .frame(maxWidth:360)
                            Button("获取登录二维码") { client.run("login") }
                                .buttonStyle(.borderedProminent).controlSize(.large).disabled(client.busy)
                        }
                    }
                    .frame(maxWidth:.infinity).padding(.vertical,28).padding(.horizontal,20)
                    .background(accent.opacity(0.075),in:RoundedRectangle(cornerRadius:22))
                } else {
                    VStack(alignment:.leading,spacing:14) {
                        HStack(spacing:10) {
                            Image(systemName:"tag").foregroundStyle(accent)
                            VStack(alignment:.leading,spacing:3) {
                                Text("本机互传名称").font(.caption).foregroundStyle(.secondary)
                                Text(verbatim:client.transferName).font(.headline)
                                    .lineLimit(2).textSelection(.enabled)
                            }
                            Spacer()
                            Button {
                                presentation.editingName = true
                            } label: {
                                Label("改名",systemImage:"pencil")
                            }
                            .buttonStyle(.bordered)
                            .disabled(client.busy || bluetooth.running)
                        }
                        .padding(12)
                        .background(accent.opacity(0.07),in:RoundedRectangle(cornerRadius:14))
                        if client.nativeKind != nil {
                            VStack(alignment:.leading, spacing:6) {
                                if client.nativeReady {
                                    Toggle("使用 \(client.nativeLabel) 身份", isOn: Binding(
                                        get: { client.nativeEnabled }, set: { client.switchNative($0) }
                                    )).toggleStyle(.switch)
                                    Text(client.nativeEnabled
                                         ? "若收发异常，可关闭此项切回原电脑身份。"
                                         : client.nameHint).font(.caption).foregroundStyle(.secondary)
                                } else {
                                    Button("启用 \(client.nativeLabel) 身份") { presentation.registerNative = true }
                                        .buttonStyle(.bordered)
                                    Text(client.nameHint + "启用后便于区分设备。")
                                        .font(.caption).foregroundStyle(.secondary)
                                }
                            }
                            .disabled(client.busy || bluetooth.running)
                        }
                        HStack {
                            Text("附近设备").font(.title2.bold())
                            if client.receiving {
                                Label("本次接收中", systemImage:"arrow.down.circle.fill").font(.callout).foregroundStyle(accent)
                            } else if client.online {
                                Label(client.busy ? "已连接" : "已连接 · 未开启接收",systemImage:"checkmark.circle.fill").font(.callout).foregroundStyle(accent)
                            }
                            Spacer()
                            Button { refresh(verify:true) } label: { Label("刷新",systemImage:"arrow.clockwise") }
                                .disabled(client.busy)
                        }
                        if devices.isEmpty {
                            Text(discovery.note).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
                        }
                        ForEach(devices) { device in
                            Button {
                                if presentation.selected != device.id { stopAuto(); client.detach() }
                                presentation.selected = device.id
                            } label: {
                                HStack(spacing:14) {
                                    Image(systemName:device.route == nil ? "antenna.radiowaves.left.and.right" : "checkmark.shield").font(.title2)
                                    VStack(alignment:.leading) {
                                        Text(device.name).font(.headline)
                                        Text(verbatim: device.route == nil ? "\(device.ip) · 局域网广播" : "\(device.address) · 已验证设备")
                                            .font(.callout.monospacedDigit()).foregroundStyle(.secondary)
                                    }
                                    Spacer()
                                    if presentation.selected == device.id { Image(systemName:"checkmark.circle.fill").foregroundStyle(accent) }
                                }.padding().background(accent.opacity(presentation.selected == device.id ? 0.14 : 0.05),
                                                       in:RoundedRectangle(cornerRadius:14))
                            }.buttonStyle(.plain).disabled(client.busy)
                            .contextMenu {
                                if device.route != nil {
                                    Button("复制地址和端口") {
                                        #if os(macOS)
                                        NSPasteboard.general.clearContents()
                                        NSPasteboard.general.setString(device.address, forType: .string)
                                        #else
                                        UIPasteboard.general.string = device.address
                                        #endif
                                    }
                                }
                            }
                        }
                        HStack {
                            Toggle("启动和换网时自动连接",isOn:$autoCheck).toggleStyle(.switch)
                            Spacer()
                            if client.recent != nil {
                                Button("忘记地址") {
                                    stopAuto()
                                    presentation.selected = nil
                                    client.run("forget")
                                }.disabled(client.busy)
                            }
                        }.font(.footnote)
                        Toggle("近距离自动发现",isOn:Binding(get:{nearAuto},set:{ enabled in
                            if enabled { presentation.askNearby = true }
                            else { nearAuto = false; presentation.pendingNearScan = false; bluetooth.reset() }
                        })).toggleStyle(.switch).font(.footnote).disabled(client.busy)
                        Text(nearAuto ? "地址不可用时，通过蓝牙验证唯一近距离候选，再连接同一 Wi-Fi 上的设备。" : "平板仅对同账号可见时，可开启近距离发现，或下方手动扫描。")
                            .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
                        if client.supportsLANProfile && !client.nativeEnabled {
                            Picker("本机身份",selection:Binding(get:{client.useLANProfile},set:{client.switchProfile($0)})) {
                                Text("其他电脑（局域网）").tag(true)
                                Text("原电脑").tag(false)
                            }.disabled(client.busy)
                        }
                        HStack {
                            Button { presentation.pendingPeer = peer; presentation.showingPicker = true } label: {
                                Label("发送文件",systemImage:"arrow.up.doc")
                            }.buttonStyle(.borderedProminent)
                            Button {
                                guard peer?.route != nil else { client.report("请先点「连接设备」验证对方。"); return }
                                presentation.pendingPeer = peer
                                presentation.receive = true
                            } label: {
                                Label("接收一次",systemImage:"arrow.down.doc")
                            }.buttonStyle(.bordered)
                        }.controlSize(.large).disabled(client.busy || peer == nil)
                        HStack(spacing:12) {
                            Button {
                                if client.online { stopAuto(); client.detach() }
                                else if let target = peer {
                                    presentation.suspended = false
                                    client.run("join",peer:target, failedJoin:{ nearScan() })
                                }
                            } label: {
                                Label(client.online ? "断开连接" : "连接设备",systemImage:client.online ? "xmark.circle" : "checkmark.shield")
                            }
                            .buttonStyle(.borderless)
                            .disabled(client.busy || peer == nil)
                            Text(client.receiving ? "请保持前台，等待下方的接收状态提示。" : (client.online ? "先点「接收一次」并允许，再从小米端发送。" : "连接后保持在线，不自动收文件。")).font(.footnote).foregroundStyle(.secondary)
                                .fixedSize(horizontal:false,vertical:true)
                        }
                        Text("传输期间请保持应用在前台。").font(.footnote).foregroundStyle(.secondary)
                        DisclosureGroup("用已知地址连接",isExpanded:$presentation.enteringAddress) {
                            VStack(alignment:.leading,spacing:8) {
                                Text("可从另一台已连接的设备上查看地址和端口。只连接你自己的小米设备，验证通过后会更新本机记录。")
                                    .font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
                                HStack {
                                    TextField("IPv4 地址:端口",text:$presentation.knownAddress)
                                        .textFieldStyle(.roundedBorder).autocorrectionDisabled()
                                    Button("验证") {
                                        client.run("join",known:presentation.knownAddress)
                                        presentation.enteringAddress = false
                                        presentation.knownAddress = ""
                                    }.disabled(client.busy || presentation.knownAddress.isEmpty)
                                }
                            }.padding(.vertical,6)
                        }.font(.callout)
                        BluetoothPanel(radio: bluetooth, busy: client.busy, networkCount: discovery.peers.count,
                                       connect: { hint in
                                           presentation.suspended = false
                                           client.run("negotiate",hint:hint,recovery:hint.type == 0,hold:bluetooth.reference(hint.id))
                                       }) {
                            discovery.restart()
                            bluetooth.start(tag:client.bluetoothTag())
                        }
                    }
                }
                if !client.message.isEmpty {
                    VStack(alignment:.leading,spacing:12) {
                        HStack {
                            Text(client.message).foregroundStyle(client.hasError ? Color.red : Color.primary)
                                .fixedSize(horizontal:false,vertical:true).textSelection(.enabled)
                            Spacer()
                            if client.busy { Button("取消") { stopAuto(); client.cancel() } }
                        }
                        if client.busy && client.qr == nil { ProgressView(value:client.fraction) }
                    }
                }
                Divider()
                Text("已接收").font(.title2.bold())
                if client.files.isEmpty {
                    #if os(iOS)
                    Text("文件将保存在「文件」的本机目录 → 小米互传。").foregroundStyle(.secondary)
                    #else
                    Text("文件将保存在「下载」→ 小米互传。").foregroundStyle(.secondary)
                    #endif
                }
                ForEach(client.files, id:\.self) { url in
                    HStack {
                        Image(systemName:"doc").foregroundStyle(accent)
                        Text(url.lastPathComponent).lineLimit(2).truncationMode(.middle)
                        Spacer()
                        #if os(macOS)
                        Button("在访达中显示") { NSWorkspace.shared.activateFileViewerSelecting([url]) }
                        #endif
                        ShareLink(item:url) { Image(systemName:"square.and.arrow.up") }
                    }
                }
            }
            .frame(maxWidth:620,alignment:.leading).padding(24).frame(maxWidth:.infinity)
        }
        .tint(accent)
        .onReceive(timer) { _ in tick() }
        .sheet(isPresented:$presentation.editingName) {
            TransferNameEditor(client:client)
        }
        .onAppear {
            if client.signed {
                refresh(verify:autoCheck && !presentation.checkedAtLaunch)
                presentation.checkedAtLaunch = true
            }
        }
        .onChange(of: client.recent?.id) { _, value in
            if let value { presentation.selected = value }
        }
        .onChange(of: client.signed) { _, on in
            if on { refresh(verify:autoCheck) }
            else { stopAuto(); nearAuto = false; discovery.stop(); presentation.selected = nil }
        }
        .onDisappear { client.stopBluetooth(); client.detach(); bluetooth.reset(); discovery.stop() }
        .onChange(of: client.busy) { _, busy in if busy { bluetooth.reset() } }
        .onChange(of: autoCheck) { _, enabled in
            if !enabled { stopAuto() }
            else { presentation.suspended = false; if !client.online { refresh(verify:true) } }
        }
        .onChange(of: phase) { _, value in
            if value == .active && client.signed && !client.busy {
                discovery.restart()
                if presentation.selected == nil {
                    presentation.selected = client.recent?.id
                    if autoCheck && !presentation.suspended && !client.online && !bluetooth.running && !presentation.askNearby {
                        refresh(verify:true)
                    }
                }
            }
            if value == .background { client.stopBluetooth(); client.detach(); bluetooth.reset(); discovery.stop(); presentation.selected = nil }
        }
        .alert("启用 \(client.nativeLabel) 身份？",isPresented:$presentation.registerNative) {
            Button("确认启用") { client.run("registerNative") }
            Button("取消",role:.cancel) {}
        } message: {
            Text("使用当前登录向小米申请本机的 \(client.nativeLabel) 身份，账号中可能新增一条设备记录。保留原身份和已有文件，成功后可随时切回。")
        }
        .alert("开启近距离自动发现？",isPresented:$presentation.askNearby) {
            Button("开启") {
                nearAuto = true
                presentation.suspended = false
                if !client.online { nearScan() }
            }
            Button("取消",role:.cancel) {}
        } message: {
            Text("普通小米广播不含账号标记。应用会向唯一的近距离候选发送本机设备名和短标识尝试认证，附近其他小米设备也可能收到。仅同账号且通过身份核验才会连接，不会自动接收文件。")
        }
        .fileImporter(isPresented:$presentation.showingPicker,allowedContentTypes:[.data]) { result in
            guard let target = presentation.pendingPeer else { return }
            switch result {
            case .success(let url): client.run("send", peer:target,source:url)
            case .failure(let error): client.report(error.localizedDescription)
            }
        }
        .confirmationDialog("退出账号并移除本机登录凭据？",isPresented:$presentation.logout,titleVisibility:.visible) {
            Button("退出登录",role:.destructive) { client.run("logout") }
        }
        .confirmationDialog("接收来自 \(presentation.pendingPeer?.name ?? "已选设备") 的下一批文件？",isPresented:$presentation.receive,titleVisibility:.visible) {
            Button("允许本次接收") { if let target = presentation.pendingPeer { client.run("receive",peer:target) } }
        } message: { Text("最多等待 2 分钟，单批最多 256 个文件、8 GiB。") }
    }
}

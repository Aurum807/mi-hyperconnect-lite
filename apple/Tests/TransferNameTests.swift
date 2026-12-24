import Foundation

@main
struct TransferNameTests {
    static func main() {
        let suite = "MiTransferTests." + UUID().uuidString
        let prefs = UserDefaults(suiteName:suite)!
        defer { prefs.removePersistentDomain(forName:suite) }
        precondition(TransferName.load(prefs) == nil)
        for value in ["", " \t", "名\n称", "\u{200B}", "iPad\u{202E}txt", "名\u{0000}称", String(repeating:"名",count:22)] {
            precondition(TransferName.cleaned(value) == nil)
        }
        let long = String(repeating:"🍏",count:16)
        precondition(TransferName.cleaned(long) == long)
        precondition(TransferName.cleaned("  iPad 👩‍💻  ") == "iPad 👩‍💻")
        TransferName.save("  实验室 Mac  ",to:prefs)
        precondition(TransferName.load(prefs) == "实验室 Mac")
        TransferName.save("  ",to:prefs)
        precondition(TransferName.load(prefs) == "实验室 Mac")
        TransferName.save(nil,to:prefs)
        precondition(TransferName.load(prefs) == nil)
        print("Transfer name validation, Unicode, storage and reset passed")
    }
}

import Foundation

// Local display preference only. Never used as a peer or account identifier.
enum TransferName {
    static let key = "miTransferDisplayName"
    static let limit = 64

    static func cleaned(_ raw: String) -> String? {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            .precomposedStringWithCanonicalMapping
        guard !text.isEmpty, text.utf8.count <= limit,
              text.unicodeScalars.contains(where: { !$0.properties.isDefaultIgnorableCodePoint && !$0.properties.isWhitespace }) else { return nil }
        for scalar in text.unicodeScalars {
            if scalar.properties.generalCategory == .control ||
               scalar.properties.isBidiControl || CharacterSet.newlines.contains(scalar) {
                return nil
            }
        }
        return text
    }

    static func load(_ defaults: UserDefaults = .standard) -> String? {
        defaults.string(forKey: key).flatMap(cleaned)
    }

    static func save(_ name: String?, to defaults: UserDefaults = .standard) {
        if let name {
            guard let valid = cleaned(name) else { return }
            defaults.set(valid, forKey: key)
        } else {
            defaults.removeObject(forKey: key)
        }
    }
}

import Foundation

/// How the recording extension hands the screen to Diddy: a TCP connection on 127.0.0.1. An app
/// group would need whoever installs the app to set one up when signing it; a local connection
/// works with any signature. The other half is crates/diddy-call/src/broadcast/wire.rs, and
/// scripts/check-broadcast-wire.sh runs the two against each other.
///
/// A message is `DDB1`, one byte for the kind, the length in four bytes (the highest first) and the
/// payload. The extension sends `hello`, a JPEG per `frame`, the sound of other apps as `audio` and
/// `bye` at the end. Diddy answers `hello` with a `config`.
enum BroadcastWire {
    /// Port on 127.0.0.1 the app listens on while it waits for or receives a broadcast.
    static let port: UInt16 = 47_812
    static let magic: [UInt8] = Array("DDB1".utf8)
    static let headerSize = 9
    /// One frame of a phone screen as JPEG stays far below this; anything larger is a broken stream.
    static let maxPayload = 8 * 1024 * 1024

    enum Kind: UInt8 {
        case hello = 1
        case frame = 2
        case bye = 3
        case config = 4
        case audio = 5
    }

    /// How the extension records, chosen in the app.
    struct Config: Codable, Equatable {
        /// Longest side of a picture in pixels; 0 keeps the screen's own size.
        var maxPixels: Int
        var fps: Int
        /// JPEG quality between the extension and the app, 0.3 to 1.
        var quality: Double
        /// Also the sound of other apps.
        var audio: Bool

        static let standard = Config(maxPixels: 1920, fps: 30, quality: 0.75, audio: true)

        /// Values from the other side are kept within what the extension can handle (about 50 MB).
        var clamped: Config {
            Config(maxPixels: maxPixels <= 0 ? 0 : min(max(maxPixels, 480), 4096),
                   fps: min(max(fps, 5), 60),
                   quality: min(max(quality.isFinite ? quality : 0.75, 0.3), 1),
                   audio: audio)
        }

        static func decode(_ data: Data) -> Config? {
            (try? JSONDecoder().decode(Config.self, from: data))?.clamped
        }
    }

    /// The PCM format of an `audio` message, as in `AudioStreamBasicDescription`, and how many
    /// frames follow. 40 bytes, big-endian, before the samples themselves.
    struct AudioHeader: Equatable {
        var sampleRate: Double
        var formatID: UInt32
        var formatFlags: UInt32
        var bytesPerPacket: UInt32
        var framesPerPacket: UInt32
        var bytesPerFrame: UInt32
        var channelsPerFrame: UInt32
        var bitsPerChannel: UInt32
        var frameCount: UInt32

        func encoded() -> Data {
            var data = Data()
            appendBigEndian(sampleRate.bitPattern, to: &data)
            for value in [formatID, formatFlags, bytesPerPacket, framesPerPacket, bytesPerFrame, channelsPerFrame, bitsPerChannel, frameCount] {
                appendBigEndian(value, to: &data)
            }
            return data
        }

        private func appendBigEndian<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
            withUnsafeBytes(of: value.bigEndian) { data.append(contentsOf: $0) }
        }
    }

    struct Message: Equatable {
        let kind: Kind
        let payload: Data
    }

    static func encode(_ kind: Kind, _ payload: Data = Data()) -> Data {
        var data = Data(magic)
        data.append(kind.rawValue)
        let length = UInt32(payload.count)
        data.append(contentsOf: [UInt8(length >> 24 & 0xFF), UInt8(length >> 16 & 0xFF), UInt8(length >> 8 & 0xFF), UInt8(length & 0xFF)])
        data.append(payload)
        return data
    }

    /// Collects the bytes as they arrive (TCP cuts them anywhere) and hands out whole messages.
    /// A stream that does not follow the format sets `failed`; the connection is then dropped.
    struct Parser {
        private var buffer = Data()
        private(set) var failed = false

        mutating func push(_ bytes: Data) -> [Message] {
            guard !failed else { return [] }
            buffer.append(bytes)
            var messages: [Message] = []
            while buffer.count >= BroadcastWire.headerSize {
                let header = [UInt8](buffer.prefix(BroadcastWire.headerSize))
                guard Array(header[0..<4]) == BroadcastWire.magic, let kind = Kind(rawValue: header[4]) else {
                    fail()
                    return messages
                }
                let length = header[5..<9].reduce(0) { ($0 << 8) | Int($1) }
                guard length <= BroadcastWire.maxPayload else {
                    fail()
                    return messages
                }
                let total = BroadcastWire.headerSize + length
                guard buffer.count >= total else { break }
                let start = buffer.startIndex
                let payload = buffer.subdata(in: (start + BroadcastWire.headerSize)..<(start + total))
                buffer = buffer.subdata(in: (start + total)..<buffer.endIndex)
                messages.append(Message(kind: kind, payload: payload))
            }
            return messages
        }

        private mutating func fail() {
            failed = true
            buffer = Data()
        }
    }
}

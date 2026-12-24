// Writes what the extension sends to standard output, and checks that it understands the
// configuration that Diddy sends (first argument). See scripts/check-broadcast-wire.sh.
import Foundation

@main
enum WireCheck {
    static func main() {
        guard CommandLine.arguments.count > 1,
              let config = BroadcastWire.Config.decode(Data(CommandLine.arguments[1].utf8)),
              config == BroadcastWire.Config(maxPixels: 1920, fps: 15, quality: 0.75, audio: true)
        else {
            FileHandle.standardError.write(Data("the configuration is not understood\n".utf8))
            exit(1)
        }
        // 16 bits, stereo, the higher byte first, as ReplayKit has it on an iPhone.
        let sound = BroadcastWire.AudioHeader(
            sampleRate: 44_100, formatID: 0x6C70_636D, formatFlags: 0xE, bytesPerPacket: 4,
            framesPerPacket: 1, bytesPerFrame: 4, channelsPerFrame: 2, bitsPerChannel: 16, frameCount: 441)
        let samples = Data((0..<441).flatMap { _ in [0x20, 0x00, 0xE0, 0x00] as [UInt8] })
        var stream = BroadcastWire.encode(.hello, Data("{\"v\":2}".utf8))
        stream.append(BroadcastWire.encode(.frame, Data([0xFF, 0xD8, 0xFF, 0xD9])))
        stream.append(BroadcastWire.encode(.audio, sound.encoded() + samples))
        stream.append(BroadcastWire.encode(.bye))
        FileHandle.standardOutput.write(stream)
    }
}

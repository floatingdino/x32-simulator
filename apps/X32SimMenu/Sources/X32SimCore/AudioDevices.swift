import CoreAudio
import Foundation

/// A CoreAudio device with output channels.
public struct OutputDevice: Equatable, Hashable, Sendable, Identifiable {
    public var name: String
    public var uid: String
    public var outputChannels: Int
    public var id: String { uid }

    public init(name: String, uid: String, outputChannels: Int) {
        self.name = name
        self.uid = uid
        self.outputChannels = outputChannels
    }
}

/// Lists CoreAudio output devices (read-only HAL queries).
public enum AudioDevices {
    /// The X32 Simulator's own virtual device: never a host-output target (it would feed back).
    public static let simulatorDeviceName = "X32 Simulator"

    /// Devices with at least one output channel, sorted by name; excludes the simulator's
    /// own device.
    public static func outputDevices() -> [OutputDevice] {
        var addr = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain)
        var size: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size) == noErr
        else { return [] }
        var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
        guard AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size, &ids) == noErr
        else { return [] }
        return ids.compactMap { id -> OutputDevice? in
            let chans = outputChannelCount(id)
            guard chans > 0, let name = string(id, kAudioObjectPropertyName),
                  name != simulatorDeviceName
            else { return nil }
            return OutputDevice(name: name, uid: string(id, kAudioDevicePropertyDeviceUID) ?? name,
                                outputChannels: chans)
        }
        .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    private static func string(_ id: AudioObjectID, _ selector: AudioObjectPropertySelector) -> String? {
        var addr = AudioObjectPropertyAddress(
            mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain)
        var value: Unmanaged<CFString>?
        var size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        guard AudioObjectGetPropertyData(id, &addr, 0, nil, &size, &value) == noErr,
              let v = value?.takeRetainedValue()
        else { return nil }
        return v as String
    }

    private static func outputChannelCount(_ id: AudioObjectID) -> Int {
        var addr = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyStreamConfiguration,
            mScope: kAudioObjectPropertyScopeOutput,
            mElement: kAudioObjectPropertyElementMain)
        var size: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(id, &addr, 0, nil, &size) == noErr, size > 0 else { return 0 }
        let raw = UnsafeMutableRawPointer.allocate(byteCount: Int(size),
                                                   alignment: MemoryLayout<AudioBufferList>.alignment)
        defer { raw.deallocate() }
        guard AudioObjectGetPropertyData(id, &addr, 0, nil, &size, raw) == noErr else { return 0 }
        let list = UnsafeMutableAudioBufferListPointer(raw.assumingMemoryBound(to: AudioBufferList.self))
        return list.reduce(0) { $0 + Int($1.mNumberChannels) }
    }
}

extension AudioDevices {
    /// One entry of the daemon's `devices` control reply.
    struct DaemonDevice: Decodable {
        var name: String
        var uid: String
        var outputChannels: Int
    }

    /// Decode the `devices` reply (`[{"name","uid","output_channels","sample_rate","default"}]`),
    /// dropping the simulator's own device, sorted like `outputDevices()`.
    public static func decode(devicesReply json: String) throws -> [OutputDevice] {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode([DaemonDevice].self, from: Data(json.utf8))
            .filter { $0.outputChannels > 0 && $0.name != simulatorDeviceName }
            .map { OutputDevice(name: $0.name, uid: $0.uid, outputChannels: $0.outputChannels) }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }
}

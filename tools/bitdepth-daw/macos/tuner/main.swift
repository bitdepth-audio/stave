import AppKit
import AVFoundation
import AudioToolbox
import CoreAudio

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let window = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 480, height: 276),
                     styleMask: [.titled, .closable, .utilityWindow], backing: .buffered, defer: false)
window.title = "Guitar Tuner"
window.level = .floating
window.hidesOnDeactivate = false
window.center()
let note = NSTextField(labelWithString: "Starting…")
note.font = .monospacedSystemFont(ofSize: 50, weight: .semibold)
note.alignment = .center
note.frame = NSRect(x: 0, y: 164, width: 480, height: 72)
let detail = NSTextField(labelWithString: "Apollo Hi-Z 2 · A = 440 Hz")
detail.alignment = .center
detail.frame = NSRect(x: 5, y: 23, width: 470, height: 26)
final class PitchMeter: NSView {
    var cents: Double? { didSet { needsDisplay = true } }

    override func draw(_ dirtyRect: NSRect) {
        let track = bounds.insetBy(dx: 28, dy: 24)
        NSColor.quaternaryLabelColor.setFill()
        NSBezierPath(roundedRect: track, xRadius: 5, yRadius: 5).fill()
        NSColor.systemGreen.withAlphaComponent(0.4).setFill()
        NSBezierPath(rect: NSRect(x: track.midX - track.width * 0.05,
            y: track.minY, width: track.width * 0.10, height: track.height)).fill()
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .medium),
            .foregroundColor: NSColor.secondaryLabelColor
        ]
        for mark in [-50, -25, 0, 25, 50] {
            let x = track.midX + track.width * CGFloat(mark) / 100
            NSColor.secondaryLabelColor.setFill()
            NSBezierPath(rect: NSRect(x: x, y: track.minY-5, width: 1, height: 5)).fill()
            let label = mark > 0 ? "+\(mark)" : "\(mark)"
            let size = label.size(withAttributes: attrs)
            label.draw(at: NSPoint(x: x - size.width / 2, y: 2), withAttributes: attrs)
        }
        guard let cents else { return }
        let x = track.midX + track.width * CGFloat(max(-50, min(50, cents))) / 100
        (abs(cents) < 5 ? NSColor.systemGreen : NSColor.systemOrange).setFill()
        NSBezierPath(roundedRect: NSRect(x: x-3, y: track.minY-4, width: 6,
            height: track.height+8), xRadius: 3, yRadius: 3).fill()
    }
}

let meter = PitchMeter(frame: NSRect(x: 20, y: 65, width: 440, height: 82))
let scale = NSTextField(labelWithString: "FLAT                                     SHARP")
scale.alignment = .center
scale.textColor = .secondaryLabelColor
scale.frame = NSRect(x: 20, y: 145, width: 440, height: 18)
window.contentView?.addSubview(meter)
window.contentView?.addSubview(scale)
window.contentView?.addSubview(note)
window.contentView?.addSubview(detail)
window.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)

let engine = AVAudioEngine()
let worker = DispatchQueue(label: "tuner.analysis")
let available = DispatchSemaphore(value: 1)

func apolloDevice() -> AudioDeviceID? {
    var address = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDevices,
        mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var size: UInt32 = 0
    let system = AudioObjectID(kAudioObjectSystemObject)
    guard AudioObjectGetPropertyDataSize(system, &address, 0, nil, &size) == noErr else { return nil }
    var devices = [AudioDeviceID](repeating: 0, count: Int(size) / MemoryLayout<AudioDeviceID>.size)
    guard devices.withUnsafeMutableBytes({ AudioObjectGetPropertyData(system, &address, 0, nil, &size, $0.baseAddress!) }) == noErr else { return nil }
    address.mSelector = kAudioObjectPropertyName
    for device in devices {
        var name: Unmanaged<CFString>?
        var nameSize = UInt32(MemoryLayout.size(ofValue: name))
        let status = withUnsafeMutablePointer(to: &name) {
            AudioObjectGetPropertyData(device, &address, 0, nil, &nameSize, $0)
        }
        if status == noErr, let name, (name.takeUnretainedValue() as String).contains("Universal Audio Thunderbolt") {
            return device
        }
    }
    return nil
}

func pitch(_ samples: [Float], rate: Double) -> Double? {
    let count = samples.count
    guard count > 600 else { return nil }
    let mean = samples.reduce(0,+) / Float(count)
    let x = samples.map { $0 - mean }
    guard x.reduce(Float(0), { $0 + $1 * $1 }) / Float(count) > 0.000001 else { return nil }
    let low = max(2, Int(rate / 1200))
    let high = min(count / 2, Int(rate / 48))
    guard high > low + 2 else { return nil }
    var corr = [Float](repeating: 0, count: high + 1)
    for lag in low...high {
        var cross: Float = 0, left: Float = 0, right: Float = 0
        for i in 0..<(count - high) {
            let a = x[i], b = x[i + lag]
            cross += a * b
            left += a * a
            right += b * b
        }
        corr[lag] = cross / max(1e-10, sqrt(left * right))
    }
    let threshold = max(Float(0.68), (corr.max() ?? 0) * 0.92)
    guard let k = ((low + 1)..<high).first(where: { corr[$0] >= threshold && corr[$0] > corr[$0-1] && corr[$0] >= corr[$0+1] }) else { return nil }
    let a = corr[k-1], b = corr[k], c = corr[k+1]
    let offset = 0.5 * Double(a-c) / Double(a-2*b+c)
    return rate / (Double(k) + offset)
}

func start() {
    let input = engine.inputNode
    guard var device = apolloDevice(), let unit = input.audioUnit,
          AudioUnitSetProperty(unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0,
                               &device, UInt32(MemoryLayout<AudioDeviceID>.size)) == noErr else {
        note.stringValue = "No Apollo input"
        return
    }
    let format = input.outputFormat(forBus: 0)
    guard format.channelCount >= 2, format.sampleRate > 0 else { note.stringValue = "Input 2 unavailable"; return }
    input.installTap(onBus: 0, bufferSize: 4096, format: format) { buffer, _ in
        guard let data = buffer.floatChannelData, available.wait(timeout: .now()) == .success else { return }
        let samples = stride(from: 0, to: Int(buffer.frameLength), by: 4).map { data[1][$0] }
        worker.async {
            defer { available.signal() }
            let hz = pitch(samples, rate: format.sampleRate / 4)
            DispatchQueue.main.async {
                guard let hz, hz.isFinite else {
                    note.stringValue = "Play a string"
                    note.textColor = .labelColor
                    detail.stringValue = "Apollo Hi-Z 2 · A = 440 Hz"
                    meter.cents = nil
                    return
                }
                let midi = 69 + 12 * log2(hz / 440)
                let key = Int(midi.rounded())
                let cents = Int(((midi - Double(key)) * 100).rounded())
                let names = ["C","C♯","D","E♭","E","F","F♯","G","A♭","A","B♭","B"]
                note.stringValue = "\(names[(key % 12 + 12) % 12])\(key / 12 - 1)"
                meter.cents = Double(cents)
                note.textColor = abs(cents) < 5 ? .systemGreen : .labelColor
                detail.stringValue = String(format: "%+.0f cents  ·  %.1f Hz  ·  Hi-Z 2", Double(cents), hz)
            }
        }
    }
    do { try engine.start(); note.stringValue = "Play a string" }
    catch { note.stringValue = "Audio unavailable"; detail.stringValue = error.localizedDescription }
}
AVCaptureDevice.requestAccess(for: .audio) { granted in
    DispatchQueue.main.async {
        if granted { start() } else { note.stringValue = "Mic access needed" }
    }
}
app.run()

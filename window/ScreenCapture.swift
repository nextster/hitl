import AppKit
import ScreenCaptureKit

enum CaptureTarget {
    case phone(String)
    case simulator(String)
    case window(pid_t, String)

    var title: String {
        switch self {
        case .phone: return "Снимок с телефона"
        case .simulator: return "Снимок с симулятора"
        case .window: return "Снимок окна"
        }
    }

    var canRecord: Bool {
        if case .window = self, #unavailable(macOS 15) { return false }
        return true
    }
}

extension Ticket {
    var captureTarget: CaptureTarget? {
        if isOnPhone { return udid.flatMap { $0.isEmpty ? nil : .phone($0) } }
        if let simulatorUDID, !simulatorUDID.isEmpty { return .simulator(simulatorUDID) }
        if let capturePID, capturePID > 0, let bundleId, !bundleId.isEmpty { return .window(capturePID, bundleId) }
        return nil
    }
}

/// Owns one capture until the recorder has closed its file. Only the originating item receives it.
final class ScreenCapture: NSObject {
    private let target: CaptureTarget
    private let ticket: String
    let item: Int
    let video: Bool
    private(set) var stopping = false
    private let file: URL
    private var child: Process?
    private var stream: SCStream?
    private var finished: ((URL?, String?) -> Void)?

    init(target: CaptureTarget, ticket: String, item: Int, video: Bool) {
        self.target = target
        self.ticket = ticket
        self.item = item
        self.video = video
        file = FileManager.default.temporaryDirectory.appendingPathComponent("hitl-\(UUID().uuidString)")
            .appendingPathExtension(video ? "mp4" : "png")
    }

    private var xcrunURL: URL {
        if scriptFile != nil, let override = environment["CONVEYOR_WINDOW_XCRUN"], !override.isEmpty {
            return URL(fileURLWithPath: override)
        }
        return URL(fileURLWithPath: "/usr/bin/xcrun")
    }

    private var usesFixture: Bool {
        scriptFile != nil && environment["CONVEYOR_WINDOW_XCRUN"]?.isEmpty != false
    }

    func start(_ completion: @escaping (URL?, String?) -> Void) {
        finished = completion
        if usesFixture {
            if !video { useFixture(shotStandIn) }
            return
        }
        if !video { timeout() }
        switch target {
        case .phone(let udid):
            if video {
                launch(["devicectl", "device", "capture", "screenrecording",
                        "--device", udid, "--destination", file.path])
            } else {
                activePhoneDisplay(udid: udid) { [weak self] displayId in
                    guard let self, self.finished != nil else { return }
                    var arguments = ["devicectl", "device", "capture", "screenshot",
                                     "--device", udid, "--destination", self.file.path]
                    if let displayId { arguments += ["--display-unique-id", displayId] }
                    self.launch(arguments)
                }
            }
        case .simulator(let udid):
            let command = ["simctl", "io", udid] + (video ? ["recordVideo", "--codec=h264"] : ["screenshot"])
            // Keep the default display when possible. With two active displays simctl returns EINVAL.
            launch(command + [file.path], onInvalidArgument: command + ["--display=primary", file.path])
        case .window(let pid, let bundle):
            Task { @MainActor in
                do { try await captureWindow(pid: pid, bundle: bundle) }
                catch { complete("Проверь доступ к записи экрана") }
            }
        }
    }

    private func activePhoneDisplay(udid: String, completion: @escaping (String?) -> Void) {
        let report = FileManager.default.temporaryDirectory
            .appendingPathComponent("hitl-displays-\(UUID().uuidString).json")
        let process = Process()
        child = process
        process.executableURL = xcrunURL
        process.arguments = ["devicectl", "device", "info", "displays",
                             "--device", udid, "--timeout", "5", "--json-output", report.path]
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        process.terminationHandler = { [weak self, report] process in
            let data = process.terminationStatus == 0 ? (try? Data(contentsOf: report)) : nil
            try? FileManager.default.removeItem(at: report)
            let display = data.flatMap(ScreenCapture.selectPhoneDisplay)
            DispatchQueue.main.async {
                guard let self, self.finished != nil else { return }
                completion(display)
            }
        }
        do {
            try ActionJournal.shared.launch(process, purpose: "phone_displays", request: ticket)
        } catch {
            try? FileManager.default.removeItem(at: report)
            completion(nil)
        }
    }

    /// Picks the active integrated display's `uniqueId` when it differs from the device's primary display
    /// (e.g. an unfolded foldable iPhone whose primary outer screen is off while the inner screen is active).
    /// Returns `nil` when devicectl's default primary display should be captured.
    static func selectPhoneDisplay(from data: Data) -> String? {
        guard let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let result = root["result"] as? [String: Any],
              let rawDisplays = result["displays"] as? [[String: Any]]
        else { return nil }

        struct Display {
            let uniqueId: String?
            let primary: Bool
            let active: Bool
            let backlightState: String?
            let integrated: Bool?
        }

        let displays = rawDisplays.map { item -> Display in
            let integrated: Bool?
            if let type = item["type"] as? [String: Any] {
                integrated = type["integrated"] != nil
            } else if let type = item["type"] as? String {
                integrated = type == "integrated"
            } else {
                integrated = nil
            }
            let uniqueId = (item["uniqueId"] as? String).flatMap { $0.isEmpty ? nil : $0 }
            return Display(
                uniqueId: uniqueId,
                primary: item["primary"] as? Bool ?? false,
                active: item["active"] as? Bool ?? false,
                backlightState: item["backlightState"] as? String,
                integrated: integrated
            )
        }

        let hasTypeInfo = displays.contains { $0.integrated != nil }
        let candidates = hasTypeInfo ? displays.filter { $0.integrated == true } : displays
        guard candidates.count > 1 else { return nil }

        let groups: [[Display]] = [
            candidates.filter { $0.active && $0.backlightState == "activeOn" },
            candidates.filter { $0.active },
            candidates.filter { $0.backlightState != nil && $0.backlightState != "off" },
        ]
        for group in groups where !group.isEmpty {
            if group.contains(where: { $0.primary }) { return nil }
            if let uniqueId = group.compactMap(\.uniqueId).first { return uniqueId }
        }
        return nil
    }

    private func useFixture(_ path: String?) {
        guard let path, (try? FileManager.default.copyItem(at: URL(fileURLWithPath: path), to: file)) != nil
        else { return complete("Нет тестового файла") }
        complete()
    }

    private func launch(_ arguments: [String], onInvalidArgument retry: [String]? = nil) {
        let process = Process()
        child = process
        process.executableURL = xcrunURL
        process.arguments = arguments
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        process.terminationHandler = { [weak self, file] process in
            DispatchQueue.main.async {
                guard let self, self.finished != nil else {
                    try? FileManager.default.removeItem(at: file)
                    return
                }
                if process.terminationStatus == EINVAL, !self.stopping, let retry {
                    self.launch(retry)
                    return
                }
                self.complete(process.terminationStatus == 0 ? nil : "Не удалось снять экран")
            }
        }
        do { try ActionJournal.shared.launch(process, purpose: video ? "screen_recording" : "phone_screenshot", request: ticket) }
        catch { complete("Не удалось начать съёмку") }
    }

    func stop() {
        guard video, !stopping, finished != nil else { return }
        stopping = true
        if usesFixture { return useFixture(environment["CONVEYOR_WINDOW_VIDEO"]) }
        if let child, child.isRunning { child.interrupt() }
        if let stream { stopStream(stream) }
        timeout()
    }

    private func stopStream(_ stream: SCStream) {
        stream.stopCapture { [weak self] error in
            if error != nil {
                DispatchQueue.main.async { self?.complete("Не удалось закончить запись") }
            }
        }
    }

    // Bound setup/finalization, never the duration of a recording the person is making.
    private func timeout() {
        DispatchQueue.main.asyncAfter(deadline: .now() + (video ? 60 : 20)) { [weak self] in
            guard let self, self.finished != nil else { return }
            if let child = self.child, child.isRunning { child.terminate() }
            self.complete("Устройство не ответило")
        }
    }

    func cancel() {
        finished = nil
        if let child, child.isRunning { child.terminate() }
        if let stream { stream.stopCapture(completionHandler: nil) }
        try? FileManager.default.removeItem(at: file)
    }

    private func complete(_ error: String? = nil) {
        guard let handler = finished else { return }
        finished = nil
        if error != nil {
            if let stream { stream.stopCapture(completionHandler: nil) }
            try? FileManager.default.removeItem(at: file)
        }
        stream = nil
        handler(error == nil ? file : nil, error)
    }
}

extension ScreenCapture: SCStreamDelegate {
    @MainActor
    private func captureWindow(pid: pid_t, bundle: String) async throws {
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        guard finished != nil else { return }
        // Never fall back to the frontmost window, a different launch of this app, or the desktop.
        let matching = content.windows.filter {
            $0.owningApplication?.processID == pid && $0.owningApplication?.bundleIdentifier == bundle
                && $0.windowLayer == 0 && !$0.frame.isEmpty
        }
        guard let window = matching.max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }) else {
            return complete("Окно приложения не найдено")
        }
        let filter = SCContentFilter(desktopIndependentWindow: window)
        let config = SCStreamConfiguration()
        let scale = CGFloat(filter.pointPixelScale)
        config.width = max(2, Int(filter.contentRect.width * scale) / 2 * 2)
        config.height = max(2, Int(filter.contentRect.height * scale) / 2 * 2)
        config.showsCursor = false
        config.ignoreShadowsSingleWindow = true
        if !video {
            let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
            guard finished != nil else { return }
            guard let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]) else {
                return complete("Не удалось сохранить снимок")
            }
            try png.write(to: file, options: .atomic)
            return complete()
        }
        guard #available(macOS 15, *) else { return complete("Для записи окна нужна macOS 15") }
        let recording = SCRecordingOutputConfiguration()
        recording.outputURL = file
        recording.outputFileType = .mp4
        let stream = SCStream(filter: filter, configuration: config, delegate: self)
        try stream.addRecordingOutput(SCRecordingOutput(configuration: recording, delegate: self))
        try await stream.startCapture()
        guard finished != nil else { try? await stream.stopCapture(); return }
        self.stream = stream
        if stopping { stopStream(stream) }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        DispatchQueue.main.async { self.complete("Окно недоступно") }
    }
}

@available(macOS 15, *)
extension ScreenCapture: SCRecordingOutputDelegate {
    func recordingOutputDidFinishRecording(_ recordingOutput: SCRecordingOutput) {
        DispatchQueue.main.async { self.complete() }
    }

    func recordingOutput(_ recordingOutput: SCRecordingOutput, didFailWithError error: Error) {
        DispatchQueue.main.async { self.complete("Не удалось сохранить видео") }
    }
}

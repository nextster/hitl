// Global keyboard shortcut (⌃M) via Carbon RegisterEventHotKey: works from any app without Accessibility permission,
// consumes the keystroke so ^M does not leak into terminals/editors, and is active only while the check window is visible.

import AppKit
import Carbon.HIToolbox

final class GlobalHotKey {
    private static let signature: OSType = 0x4849544C  // "HITL"
    private static let foldID: UInt32 = 1

    private var eventHandler: EventHandlerRef?
    private var hotKeyRef: EventHotKeyRef?
    private let onPress: () -> Void

    var isRegistered: Bool { hotKeyRef != nil }

    init(onPress: @escaping () -> Void) {
        self.onPress = onPress
    }

    deinit {
        unregister()
        if let eventHandler {
            RemoveEventHandler(eventHandler)
        }
    }

    func register() {
        guard scriptFile == nil, hotKeyRef == nil else { return }
        if eventHandler == nil {
            var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
            let pointer = Unmanaged.passUnretained(self).toOpaque()
            let installed = InstallEventHandler(
                GetEventDispatcherTarget(),
                { _, event, userData -> OSStatus in
                    guard let event, let userData else { return OSStatus(eventNotHandledErr) }
                    var hotKeyID = EventHotKeyID()
                    let status = GetEventParameter(
                        event,
                        EventParamName(kEventParamDirectObject),
                        EventParamType(typeEventHotKeyID),
                        nil,
                        MemoryLayout<EventHotKeyID>.size,
                        nil,
                        &hotKeyID
                    )
                    guard status == noErr,
                          hotKeyID.signature == GlobalHotKey.signature,
                          hotKeyID.id == GlobalHotKey.foldID else {
                        return OSStatus(eventNotHandledErr)
                    }
                    let box = Unmanaged<GlobalHotKey>.fromOpaque(userData).takeUnretainedValue()
                    DispatchQueue.main.async { box.onPress() }
                    return noErr
                },
                1,
                &spec,
                pointer,
                &eventHandler
            )
            if installed != noErr {
                log("GlobalHotKey: InstallEventHandler failed (\(installed))")
                return
            }
        }
        let keyID = EventHotKeyID(signature: Self.signature, id: Self.foldID)
        let status = RegisterEventHotKey(UInt32(kVK_ANSI_M), UInt32(controlKey), keyID, GetEventDispatcherTarget(), 0, &hotKeyRef)
        if status != noErr {
            hotKeyRef = nil
            log("GlobalHotKey: RegisterEventHotKey(⌃M) failed (\(status))")
        }
    }

    func unregister() {
        if let hotKeyRef {
            UnregisterEventHotKey(hotKeyRef)
            self.hotKeyRef = nil
        }
    }
}

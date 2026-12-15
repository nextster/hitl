// The comment of an item and the pictures and movies attached to it.

import AppKit

extension Controller {
    func showShots() {
        shotsRow.arrangedSubviews.forEach { $0.removeFromSuperview() }
        guard let ticket = active, marks.indices.contains(index) else { return }
        let shots = marks[index].shots ?? []
        for (number, path) in shots.enumerated() {
            let shot = ShotView(path: path)
            shot.open = { [weak self] in self?.look(at: number, among: shots) }
            shot.remove = { [weak self] in self?.removeShot(number) }
            shotsRow.addArrangedSubview(shot)
        }
        let target = ticket.captureTarget
        let ready = capture == nil && !importingMedia && shots.count < mostShots
        phoneShot.isHidden = target == nil
        phoneShot.title = capture?.video == false ? "Снимаю…" : target?.title ?? "Снимок"
        phoneShot.isEnabled = ready
        phoneShot.setAccessibilityLabel(phoneShot.title)
        recordVideo.isHidden = target?.canRecord != true
        let recording = capture?.video == true
        recordVideo.title = recording ? (capture?.stopping == true ? "Сохраняю…" : "Стоп") : "Записать видео"
        recordVideo.symbol = recording ? "stop.circle.fill" : "video"
        recordVideo.color = recording ? Ink.no : Ink.link
        recordVideo.isEnabled = ready || (recording && capture?.stopping == false)
        recordVideo.setAccessibilityLabel(recordVideo.title)
        if let capture, recording, capture.item != index {
            recordVideo.trail = "Пункт \(marks[capture.item].label)"
        } else {
            recordVideo.trail = ""
        }
        mediaStatus.isHidden = mediaStatus.stringValue.isEmpty
        shown[ObjectIdentifier(captureRow)] = target != nil || !mediaStatus.isHidden
        shown[ObjectIdentifier(shotsRow)] = !shots.isEmpty
        arrange()
    }

    func takeScreen(video: Bool) {
        if video, let capture, capture.video {
            capture.stop()
            showShots()
            layout()
            return
        }
        guard let ticket = active, let target = ticket.captureTarget, !video || target.canRecord, capture == nil, !importingMedia,
              (marks[index].shots ?? []).count < mostShots else { return }
        let item = index
        let session = ScreenCapture(target: target, ticket: ticket.id, item: item, video: video)
        capture = session
        mediaStatus.stringValue = ""
        showShots()
        layout()
        session.start { [weak self, weak session] file, error in
            guard let self, let session, self.capture === session else { return }
            self.capture = nil
            guard self.active?.id == ticket.id else { return }
            if let file {
                self.importFiles([file], at: item, captured: true)
            } else {
                self.mediaError(error ?? "Не удалось снять экран")
            }
        }
    }

    private func mediaError(_ message: String) {
        mediaStatus.stringValue = message
        NSSound.beep()
        showShots()
        layout()
    }

    /// The file must be in the answer before the queue sends it or switches to another check.
    func canLeaveWithMedia() -> Bool {
        guard capture == nil && !importingMedia else {
            if capture?.video == true { takeScreen(video: true) }
            else { NSSound.beep() }
            return false
        }
        return true
    }

    /// Makes this app the active one while the comment field has focus so dictation tools
    /// (such as Tolk and macOS Dictation) and Accessibility target the comment instead of the app behind the panel.
    func activateForNote() {
        wantsActive = true
        guard scriptFile == nil else { return }
        if !NSApp.isActive, let front = NSWorkspace.shared.frontmostApplication, front.processIdentifier != getpid() {
            appBefore = front
        }
        if !NSApp.isActive { NSApp.activate(ignoringOtherApps: true) }
        if !panel.isKeyWindow { panel.makeKey() }
    }

    func focusNote(ifEmpty: Bool = false) {
        // He pressed it on the phone: the comment is written there, and the keyboard here stays where it is.
        if fromPhone || (ifEmpty && !note.string.isEmpty) { return }
        if scriptFile == nil { panel.makeKey() }
        let wasEditing = isEditingNote
        panel.makeFirstResponder(note.text)
        if wasEditing { activateForNote() }
        note.text.setSelectedRange(NSRange(location: (note.string as NSString).length, length: 0))
    }

    func leaveNote() {
        guard active != nil else { return }
        marks[index].note = note.string
        wantsActive = false
        if isEditingNote { panel.makeFirstResponder(nil) }
    }

    func noteChanged() {
        guard active != nil else { return }
        marks[index].note = note.string
        touch(index)
        layout()
        saveAnswers()  // every letter: a comment half written is his too
    }

    func paste(from board: NSPasteboard) {
        guard active != nil else { return }
        if board.types?.contains(.fileURL) == true {
            if !attachFiles(from: board) { NSSound.beep() }
        } else if let data = board.data(forType: .png) ?? board.data(forType: .tiff), let picture = Media.png(data) {
            guard capture == nil, !importingMedia, attach(.picture(picture), at: index) else { return NSSound.beep() }
            mediaStatus.stringValue = ""
            showShots()
            layout()
        } else if let text = board.string(forType: .string) {
            if !isEditingNote { focusNote() }
            note.text.insertText(text, replacementRange: note.text.selectedRange())
        }
    }

    func attachFiles(from board: NSPasteboard) -> Bool {
        guard active != nil, capture == nil, !importingMedia else { return false }
        let files = Media.files(on: board)
        guard !files.isEmpty else { return false }
        importFiles(files, at: index, captured: false)
        return true
    }

    private func importFiles(_ files: [URL], at item: Int, captured: Bool) {
        guard let id = active?.id else { return }
        importingMedia = true
        mediaStatus.stringValue = ""
        showShots()
        layout()
        Task { @MainActor in
            var error: String?
            for file in files {
                defer { if captured { try? FileManager.default.removeItem(at: file) } }
                guard active?.id == id else { break }
                guard (marks[item].shots ?? []).count < mostShots else {
                    error = "До четырёх вложений"
                    break
                }
                guard let media = await Media.read(file) else {
                    error = "Не удалось прочитать файл"
                    continue
                }
                guard active?.id == id, attach(media, at: item) else {
                    if case .movie(let temp) = media { try? FileManager.default.removeItem(at: temp) }
                    error = "Не удалось добавить файл"
                    continue
                }
            }
            importingMedia = false
            if active?.id == id, let error { return mediaError(error) }
            showShots()
            layout()
        }
    }

    private func attach(_ media: Media, at item: Int) -> Bool {
        guard let ticket = active, marks.indices.contains(item) else { return false }
        var shots = marks[item].shots ?? []
        guard shots.count < mostShots,
              let file = media.save(ticket: ticket.id, item: item + 1, counter: &shotNumber) else { return false }
        shots.append(file.path)
        marks[item].shots = shots
        saveAnswers()
        tellPhone()
        return true
    }

    private func removeShot(_ number: Int) {
        guard var shots = marks[index].shots, shots.indices.contains(number) else { return }
        closeLook()
        try? FileManager.default.removeItem(atPath: shots.remove(at: number))
        marks[index].shots = shots.isEmpty ? nil : shots
        mediaStatus.stringValue = ""
        saveAnswers()
        tellPhone()
        showShots()
        layout()
    }
}

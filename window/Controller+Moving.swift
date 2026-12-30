// Where the window stands and how he moves it: the middle of the screen or the place he put it at, Shift and the mouse.

import AppKit

extension Controller {
    /// Where a window of this size has its top right corner when it stands in the middle of the screen he is at:
    /// «чтобы окно вылезало по центру по умолчанию».
    func middle(for size: NSSize) -> NSPoint {
        guard let screen = sight(NSScreen.main)?.free else { return NSPoint(x: size.width, y: size.height) }
        stoodIn = screen
        return NSPoint(x: (screen.midX + size.width / 2).rounded(), y: (screen.midY + size.height / 2).rounded())
    }

    /// Default corner for the folded square: top-right of the current screen's visible area, out of the way of content.
    func defaultFoldedCorner() -> NSPoint {
        let current = panel.screen ?? anchor.flatMap { corner in
            NSScreen.screens.first { $0.frame.contains(NSPoint(x: corner.x - panelWidth / 2, y: corner.y - 1)) }
        } ?? NSScreen.main
        guard let free = sight(current)?.free else { return NSPoint(x: foldSquareSize + 16, y: foldSquareSize + 16) }
        return NSPoint(x: (free.maxX - 16).rounded(), y: (free.maxY - 16).rounded())
    }

    /// The place he put the window at, while the screen it was on is there.
    var putInSight: NSPoint? {
        guard let put else { return nil }
        let top = NSPoint(x: put.x - panelWidth / 2, y: put.y - 1)
        return NSScreen.screens.contains { $0.frame.contains(top) } ? put : nil
    }

    /// The place he dragged the folded square to, while that screen is still attached.
    var foldedPutInSight: NSPoint? {
        guard let foldedPut else { return nil }
        let probe = NSPoint(x: foldedPut.x - foldSquareSize / 2, y: foldedPut.y - foldSquareSize / 2)
        return NSScreen.screens.contains { $0.frame.contains(probe) } ? foldedPut : nil
    }

    /// Keeps the window inside the visible bounds of its screen vertically and horizontally.
    func fitted(_ frame: NSRect) -> NSRect {
        // Not while he is moving it: a window is not pulled from under his hand.
        guard carry == nil, foldDragStartCorner == nil, scriptFile != nil || NSEvent.pressedMouseButtons & 1 == 0 else { return frame }
        let top = NSPoint(x: frame.midX, y: frame.maxY - 1)
        guard let screen = sight(NSScreen.screens.first { $0.frame.contains(top) } ?? NSScreen.main)?.free else { return frame }
        var frame = frame
        let pad: CGFloat = 8
        frame.origin.y = max(frame.minY, screen.minY + pad)
        if frame.maxY > screen.maxY { frame.origin.y = screen.maxY - frame.height }
        if frame.width + pad * 2 <= screen.width {
            frame.origin.x = min(max(frame.minX, screen.minX + pad), screen.maxX - frame.width - pad)
        }
        return frame
    }

    /// The window is not where it was put: he has dragged it, and there it stays.
    @objc func windowMoved() {
        guard isUp, !full, let placed else { return }
        let frame = panel.frame
        guard abs(frame.minX - placed.minX) > 0.5 || abs(frame.minY - placed.minY) > 0.5 else { return }
        self.placed = frame
        stand(at: NSPoint(x: frame.maxX, y: frame.maxY))
    }

    /// His own choice of the place: it holds for this window and for the checks to come.
    private func stand(at corner: NSPoint) {
        if folded {
            foldedAnchor = corner
            foldedPut = corner
        } else {
            anchor = corner
            put = corner
        }
        savingPlace?.invalidate()
        savingPlace = nil
        // Written once the move has come to rest, not at every step of it.
        if scriptFile != nil {
            writePlace()
        } else {
            savingPlace = Timer.scheduledTimer(withTimeInterval: 0.4, repeats: false) { [weak self] _ in self?.writePlace() }
        }
    }

    private func writePlace() {
        let corner = put.map { [Double($0.x), Double($0.y)] }
        let foldedCorner = foldedPut.map { [Double($0.x), Double($0.y)] }
        guard corner != nil || foldedCorner != nil else { return }
        try? JSONEncoder().encode(Place(corner: corner, foldedCorner: foldedCorner)).write(to: placeFile, options: .atomic)
    }

    func beginFoldDrag() {
        guard folded else { return }
        foldDragStartCorner = NSPoint(x: panel.frame.maxX, y: panel.frame.maxY)
    }

    func moveFoldDrag(from start: NSPoint, to now: NSPoint) {
        guard folded, let base = foldDragStartCorner else { return }
        let corner = NSPoint(x: (base.x + now.x - start.x).rounded(), y: (base.y + now.y - start.y).rounded())
        var frame = panel.frame
        frame.origin = NSPoint(x: corner.x - frame.width, y: corner.y - frame.height)
        guard frame.origin != panel.frame.origin else { return }
        let minW = min(80, frame.width), minH = min(40, frame.height)
        guard NSScreen.screens.contains(where: { $0.frame.intersection(frame).width >= minW && $0.frame.intersection(frame).height >= minH }) else { return }
        placed = frame
        panel.setFrameOrigin(frame.origin)
        stand(at: corner)
    }

    func endFoldDrag() {
        foldDragStartCorner = nil
        if folded, scriptFile == nil {
            stepBack()
        }
    }

    /// The window goes where the pointer goes. With Shift held down while the keyboard is here, without a click,
    /// until Shift comes up: «как в obsidian overlay плагине». Or by the mouse, pressed on anything that is not
    /// pressed or written in, until the button comes up: «да и просто мышкой двигать тоже не помешает».
    struct Carry {
        let pointer: NSPoint
        let corner: NSPoint
        let byMouse: Bool
    }

    private var pointer: NSPoint { scriptedPointer ?? NSEvent.mouseLocation }
    private var canMove: Bool { isUp && !full && active != nil }

    private func carries(_ flags: NSEvent.ModifierFlags) -> Bool {
        flags.contains(.shift) && flags.isDisjoint(with: [.command, .control, .option])
    }

    func modifiersChanged(_ event: NSEvent) {
        if carry?.byMouse == true { return }  // the mouse has the window: the keys change nothing
        guard carries(event.modifierFlags) else {
            setDown()
            return
        }
        // Only Shift going down picks the window up: not ⌘ let go while Shift is still held.
        guard carry == nil, canMove, hasKeyboard, event.keyCode == 56 || event.keyCode == 60 else { return }
        pickUp(byMouse: false)
    }

    /// Whether a press at this point of the window takes the window along. Everything does but what is pressed
    /// or written in, and but the text of the check: a pull of the mouse selects it, «текст выделяется, как сейчас».
    func takesAlong(at point: NSPoint) -> Bool {
        guard canMove, let content = panel.contentView else { return false }
        var view = content.hitTest(content.superview?.convert(point, from: nil) ?? point)
        if view == nil { return false }
        while let here = view {
            if here is Tap || here is NoteView || here is ShotView || here is NSButton || here is LivePage { return false }
            if let label = here as? NSTextField, label.isSelectable { return false }
            if let text = here as? NSTextView, text.isSelectable { return false }
            view = here.superview
        }
        return true
    }

    func pressed(at point: NSPoint) {
        if carry == nil, takesAlong(at: point) { pickUp(byMouse: true) }
    }

    func lifted() {
        if carry?.byMouse == true { setDown() }
    }

    private func pickUp(byMouse: Bool) {
        carry = Carry(pointer: pointer, corner: NSPoint(x: panel.frame.maxX, y: panel.frame.maxY), byMouse: byMouse)
        guard scriptFile == nil else { return }
        let timer = Timer(timeInterval: 1.0 / 120, repeats: true) { [weak self] _ in self?.follow() }
        RunLoop.main.add(timer, forMode: .common)
        carrying = timer
    }

    func follow() {
        guard let carry else { return }
        // Shift or the button let go where this app did not hear of it ends the move as well.
        let held = carry.byMouse ? scriptFile != nil || NSEvent.pressedMouseButtons & 1 != 0
                                 : hasKeyboard && (scriptFile != nil || carries(NSEvent.modifierFlags))
        guard canMove, held else {
            setDown()
            return
        }
        let now = pointer
        let corner = NSPoint(x: (carry.corner.x + now.x - carry.pointer.x).rounded(), y: (carry.corner.y + now.y - carry.pointer.y).rounded())
        var frame = panel.frame
        frame.origin = NSPoint(x: corner.x - frame.width, y: corner.y - frame.height)
        guard frame.origin != panel.frame.origin else { return }
        // Never so far off every screen that nothing of it is left to see.
        let minW = min(80, frame.width), minH = min(40, frame.height)
        guard NSScreen.screens.contains(where: { $0.frame.intersection(frame).width >= minW && $0.frame.intersection(frame).height >= minH }) else { return }
        placed = frame
        panel.setFrameOrigin(frame.origin)
        stand(at: corner)
    }

    func setDown() {
        carrying?.invalidate()
        carrying = nil
        carry = nil
        foldDragStartCorner = nil
    }
}

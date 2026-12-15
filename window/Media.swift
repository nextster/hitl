import AppKit
import AVFoundation
import UniformTypeIdentifiers

enum Media {
    case picture(Data)
    case movie(URL)

    static func isMovie(_ url: URL) -> Bool {
        ["mp4", "mov", "m4v"].contains(url.pathExtension.lowercased())
    }

    static func files(on board: NSPasteboard) -> [URL] {
        let files = board.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
        return files.filter { isMovie($0) || UTType(filenameExtension: $0.pathExtension)?.conforms(to: .image) == true }
    }

    static func png(_ data: Data) -> Data? {
        if data.starts(with: [0x89, 0x50, 0x4E, 0x47]) { return data }
        guard let image = NSImage(data: data), let tiff = image.tiffRepresentation else { return nil }
        return NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:])
    }

    private static let posters: NSCache<NSURL, NSImage> = {
        let cache = NSCache<NSURL, NSImage>()
        cache.countLimit = 16
        return cache
    }()

    static func cachedPoster(for file: URL) -> NSImage? { posters.object(forKey: file as NSURL) }

    static func poster(for file: URL) async -> NSImage? {
        if let cached = posters.object(forKey: file as NSURL) { return cached }
        let asset = AVURLAsset(url: file)
        guard (try? await asset.load(.isPlayable)) == true else { return nil }
        let generator = AVAssetImageGenerator(asset: asset)
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: 512, height: 512)
        guard let frame = try? await generator.image(at: .zero).image else { return nil }
        let image = NSImage(cgImage: frame, size: .zero)
        posters.setObject(image, forKey: file as NSURL, cost: frame.bytesPerRow * frame.height)
        return image
    }

    /// Copy Finder files before publishing the attachment. A link to the original would let deletion or
    /// later edits change an answer, and Finder's modification date may already be past retention.
    static func read(_ file: URL) async -> Media? {
        let source = file.resolvingSymlinksInPath()
        guard (try? source.resourceValues(forKeys: [.isRegularFileKey]))?.isRegularFile == true else { return nil }
        guard isMovie(file) else {
            guard let bytes = try? Data(contentsOf: source), let data = png(bytes) else { return nil }
            return .picture(data)
        }
        let temp = shotsDirectory.appendingPathComponent(".\(UUID().uuidString).\(file.pathExtension.lowercased())")
        do {
            try FileManager.default.createDirectory(at: shotsDirectory, withIntermediateDirectories: true)
            try FileManager.default.copyItem(at: source, to: temp)
            try FileManager.default.setAttributes([.modificationDate: Date(), .posixPermissions: 0o600], ofItemAtPath: temp.path)
            if await poster(for: temp) != nil { return .movie(temp) }
        } catch {}
        try? FileManager.default.removeItem(at: temp)
        return nil
    }

    /// Publish without overwriting an older window's attachments when its counter restarts.
    func save(ticket: String, item: Int, counter: inout Int) -> URL? {
        let aside: URL
        switch self {
        case .picture(let data):
            aside = shotsDirectory.appendingPathComponent(".\(UUID().uuidString).png")
            do {
                try FileManager.default.createDirectory(at: shotsDirectory, withIntermediateDirectories: true)
                try data.write(to: aside, options: .atomic)
            } catch { return nil }
        case .movie(let temp): aside = temp
        }
        defer { try? FileManager.default.removeItem(at: aside) }
        for number in (counter + 1)...(counter + 1000) {
            let file = shotsDirectory.appendingPathComponent("\(ticket)-\(item)-\(number).\(aside.pathExtension)")
            if link(aside.path, file.path) == 0 {
                counter = number
                if let image = Self.posters.object(forKey: aside as NSURL) {
                    Self.posters.setObject(image, forKey: file as NSURL)
                    Self.posters.removeObject(forKey: aside as NSURL)
                }
                return file
            }
            if errno != EEXIST { return nil }
        }
        return nil
    }
}

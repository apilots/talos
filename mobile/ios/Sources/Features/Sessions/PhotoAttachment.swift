import Foundation
import ImageIO
import UniformTypeIdentifiers

enum PhotoAttachment {
    enum ImportError: Error { case unreadable }

    // File storage checks the actual bytes. Preserve formats in the default image allowlist.
    static func prepare(label: String, data: Data?) throws -> (name: String, bytes: Data) {
        guard let data, let source = CGImageSourceCreateWithData(data as CFData, nil),
              let identifier = CGImageSourceGetType(source), CGImageSourceGetCount(source) > 0,
              let type = UTType(identifier as String) else { throw ImportError.unreadable }
        switch type {
        case .jpeg: return (label + ".jpg", data)
        case .png: return (label + ".png", data)
        case .webP: return (label + ".webp", data)
        default: break
        }

        // Apply orientation while decoding and bound peak memory on high-resolution camera photos.
        let index = CGImageSourceGetPrimaryImageIndex(source)
        guard let properties = CGImageSourceCopyPropertiesAtIndex(source, index, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int, width > 0,
              let height = properties[kCGImagePropertyPixelHeight] as? Int, height > 0 else {
            throw ImportError.unreadable
        }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: min(4096, max(width, height))
        ]
        let output = NSMutableData()
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, index, options as CFDictionary),
              let destination = CGImageDestinationCreateWithData(output, UTType.jpeg.identifier as CFString, 1, nil)
        else { throw ImportError.unreadable }
        CGImageDestinationAddImage(destination, image, [kCGImageDestinationLossyCompressionQuality: 0.9] as CFDictionary)
        guard CGImageDestinationFinalize(destination) else { throw ImportError.unreadable }
        return (label + ".jpg", output as Data)
    }
}

import Foundation
import ImageIO
import Testing
import UniformTypeIdentifiers
@testable import SessionsFeature

struct PhotoAttachmentTests {
    private func sample(_ type: UTType) throws -> Data {
        let context = try #require(CGContext(data: nil, width: 128, height: 64, bitsPerComponent: 8,
                                             bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                             bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
        context.setFillColor(red: 0.4, green: 0.2, blue: 0.1, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 128, height: 64))
        let image = try #require(context.makeImage())
        let bytes = NSMutableData()
        let encoder = try #require(CGImageDestinationCreateWithData(bytes, type.identifier as CFString, 1, nil))
        CGImageDestinationAddImage(encoder, image, nil)
        try #require(CGImageDestinationFinalize(encoder))
        return bytes as Data
    }

    @Test func heicPhotoBecomesDecodableJPEG() throws {
        let photo = try PhotoAttachment.prepare(label: "Photo", data: sample(.heic))
        #expect(photo.name == "Photo.jpg")
        let source = try #require(CGImageSourceCreateWithData(photo.bytes as CFData, nil))
        #expect(CGImageSourceGetType(source) as String? == UTType.jpeg.identifier)
        let image = try #require(CGImageSourceCreateImageAtIndex(source, 0, nil))
        #expect(image.width == 128)
        #expect(image.height == 64)
    }

    @Test func supportedPhotosKeepTheirOriginalBytes() throws {
        for (type, suffix) in [(UTType.jpeg, "jpg"), (.png, "png")] {
            let data = try sample(type)
            let photo = try PhotoAttachment.prepare(label: "Photo", data: data)
            #expect(photo.name == "Photo." + suffix)
            #expect(photo.bytes == data)
        }
    }

    @Test func androidPhotosUseTheFileStoreFormats() throws {
        // 10x10 solid color fixtures. ImageIO can decode both types even without encoders.
        let webp = try #require(Data(base64Encoded:
            "UklGRjwAAABXRUJQVlA4IDAAAADQAQCdASoKAAoAAUAmJaACdLoB+AADsAD+8ut//NgVzXPv9//S4P0uD9Lg/9KQAAA="))
        let original = try PhotoAttachment.prepare(label: "Photo", data: webp)
        #expect(original.name == "Photo.webp")
        #expect(original.bytes == webp)
        let avif = try #require(Data(base64Encoded:
            "AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUIAAADrbWV0YQAAAAAAAAAhaGRscgAAAAAAAAAAcGljdAAAAAAA" +
            "AAAAAAAAAAAAAAAOcGl0bQAAAAAAAQAAAB5pbG9jAAAAAEQAAAEAAQAAAAEAAAETAAAAHwAAAChpaW5mAAAAAAABAAAA" +
            "GmluZmUCAAAAAAEAAGF2MDFDb2xvcgAAAABqaXBycAAAAEtpcGNvAAAAFGlzcGUAAAAAAAAACgAAAAoAAAAQcGl4aQAA" +
            "AAADCAgIAAAADGF2MUOBAAwAAAAAE2NvbHJuY2x4AAEADQAGgAAAABdpcG1hAAAAAAAAAAEAAQQBAoMEAAAAJ21kYXQS" +
            "AAoGGAzmWBCAMhMUAAMMMMQAAHidbEnN198cOOaA"))
        let converted = try PhotoAttachment.prepare(label: "Photo", data: avif)
        #expect(converted.name == "Photo.jpg")
        let source = try #require(CGImageSourceCreateWithData(converted.bytes as CFData, nil))
        #expect(CGImageSourceGetType(source) as String? == UTType.jpeg.identifier)
        #expect(CGImageSourceCreateImageAtIndex(source, 0, nil)?.width == 10)
    }
}

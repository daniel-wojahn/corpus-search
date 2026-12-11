import CoreGraphics
import Foundation
import Vision

private struct Region: Encodable {
    let text: String
    let x: CGFloat
    let y: CGFloat
    let w: CGFloat
    let h: CGFloat
    let runs: [TextRun]?
}

private struct TextRun: Encodable {
    var text: String
    let x: CGFloat
    let w: CGFloat
}

private enum OcrError: LocalizedError {
    case usage, unreadablePDF, unreadablePage, unsupportedLanguage

    var errorDescription: String? {
        switch self {
        case .usage: "Invalid OCR command."
        case .unreadablePDF: "The scan could not be opened."
        case .unreadablePage: "The scan has an unreadable page."
        case .unsupportedLanguage: "This macOS version does not support the selected OCR language."
        }
    }
}

@main
struct OcrTool {
    static func main() {
        do { try run(Array(CommandLine.arguments.dropFirst())) }
        catch {
            FileHandle.standardError.write(Data((error.localizedDescription + "\n").utf8))
            exit(1)
        }
    }

    private static func run(_ arguments: [String]) throws {
        guard let command = arguments.first else { throw OcrError.usage }
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        if command == "languages" {
            let languages = try request.supportedRecognitionLanguages()
            FileHandle.standardOutput.write(try JSONEncoder().encode(languages))
            return
        }
        guard arguments.count == 4 else { throw OcrError.usage }
        let language = arguments[3]
        switch command {
        case "vision":
            // The latest accurate recognizer can fail to load for these languages on macOS 27.
            if #available(macOS 27.0, *), ["en-US", "de-DE", "fr-FR", "es-ES", "it-IT", "pt-BR"].contains(language) {
                request.revision = 2
            }
        case "vision-legacy":
            request.revision = 2
        case "vision-fast":
            request.recognitionLevel = .fast
        default:
            throw OcrError.usage
        }
        if language == "auto" {
            request.automaticallyDetectsLanguage = true
        } else {
            guard try request.supportedRecognitionLanguages().contains(language)
            else { throw OcrError.unsupportedLanguage }
            request.recognitionLanguages = [language]
        }
        request.usesLanguageCorrection = true
        guard let pdf = CGPDFDocument(URL(fileURLWithPath: arguments[1]) as CFURL),
              pdf.isUnlocked, pdf.numberOfPages > 0 else { throw OcrError.unreadablePDF }
        let output = URL(fileURLWithPath: arguments[2], isDirectory: false)
        var pages = [[Region]]()
        for number in 1...pdf.numberOfPages {
            try autoreleasepool {
                guard let page = pdf.page(at: number) else { throw OcrError.unreadablePage }
                let image = try render(page, maxEdge: 2400)
                let timeout = DispatchWorkItem {
                    FileHandle.standardError.write(Data("Apple Vision stopped responding.\n".utf8))
                    exit(2)
                }
                DispatchQueue.global().asyncAfter(deadline: .now() + 75, execute: timeout)
                defer { timeout.cancel() }
                try VNImageRequestHandler(cgImage: image, options: [:]).perform([request])
                pages.append((request.results ?? []).compactMap { observation in
                    guard let candidate = observation.topCandidates(1).first else { return nil }
                    let box = observation.boundingBox
                    return Region(text: candidate.string, x: box.minX, y: 1 - box.maxY,
                                  w: box.width, h: box.height, runs: textRuns(candidate))
                })
            }
            print("CORPUS_SEARCH_PAGE \(number)/\(pdf.numberOfPages)")
            fflush(stdout)
        }
        try JSONEncoder().encode(pages).write(to: output, options: .atomic)
    }

    private static func textRuns(_ candidate: VNRecognizedText) -> [TextRun]? {
        let text = candidate.string
        var space = false
        var runs: [TextRun] = []
        for index in text.indices {
            let character = text[index]
            if character.isWhitespace {
                space = !runs.isEmpty
                continue
            }
            let range = index..<text.index(after: index)
            guard let box = (try? candidate.boundingBox(for: range))?.boundingBox,
                  box.minX >= 0, box.maxX <= 1, box.width > 0 else { return nil }
            if let last = runs.last {
                if last.x == box.minX && last.w == box.width && !space {
                    runs[runs.count - 1].text.append(character)
                    continue
                }
                guard box.minX > last.x else { return nil }
                if space {
                    let edge = last.x + last.w
                    guard box.minX > edge else { return nil }
                    runs.append(TextRun(text: " ", x: edge, w: box.minX - edge))
                }
            }
            runs.append(TextRun(text: String(character), x: box.minX, w: box.width))
            space = false
        }
        return runs.count > 1 ? runs : nil
    }

    private static func render(_ page: CGPDFPage, maxEdge: CGFloat) throws -> CGImage {
        let crop = page.getBoxRect(.cropBox)
        guard crop.width > 0, crop.height > 0 else { throw OcrError.unreadablePage }
        let rotated = !page.rotationAngle.isMultiple(of: 180)
        let points = CGSize(width: rotated ? crop.height : crop.width,
                            height: rotated ? crop.width : crop.height)
        let scale = min(maxEdge / max(crop.width, crop.height), 3.5)
        let width = max(1, Int((scale * points.width).rounded()))
        let height = max(1, Int((scale * points.height).rounded()))
        let frame = CGRect(x: 0, y: 0, width: width, height: height)
        guard let raster = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                                     bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                     bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
        else { throw OcrError.unreadablePage }
        raster.setFillColor(CGColor(gray: 1, alpha: 1))
        raster.fill(frame)
        // The PDF transform centers a smaller page in a larger rectangle.
        // Scale the raster explicitly so Vision's coordinates span the crop box.
        raster.scaleBy(x: CGFloat(width) / points.width, y: CGFloat(height) / points.height)
        let pageFrame = CGRect(origin: .zero, size: points)
        raster.concatenate(page.getDrawingTransform(.cropBox, rect: pageFrame, rotate: 0, preserveAspectRatio: true))
        raster.drawPDFPage(page)
        guard let image = raster.makeImage() else { throw OcrError.unreadablePage }
        return image
    }
}

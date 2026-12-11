import AppKit
import Darwin
import PDFKit
import WebKit

final class PDFMatchOverlay: NSView {
    weak var pdfView: PDFView?
    var page: PDFPage?
    var rectangles: [NSRect] = []

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func draw(_ dirtyRect: NSRect) {
        guard let pdfView, let page else { return }
        NSColor(calibratedRed: 1, green: 0.86, blue: 0.12, alpha: 0.43).setFill()
        for rect in rectangles {
            let frame = convert(pdfView.convert(rect, from: page), from: pdfView)
            if frame.intersects(dirtyRect) { frame.intersection(bounds).fill() }
        }
    }

    func display(_ rectangles: [NSRect], on page: PDFPage?) {
        self.rectangles = rectangles
        self.page = page
        needsDisplay = true
    }
}

final class NativePDFPreview {
    private struct Match: Decodable {
        let path: String
        let bounds: [[Double]]
        let revision: String
        let sourcePath: String
        let sourceRevision: String
    }

    private struct Failure: Decodable {
        let error: String
    }

    private let pdfView = PDFView()
    private let highlight = PDFMatchOverlay()
    private weak var browser: WKWebView?
    private weak var host: NSView?
    private let serverURL: URL
    private var task: URLSessionDataTask?
    private var requestID: Int?
    private var documentPath: String?
    private var documentRevision: String?
    private var ready = false
    private var placement: [Double]?
    private var selectionObserver: NSObjectProtocol?
    private var scaleObserver: NSObjectProtocol?
    private var scrollObserver: NSObjectProtocol?
    private var keyMonitor: Any?

    init(browser: WKWebView, host: NSView, serverURL: URL) {
        self.browser = browser
        self.host = host
        self.serverURL = serverURL
        pdfView.displayMode = .singlePageContinuous
        pdfView.displayDirection = .vertical
        pdfView.displayBox = .cropBox
        pdfView.autoScales = true
        pdfView.backgroundColor = .windowBackgroundColor
        pdfView.isHidden = true
        pdfView.setAccessibilityLabel("PDF preview")
        host.addSubview(pdfView, positioned: .above, relativeTo: browser)
        highlight.pdfView = pdfView
        highlight.isHidden = true
        host.addSubview(highlight, positioned: .above, relativeTo: pdfView)
        scaleObserver = NotificationCenter.default.addObserver(
            forName: .PDFViewScaleChanged, object: pdfView, queue: .main
        ) { [weak self] _ in
            self?.highlight.needsDisplay = true
        }
        selectionObserver = NotificationCenter.default.addObserver(
            forName: .PDFViewSelectionChanged, object: pdfView, queue: .main
        ) { [weak self] _ in
            guard let self, self.ready, let id = self.requestID else { return }
            self.call("window.corpusPdfSelection(id, text)", [
                "id": id, "text": self.pdfView.currentSelection?.string ?? ""
            ])
        }
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self, !self.pdfView.isHidden, self.pdfHasFocus, let id = self.requestID else { return event }
            let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
            if (event.keyCode == 36 || event.keyCode == 76) && modifiers.isEmpty {
                self.call("window.corpusPdfNext(id)", ["id": id])
                return nil
            }
            if event.charactersIgnoringModifiers?.lowercased() == "k" && modifiers == .command {
                self.restoreWebFocus()
                self.call("window.corpusPdfSearch()", [:])
                return nil
            }
            return event
        }
    }

    deinit {
        task?.cancel()
        for observer in [selectionObserver, scaleObserver, scrollObserver].compactMap({ $0 }) {
            NotificationCenter.default.removeObserver(observer)
        }
        if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
    }

    func receive(_ body: Any) {
        guard let message = body as? [String: Any], let action = message["action"] as? String else { return }
        if action == "clear" {
            clear()
            return
        }
        guard let id = message["id"] as? Int else { return }
        if action == "frame" && id == requestID {
            placement = message["frame"] as? [Double]
            layout(preservingReadingPosition: true)
        } else if action == "show",
                  let path = message["path"] as? String,
                  let page = message["page"] as? Int, page > 0,
                  let offset = message["start"] as? Int, offset >= 0,
                  let text = message["text"] as? String, !text.isEmpty,
                  let fingerprint = message["fingerprint"] as? String {
            placement = message["frame"] as? [Double]
            show(id: id, path: path, page: page, offset: offset, text: text, fingerprint: fingerprint)
        }
    }

    private var pdfHasFocus: Bool {
        guard let responder = pdfView.window?.firstResponder as? NSView else { return false }
        return responder === pdfView || responder.isDescendant(of: pdfView)
    }

    private func restoreWebFocus() {
        if pdfHasFocus, let browser { browser.window?.makeFirstResponder(browser) }
    }

    private func layout(preservingReadingPosition: Bool = false) {
        guard ready, let browser, let host, let frame = placement, frame.count == 6,
              frame.allSatisfy(\.isFinite), frame[4] > 0, frame[5] > 0 else {
            restoreWebFocus()
            pdfView.isHidden = true
            highlight.isHidden = true
            return
        }
        let scaleX = browser.bounds.width / frame[4]
        let scaleY = browser.bounds.height / frame[5]
        let x = frame[0] * scaleX
        let width = frame[2] * scaleX
        let height = frame[3] * scaleY
        let y = browser.isFlipped ? frame[1] * scaleY : browser.bounds.height - frame[1] * scaleY - height
        let bounds = NSRect(x: x, y: y, width: width, height: height).intersection(browser.bounds)
        guard !bounds.isEmpty else {
            restoreWebFocus()
            pdfView.isHidden = true
            highlight.isHidden = true
            return
        }
        let placement = browser.convert(bounds, to: host)
        // Opening and closing a lookup changes the viewport height. PDFKit can
        // snap back to its last explicit destination when the frame expands.
        let adjustsHeight = abs(placement.width - pdfView.frame.width) < 0.5
            && abs(placement.height - pdfView.frame.height) >= 0.5
        let scroll = preservingReadingPosition && adjustsHeight && !pdfView.isHidden
            ? pdfView.documentView?.enclosingScrollView : nil
        let origin = scroll?.contentView.bounds.origin
        pdfView.frame = placement
        if let scroll, let origin {
            pdfView.layoutSubtreeIfNeeded()
            scroll.contentView.scroll(to: origin)
            scroll.reflectScrolledClipView(scroll.contentView)
        }
        highlight.frame = placement
        pdfView.isHidden = false
        highlight.isHidden = false
        highlight.needsDisplay = true
    }

    private func show(id: Int, path: String, page: Int, offset: Int, text: String, fingerprint: String) {
        task?.cancel()
        requestID = id
        if path != documentPath {
            ready = false
            layout()
        }
        let endpoint = serverURL.appendingPathComponent("api").appendingPathComponent("pdf-hit")
        guard var url = URLComponents(url: endpoint, resolvingAgainstBaseURL: false) else { return }
        url.queryItems = [
            URLQueryItem(name: "path", value: path),
            URLQueryItem(name: "page", value: String(page)),
            URLQueryItem(name: "start", value: String(offset)),
            URLQueryItem(name: "text", value: text),
            URLQueryItem(name: "fingerprint", value: fingerprint),
        ]
        // Axum decodes form-style queries, where a bare plus means a space.
        url.percentEncodedQuery = url.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        guard let requestURL = url.url else { return }
        task = URLSession.shared.dataTask(with: requestURL) { [weak self] data, response, _ in
            let match: Match? = if let data, (response as? HTTPURLResponse)?.statusCode == 200 {
                try? JSONDecoder().decode(Match.self, from: data)
            } else {
                nil
            }
            DispatchQueue.main.async {
                guard let self, self.requestID == id else { return }
                if let match, self.apply(match, page: page, offset: offset, text: text, id: id) { return }
                self.ready = false
                self.highlight.display([], on: nil)
                self.layout()
                let message = data.flatMap { try? JSONDecoder().decode(Failure.self, from: $0) }?.error
                    ?? "The PDF could not be opened."
                self.call("window.corpusPdfFailed(id, message)", ["id": id, "message": message])
            }
        }
        task?.resume()
    }

    private func apply(_ match: Match, page number: Int, offset: Int, text: String, id: Int) -> Bool {
        highlight.display([], on: nil)
        guard nativeFileRevision(match.path) == match.revision,
              nativeFileRevision(match.sourcePath) == match.sourceRevision else { return false }
        let isNewDocument = documentPath != match.path || documentRevision != match.revision || pdfView.document == nil
        if isNewDocument {
            guard let document = PDFDocument(url: URL(fileURLWithPath: match.path)),
                  !document.isLocked else { return false }
            ready = true
            layout()
            pdfView.document = document
            documentPath = match.path
            documentRevision = match.revision
            pdfView.layoutDocumentView()
            observeScroll()
        }
        guard let document = pdfView.document, let page = document.page(at: number - 1) else { return false }
        ready = true
        layout()
        pdfView.clearSelection()
        if isNewDocument { pdfView.go(to: page) }
        let crop = page.pageRef?.getBoxRect(.cropBox) ?? page.bounds(for: .cropBox)
        var bounds = match.bounds.compactMap { coordinates -> NSRect? in
            guard coordinates.count == 4, coordinates.allSatisfy(\.isFinite) else { return nil }
            let rect = NSRect(x: coordinates[0], y: coordinates[1],
                              width: coordinates[2], height: coordinates[3]).intersection(crop)
            return rect.isEmpty ? nil : rect
        }
        if bounds.isEmpty, let selection = fallbackSelection(on: page, offset: offset, text: text) {
            bounds = selection.selectionsByLine().map { $0.bounds(for: page) }.filter { !$0.isEmpty }
        }
        highlight.display(bounds, on: page)
        let first = bounds.first?.insetBy(dx: -4, dy: -12).intersection(crop)
        DispatchQueue.main.async { [weak self] in
            guard let self, self.requestID == id else { return }
            if let first { self.pdfView.go(to: first, on: page) }
            else { self.pdfView.go(to: page) }
            self.pdfView.documentView?.needsDisplay = true
            self.highlight.needsDisplay = true
            self.call("window.corpusPdfOpened(id, page, count, highlighted)", [
                "id": id, "page": number, "count": document.pageCount, "highlighted": !bounds.isEmpty
            ])
        }
        return true
    }

    private func fallbackSelection(on page: PDFPage, offset: Int, text: String) -> PDFSelection? {
        guard let source = page.string,
              let start = source.utf8.index(source.utf8.startIndex, offsetBy: offset, limitedBy: source.utf8.endIndex),
              let index = String.Index(start, within: source), source[index...].hasPrefix(text) else { return nil }
        return page.selection(for: NSRange(location: source[..<index].utf16.count, length: text.utf16.count))
    }

    private func observeScroll() {
        if let scrollObserver { NotificationCenter.default.removeObserver(scrollObserver) }
        guard let clip = pdfView.documentView?.enclosingScrollView?.contentView else { return }
        clip.postsBoundsChangedNotifications = true
        scrollObserver = NotificationCenter.default.addObserver(
            forName: NSView.boundsDidChangeNotification, object: clip, queue: .main
        ) { [weak self] _ in
            self?.highlight.needsDisplay = true
        }
    }

    private func clear() {
        task?.cancel()
        requestID = nil
        ready = false
        layout()
        highlight.display([], on: nil)
        pdfView.document = nil
        documentPath = nil
        documentRevision = nil
    }

    private func call(_ code: String, _ arguments: [String: Any]) {
        browser?.callAsyncJavaScript(code, arguments: arguments, in: nil, in: .page, completionHandler: nil)
    }
}

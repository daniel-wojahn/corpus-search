import AppKit
import Darwin
import WebKit

func nativeFileRevision(_ path: String) -> String? {
    var file = stat()
    guard path.withCString({ Darwin.lstat($0, &file) }) == 0 else { return nil }
    return "\(UInt64(bitPattern: Int64(file.st_dev))):\(file.st_ino):\(file.st_size):\(file.st_mtimespec.tv_sec):\(file.st_mtimespec.tv_nsec):\(file.st_ctimespec.tv_sec):\(file.st_ctimespec.tv_nsec)"
}

final class NativeWordPreview {
    private struct Source: Decodable, Equatable {
        let path: String
        let revision: String
    }

    private weak var browser: WKWebView?
    private weak var host: NSView?
    private let serverURL: URL
    private let scroll = NSScrollView()
    private let text = NSTextView()
    private var task: URLSessionDataTask?
    private var request: Int?
    private var source: Source?
    private var placement: [Double]?
    private var highlight: NSRange?
    private var selectionObserver: NSObjectProtocol?
    private var keyMonitor: Any?

    init(browser: WKWebView, host: NSView, serverURL: URL) {
        self.browser = browser
        self.host = host
        self.serverURL = serverURL
        text.isEditable = false
        text.isSelectable = true
        text.isVerticallyResizable = true
        text.autoresizingMask = [.width]
        text.textContainer?.widthTracksTextView = true
        text.textContainerInset = NSSize(width: 20, height: 18)
        text.setAccessibilityLabel("Word document preview")
        scroll.documentView = text
        scroll.hasVerticalScroller = true
        scroll.isHidden = true
        host.addSubview(scroll, positioned: .above, relativeTo: browser)
        selectionObserver = NotificationCenter.default.addObserver(
            forName: NSTextView.didChangeSelectionNotification, object: text, queue: .main
        ) { [weak self] _ in
            guard let self, let id = self.request else { return }
            let selected = self.text.selectedRange()
            let string = self.text.string as NSString
            let value = selected.length > 0 && NSMaxRange(selected) <= string.length ? string.substring(with: selected) : ""
            self.call("window.corpusPdfSelection(id, text)", ["id": id, "text": value])
        }
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self, !self.scroll.isHidden, self.hasFocus, let id = self.request else { return event }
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
        if let selectionObserver { NotificationCenter.default.removeObserver(selectionObserver) }
        if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
    }

    func receive(_ body: Any) {
        guard let message = body as? [String: Any], let action = message["action"] as? String else { return }
        if action == "clear" {
            task?.cancel()
            request = nil
            source = nil
            text.textStorage?.setAttributedString(NSAttributedString())
            highlight = nil
            layout()
            return
        }
        guard let id = message["id"] as? Int else { return }
        if action == "frame" && id == request {
            placement = message["frame"] as? [Double]
            layout()
        } else if action == "show", let path = message["path"] as? String,
                  let match = message["text"] as? String, !match.isEmpty,
                  let occurrence = message["occurrence"] as? Int, occurrence >= 0 {
            placement = message["frame"] as? [Double]
            show(id: id, path: path, match: match, occurrence: occurrence)
        }
    }

    private func show(id: Int, path: String, match: String, occurrence: Int) {
        task?.cancel()
        request = id
        if source?.path != path { source = nil }
        layout()
        var endpoint = URLComponents(url: serverURL.appendingPathComponent("api/word-source"), resolvingAgainstBaseURL: false)!
        endpoint.queryItems = [URLQueryItem(name: "path", value: path)]
        guard let url = endpoint.url else { return }
        task = URLSession.shared.dataTask(with: url) { [weak self] data, response, _ in
            let verified = (response as? HTTPURLResponse)?.statusCode == 200
                ? data.flatMap { try? JSONDecoder().decode(Source.self, from: $0) } : nil
            DispatchQueue.main.async {
                guard let self, self.request == id else { return }
                guard let verified, nativeFileRevision(verified.path) == verified.revision else {
                    self.fail(id)
                    return
                }
                if self.source == verified {
                    self.showMatch(match, occurrence: occurrence, id: id)
                    return
                }
                DispatchQueue.global(qos: .userInitiated).async {
                    let bytes = try? Data(contentsOf: URL(fileURLWithPath: verified.path))
                    DispatchQueue.main.async {
                        guard self.request == id else { return }
                        let type: NSAttributedString.DocumentType = verified.path.lowercased().hasSuffix(".docx") ? .officeOpenXML : .docFormat
                        guard let bytes, nativeFileRevision(verified.path) == verified.revision,
                              let imported = try? NSAttributedString(data: bytes, options: [.documentType: type], documentAttributes: nil) else {
                            self.fail(id)
                            return
                        }
                        self.highlight = nil
                        self.text.textStorage?.setAttributedString(imported)
                        self.source = verified
                        self.scroll.contentView.scroll(to: .zero)
                        self.layout()
                        self.showMatch(match, occurrence: occurrence, id: id)
                    }
                }
            }
        }
        task?.resume()
    }

    private func showMatch(_ match: String, occurrence: Int, id: Int) {
        if let highlight { text.layoutManager?.removeTemporaryAttribute(.backgroundColor, forCharacterRange: highlight) }
        highlight = nil
        let words = match.components(separatedBy: .whitespacesAndNewlines).filter { !$0.isEmpty }
        let pattern = words.map { NSRegularExpression.escapedPattern(for: $0) }.joined(separator: "\\s+")
        if !pattern.isEmpty, let expression = try? NSRegularExpression(pattern: pattern) {
            var left = occurrence
            let input = text.string
            expression.enumerateMatches(in: input, range: NSRange(input.startIndex..., in: input)) { result, _, stop in
                guard let result else { return }
                if left == 0 {
                    self.highlight = result.range
                    stop.pointee = true
                }
                left -= 1
            }
        }
        if let highlight {
            text.layoutManager?.addTemporaryAttribute(.backgroundColor, value: NSColor.systemYellow.withAlphaComponent(0.55), forCharacterRange: highlight)
            text.scrollRangeToVisible(highlight)
        }
        call("window.corpusPdfOpened(id, null, null, highlighted)", ["id": id, "highlighted": highlight != nil])
    }

    private var hasFocus: Bool {
        guard let view = scroll.window?.firstResponder as? NSView else { return false }
        return view === scroll || view.isDescendant(of: scroll)
    }

    private func restoreWebFocus() {
        if hasFocus, let browser { browser.window?.makeFirstResponder(browser) }
    }

    private func layout() {
        guard source != nil, let browser, let host, let frame = placement, frame.count == 6,
              frame.allSatisfy(\.isFinite), frame[4] > 0, frame[5] > 0 else {
            restoreWebFocus()
            scroll.isHidden = true
            return
        }
        let x = browser.bounds.width / frame[4]
        let y = browser.bounds.height / frame[5]
        let rect = NSRect(x: frame[0] * x, y: browser.bounds.height - (frame[1] + frame[3]) * y,
                          width: frame[2] * x, height: frame[3] * y)
        scroll.frame = browser.convert(rect, to: host)
        scroll.isHidden = false
    }

    private func fail(_ id: Int) {
        source = nil
        layout()
        call("window.corpusPdfFailed(id, message)", ["id": id, "message": "Word preview is unavailable. Use Passages or Open original."])
    }

    private func call(_ script: String, _ arguments: [String: Any]) {
        browser?.callAsyncJavaScript(script, arguments: arguments, in: nil, in: .page, completionHandler: nil)
    }
}

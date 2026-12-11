import AppKit
import Darwin
import WebKit

final class Launcher: NSObject, NSApplicationDelegate, WKScriptMessageHandler, WKNavigationDelegate {
    private var window: NSWindow?
    private var web: WKWebView?
    private var server: Process?
    private var pdfPreview: NativePDFPreview?
    private var wordPreview: NativeWordPreview?
    private var startURL: URL?
    private let smoke = ProcessInfo.processInfo.arguments.contains("--smoke")

    func applicationDidFinishLaunching(_ notification: Notification) {
        do {
            let resource = Bundle.main.resourceURL!
            let process = Process()
            process.executableURL = resource.appendingPathComponent("corpus-search")
            var environment = ProcessInfo.processInfo.environment
            environment["CORPUS_JAVA"] = resource.appendingPathComponent("runtime/bin/java").path
            environment["CORPUS_BRIDGE"] = resource.appendingPathComponent("bridge/tibetan-document-search-0.1.0.jar").path
            environment["CORPUS_OCR_TOOL"] = resource.appendingPathComponent("corpus-ocr").path
            environment["CORPUS_BUNDLED_MODAL"] = resource.appendingPathComponent("modal").path
            environment["CORPUS_OCR_SCRIPT"] = resource.appendingPathComponent("yigdzin.py").path
            process.environment = environment
            let pipe = Pipe()
            process.standardOutput = pipe
            try process.run()
            server = process
            let address = String(decoding: pipe.fileHandleForReading.availableData, as: UTF8.self)
                .trimmingCharacters(in: .whitespacesAndNewlines)
            guard let url = URL(string: address), url.scheme == "http", url.host == "127.0.0.1" else {
                throw NSError(domain: "Corpus Search", code: 1,
                              userInfo: [NSLocalizedDescriptionKey: "The local search process could not start."])
            }
            startURL = url
            showWindow(url)
        } catch {
            if smoke { exit(1) }
            let alert = NSAlert(error: error)
            alert.runModal()
            NSApp.terminate(nil)
        }
    }

    private func showWindow(_ url: URL) {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.userContentController.add(self, name: "pickFolder")
        config.userContentController.add(self, name: "openModalSignIn")
        config.userContentController.add(self, name: "openSource")
        config.userContentController.add(self, name: "openLookup")
        config.userContentController.add(self, name: "pdfPreview")
        config.userContentController.add(self, name: "wordPreview")
        config.userContentController.add(self, name: "revealCompanion")
        config.userContentController.add(self, name: "editCompanion")
        let view = WKWebView(frame: .zero, configuration: config)
        view.navigationDelegate = self
        let frame = NSRect(x: 0, y: 0, width: 1160, height: 750)
        let window = NSWindow(contentRect: frame, styleMask: [.titled, .closable, .miniaturizable, .resizable],
                              backing: .buffered, defer: false)
        window.title = "Corpus Search"
        window.minSize = NSSize(width: 720, height: 490)
        let content = NSView(frame: NSRect(origin: .zero, size: frame.size))
        view.frame = content.bounds
        view.autoresizingMask = [.width, .height]
        content.addSubview(view)
        window.contentView = content
        pdfPreview = NativePDFPreview(browser: view, host: content, serverURL: url)
        wordPreview = NativeWordPreview(browser: view, host: content, serverURL: url)
        window.center()
        window.makeKeyAndOrderFront(nil)
        self.window = window
        web = view
        view.load(URLRequest(url: url))
        NSApp.activate(ignoringOtherApps: true)
        if smoke {
            DispatchQueue.main.asyncAfter(deadline: .now() + 12) { self.finishSmoke(1) }
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor navigation: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = navigation.request.url, let start = startURL,
              url.scheme == start.scheme, url.host == start.host, url.port == start.port,
              url.path.hasPrefix(start.path) else {
            decisionHandler(.cancel)
            return
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard smoke else { return }
        webView.evaluateJavaScript("document.title === 'Corpus Search' && typeof window.corpusFolderChosen === 'function'") { result, error in
            self.finishSmoke(error == nil && (result as? Bool == true) ? 0 : 1)
        }
    }

    private func finishSmoke(_ status: Int32) {
        if let server, server.isRunning { server.terminate() }
        exit(status)
    }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.frameInfo.isMainFrame, let window, let web else { return }
        if ["pdfPreview", "wordPreview", "revealCompanion", "editCompanion"].contains(message.name) {
            guard let startURL, let url = message.frameInfo.request.url,
                  url.scheme == startURL.scheme, url.host == startURL.host,
                  url.port == startURL.port, url.path == startURL.path else { return }
            switch message.name {
            case "pdfPreview": pdfPreview?.receive(message.body)
            case "wordPreview": wordPreview?.receive(message.body)
            default:
                if let path = message.body as? String, path.hasPrefix("/"),
                   URL(fileURLWithPath: path).pathExtension.lowercased() == "txt" {
                    let file = URL(fileURLWithPath: path)
                    if message.name == "editCompanion" {
                        NSWorkspace.shared.open(file)
                    } else {
                        NSWorkspace.shared.activateFileViewerSelecting([file])
                    }
                }
            }
        } else if message.name == "pickFolder" {
            let panel = NSOpenPanel()
            panel.canChooseFiles = false
            panel.canChooseDirectories = true
            panel.allowsMultipleSelection = false
            panel.message = "Choose a folder for Corpus Search."
            panel.beginSheetModal(for: window) { answer in
                guard answer == .OK, let url = panel.url else { return }
                web.callAsyncJavaScript("window.corpusFolderChosen(path)", arguments: ["path": url.path],
                                        in: nil, in: .page, completionHandler: nil)
            }
        } else if message.name == "openModalSignIn", let text = message.body as? String,
                  let components = URLComponents(string: text), components.scheme == "https",
                  components.host == "modal.com", components.user == nil,
                  components.password == nil, components.port == nil,
                  let url = components.url {
            NSWorkspace.shared.open(url)
        } else if message.name == "openSource", let path = message.body as? String {
            NSWorkspace.shared.open(URL(fileURLWithPath: path))
        } else if message.name == "openLookup", let text = message.body as? String, let url = lookupURL(text) {
            NSWorkspace.shared.open(url)
        }
    }

    private func lookupURL(_ text: String) -> URL? {
        guard let components = URLComponents(string: text), components.scheme == "https",
              components.user == nil, components.password == nil, components.port == nil,
              let url = components.url else { return nil }
        guard components.host == "library.bdrc.io" else { return nil }
        if components.path == "/osearch/search",
           components.queryItems?.contains(URLQueryItem(name: "etext_search[0]", value: "true")) == true {
            return url
        }
        if components.path.range(of: "^/show/bdr:IE[A-Za-z0-9_]+$", options: .regularExpression) != nil {
            return url
        }
        if components.path == "/scripts/embed-iframe.html",
           components.queryItems?.contains(where: {
               $0.name == "work" && $0.value?.range(of: "^bdr:MW[A-Za-z0-9_]+$", options: .regularExpression) != nil
           }) == true {
            return url
        }
        return nil
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    func applicationWillTerminate(_ notification: Notification) {
        if let server, server.isRunning { server.terminate() }
    }
}

@main
enum CorpusSearchApp {
    static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let launcher = Launcher()
        app.delegate = launcher
        let mainMenu = NSMenu()
        let appItem = NSMenuItem()
        mainMenu.addItem(appItem)
        let appMenu = NSMenu()
        appItem.submenu = appMenu
        appMenu.addItem(withTitle: "Quit Corpus Search", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let editItem = NSMenuItem(title: "Edit", action: nil, keyEquivalent: "")
        mainMenu.addItem(editItem)
        let editMenu = NSMenu(title: "Edit")
        editItem.submenu = editMenu
        for (title, action, key) in [("Cut", "cut:", "x"), ("Copy", "copy:", "c"), ("Paste", "paste:", "v"), ("Select All", "selectAll:", "a")] {
            editMenu.addItem(withTitle: title, action: Selector(action), keyEquivalent: key)
        }
        app.mainMenu = mainMenu
        app.run()
    }
}

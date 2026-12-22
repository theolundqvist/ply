import SwiftUI
import WebKit

enum PreviewLink {
    // The tunnel listens on 127.0.0.1, whichever loopback name the server used.
    static func target(_ url: URL) -> URL? {
        guard ["http", "https"].contains(url.scheme?.lowercased() ?? ""), url.user == nil,
              var parts = URLComponents(url: url, resolvingAgainstBaseURL: true) else { return nil }
        switch url.host()?.lowercased() {
        case "localhost", "127.0.0.1": return url
        case "::1", "[::1]", "0.0.0.0":
            parts.host = "localhost"
            return parts.url
        default: return nil
        }
    }

    static func port(_ url: URL) -> Int { url.port ?? (url.scheme?.lowercased() == "https" ? 443 : 80) }
}

struct PreviewView: View {
    let url: URL
    let server: Server
    @Environment(\.scenePhase) private var phase
    @Environment(\.openURL) private var openURL
    @State private var tunnel: PreviewTunnel?
    @State private var page = WebPage()
    @State private var attempt = 0
    @State private var loaded: Int?
    @State private var error: String?

    var body: some View {
        ZStack {
            WebPreview(page: page)
            if let error {
                ContentUnavailableView {
                    Label("Can’t open preview", systemImage: "network.slash")
                } description: { Text(error) } actions: {
                    Button("Try again") { attempt += 1 }
                }
                .background(Color.black)
            } else if page.view.url == nil && tunnel == nil {
                ProgressView()
            }
        }
        .navigationTitle("localhost:\(String(PreviewLink.port(url)))")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            Button("Reload", systemImage: "arrow.clockwise") { attempt += 1 }
        }
        .task(id: Load(attempt: attempt, visible: phase != .background)) {
            close()
            if phase != .background { await open() }
        }
        .onDisappear {
            close()
            page.external = { _ in }
            page.failed = { _ in }
        }
    }

    private struct Load: Equatable {
        let attempt: Int
        let visible: Bool
    }

    private func close() {
        tunnel?.close()
        tunnel = nil
    }

    private func open() async {
        error = nil
        page.external = { openURL($0) }
        page.failed = { error = $0 }
        page.port = PreviewLink.port(url)
        do {
            let opened = try await PreviewTunnel.open(server, port: page.port)
            guard !Task.isCancelled else { return opened.close() }
            tunnel = opened
            if page.view.url == nil { page.view.load(URLRequest(url: url)) }
            else if loaded != attempt { page.view.reload() }
            loaded = attempt
        } catch is CancellationError {
        } catch { self.error = error.localizedDescription }
    }
}

@MainActor
private final class WebPage: NSObject, WKNavigationDelegate, WKUIDelegate {
    var port = 0
    var external: (URL) -> Void = { _ in }
    var failed: (String) -> Void = { _ in }
    lazy var view: WKWebView = {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.allowsInlineMediaPlayback = true
        let view = WKWebView(frame: .zero, configuration: config)
        view.navigationDelegate = self
        view.uiDelegate = self
        view.isInspectable = true
        return view
    }()

    private func belongs(_ url: URL) -> Bool {
        guard ["http", "https"].contains(url.scheme?.lowercased() ?? "") else { return url.scheme != nil && url.scheme != "mailto" }
        return PreviewLink.target(url).map(PreviewLink.port) == port
    }

    func webView(_ view: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        guard let url = action.request.url, action.targetFrame?.isMainFrame != false, !belongs(url) else { return .allow }
        external(url)
        return .cancel
    }

    func webView(_ view: WKWebView, createWebViewWith config: WKWebViewConfiguration, for action: WKNavigationAction,
                 windowFeatures: WKWindowFeatures) -> WKWebView? {
        if action.request.url != nil { view.load(action.request) }
        return nil
    }

    func webView(_ view: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        let error = error as NSError
        // Replaced navigations and links handed to another app are not failures.
        if error.code == NSURLErrorCancelled || error.domain == "WebKitErrorDomain" { return }
        failed(error.localizedDescription)
    }
}

private struct WebPreview: UIViewRepresentable {
    let page: WebPage
    func makeUIView(context: Context) -> WKWebView { page.view }
    func updateUIView(_ view: WKWebView, context: Context) {}
}

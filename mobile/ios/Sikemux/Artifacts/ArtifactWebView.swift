import SwiftUI
import UIKit
import WebKit

struct ArtifactWebView: UIViewRepresentable {
    let core: String
    let pageId: String
    let html: String
    let shownAt: Int
    let lazyAssets: Bool
    let onFinish: @MainActor () -> Void
    let onFail: @MainActor (String) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            core: core,
            pageId: pageId,
            html: html,
            shownAt: shownAt,
            onFinish: onFinish,
            onFail: onFail
        )
    }

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.allowsInlineMediaPlayback = true
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        config.setURLSchemeHandler(context.coordinator.schemeHandler, forURLScheme: ArtifactSchemeHandler.scheme)

        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.uiDelegate = context.coordinator
        webView.isOpaque = true
        webView.backgroundColor = .white
        webView.scrollView.backgroundColor = .white
        webView.underPageBackgroundColor = .white
        webView.scrollView.contentInsetAdjustmentBehavior = .automatic
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {
        context.coordinator.onFinish = onFinish
        context.coordinator.onFail = onFail
        context.coordinator.schemeHandler.update(core: core, pageId: pageId, html: html, shownAt: shownAt)

        let loadKey = "\(pageId)|\(shownAt)|\(lazyAssets)|\(html.hashValue)"
        if context.coordinator.lastLoadedKey != loadKey || context.coordinator.lastLoadedHTML != html {
            context.coordinator.lastLoadedKey = loadKey
            context.coordinator.lastLoadedHTML = html
            if lazyAssets {
                webView.load(URLRequest(url: ArtifactSchemeHandler.documentURL(pageId: pageId)))
            } else {
                webView.loadHTMLString(html, baseURL: nil)
            }
        }
    }

    static func dismantleUIView(_ webView: WKWebView, coordinator: Coordinator) {
        coordinator.schemeHandler.cancelAll()
        webView.stopLoading()
    }

    @MainActor
    final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
        let schemeHandler: ArtifactSchemeHandler
        var onFinish: @MainActor () -> Void
        var onFail: @MainActor (String) -> Void
        var lastLoadedHTML: String?
        var lastLoadedKey: String?

        init(
            core: String,
            pageId: String,
            html: String,
            shownAt: Int,
            onFinish: @escaping @MainActor () -> Void,
            onFail: @escaping @MainActor (String) -> Void
        ) {
            self.schemeHandler = ArtifactSchemeHandler(
                core: core, pageId: pageId, html: html, shownAt: shownAt)
            self.onFinish = onFinish
            self.onFail = onFail
        }

        private static let mobileLayoutScript = """
            (() => {
              if (!document.body) return;
              const id = "__sikemuxMobile";
              if (!document.getElementById(id)) {
                const style = document.createElement("style");
                style.id = id;
                style.textContent =
                  ".__sikemuxTableWrap { width: 100%; overflow-x: auto; -webkit-overflow-scrolling: touch; }" +
                  "table.__sikemuxWideTable { width: max-content !important; min-width: 100%; max-width: none !important; table-layout: auto !important; }" +
                  "table.__sikemuxWideTable th, table.__sikemuxWideTable td { min-width: 112px; max-width: 240px; white-space: normal; overflow-wrap: break-word; }";
                (document.head || document.documentElement).appendChild(style);
              }
              const viewport = document.documentElement.clientWidth || window.innerWidth || 0;
              if (viewport > 600) return;
              for (const table of document.querySelectorAll("table")) {
                if (table.closest(".__sikemuxTableWrap")) continue;
                let cols = 0;
                for (const row of table.rows) {
                  let count = 0;
                  for (const cell of row.cells) count += Math.max(1, cell.colSpan || 1);
                  if (count > cols) cols = count;
                }
                const overflows = table.scrollWidth > viewport;
                if (cols < 3 && !overflows) continue;
                const parentStyle = table.parentElement ? getComputedStyle(table.parentElement) : null;
                const parentScrolls = parentStyle && (parentStyle.overflowX === "auto" || parentStyle.overflowX === "scroll");
                if (cols >= 3) table.classList.add("__sikemuxWideTable");
                if (!parentScrolls && table.parentNode) {
                  const wrap = document.createElement("div");
                  wrap.className = "__sikemuxTableWrap";
                  table.parentNode.insertBefore(wrap, table);
                  wrap.appendChild(table);
                }
              }
            })();
            """

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            webView.evaluateJavaScript(Self.mobileLayoutScript, completionHandler: nil)
            onFinish()
        }

        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
            guard (error as NSError).code != NSURLErrorCancelled else { return }
            onFail(error.localizedDescription)
        }

        func webView(
            _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error
        ) {
            guard (error as NSError).code != NSURLErrorCancelled else { return }
            onFail(error.localizedDescription)
        }

        func webView(
            _ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction,
            decisionHandler: @escaping @MainActor @Sendable (WKNavigationActionPolicy) -> Void
        ) {
            let url = navigationAction.request.url
            if navigationAction.navigationType == .linkActivated {
                if let url,
                    url.scheme == "about" || url.scheme == ArtifactSchemeHandler.scheme,
                    url.fragment != nil
                {
                    decisionHandler(.allow)
                    return
                }
                if let url, Self.isSafeExternal(url) {
                    UIApplication.shared.open(url)
                }
                decisionHandler(.cancel)
                return
            }

            if let url {
                let scheme = url.scheme?.lowercased()
                if scheme == "about" || scheme == "data" || scheme == "blob"
                    || scheme == ArtifactSchemeHandler.scheme
                {
                    decisionHandler(.allow)
                    return
                }
                if navigationAction.targetFrame?.isMainFrame == true {
                    decisionHandler(.cancel)
                    return
                }
            }
            decisionHandler(.allow)
        }

        func webView(
            _ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
            for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures
        ) -> WKWebView? {
            if let url = navigationAction.request.url, Self.isSafeExternal(url) {
                UIApplication.shared.open(url)
            }
            return nil
        }

        private static func isSafeExternal(_ url: URL) -> Bool {
            guard let scheme = url.scheme?.lowercased() else { return false }
            return scheme == "https" || scheme == "http" || scheme == "mailto"
        }
    }
}

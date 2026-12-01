import SwiftUI
import UIKit
import WebKit

struct ArtifactWebView: UIViewRepresentable {
    let core: String
    let pageId: String
    let html: String
    let lazyAssets: Bool
    let onFinish: @MainActor () -> Void
    let onFail: @MainActor (String) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(core: core, pageId: pageId, html: html, onFinish: onFinish, onFail: onFail)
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
        context.coordinator.schemeHandler.update(core: core, pageId: pageId, html: html)

        let loadKey = "\(pageId)|\(lazyAssets)|\(html.hashValue)"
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
            onFinish: @escaping @MainActor () -> Void,
            onFail: @escaping @MainActor (String) -> Void
        ) {
            self.schemeHandler = ArtifactSchemeHandler(core: core, pageId: pageId, html: html)
            self.onFinish = onFinish
            self.onFail = onFail
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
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

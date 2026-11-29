import SwiftUI
import UIKit
import WebKit

struct ArtifactWebView: UIViewRepresentable {
    let html: String
    let background: UIColor
    let onFinish: @MainActor () -> Void
    let onFail: @MainActor (String) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(onFinish: onFinish, onFail: onFail)
    }

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.allowsInlineMediaPlayback = true
        config.defaultWebpagePreferences.allowsContentJavaScript = true

        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.uiDelegate = context.coordinator
        webView.isOpaque = false
        webView.backgroundColor = background
        webView.scrollView.backgroundColor = background
        webView.underPageBackgroundColor = background
        webView.scrollView.contentInsetAdjustmentBehavior = .automatic
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {
        context.coordinator.onFinish = onFinish
        context.coordinator.onFail = onFail
        webView.backgroundColor = background
        webView.scrollView.backgroundColor = background
        webView.underPageBackgroundColor = background

        if context.coordinator.lastLoadedHTML != html {
            context.coordinator.lastLoadedHTML = html
            webView.loadHTMLString(html, baseURL: nil)
        }
    }

    @MainActor
    final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
        var onFinish: @MainActor () -> Void
        var onFail: @MainActor (String) -> Void
        var lastLoadedHTML: String?

        init(onFinish: @escaping @MainActor () -> Void, onFail: @escaping @MainActor (String) -> Void) {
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
                if let url, url.scheme == "about", url.fragment != nil {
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
                if scheme == "about" || scheme == "data" || scheme == "blob" {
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

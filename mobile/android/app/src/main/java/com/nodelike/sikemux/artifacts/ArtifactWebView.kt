package com.nodelike.sikemux.artifacts

import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.view.ViewGroup
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView

@Composable
fun ArtifactWebView(
    pageId: String,
    page: ArtifactPage.Ready,
    onLoadAsset: (asset: String, rangeHeader: String?) -> WebResourceResponse,
    onShown: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val shown by rememberUpdatedState(onShown)
    val loadAsset by rememberUpdatedState(onLoadAsset)
    val currentPageId by rememberUpdatedState(pageId)
    AndroidView(
        modifier = modifier,
        factory = { context ->
            sandboxedWebView(
                context = context,
                pageId = { currentPageId },
                onLoadAsset = { asset, range -> loadAsset(asset, range) },
                onShown = { shown() },
            )
        },
        update = { view ->
            val state = (view.tag as? ArtifactWebState) ?: ArtifactWebState().also { view.tag = it }
            val key = Pair(pageId, page.htmlKey)
            if (state.pageKey != key) {
                state.pageKey = key
                val baseUrl = if (page.lazyAssets) "https://$ARTIFACT_HOST/$pageId.html" else "about:blank"
                view.loadDataWithBaseURL(baseUrl, page.html, "text/html", "utf-8", null)
            }
        },
        onRelease = { view ->
            view.stopLoading()
            view.onPause()
            view.webViewClient = WebViewClient()
            (view.parent as? ViewGroup)?.removeView(view)
            view.removeAllViews()
            view.destroy()
        },
    )
}

private class ArtifactWebState(
    var pageKey: Pair<String, Int>? = null,
)

@SuppressLint("SetJavaScriptEnabled")
private fun sandboxedWebView(
    context: Context,
    pageId: () -> String,
    onLoadAsset: (asset: String, rangeHeader: String?) -> WebResourceResponse,
    onShown: () -> Unit,
): WebView =
    WebView(context).apply {
        setBackgroundColor(Color.WHITE)
        settings.javaScriptEnabled = true
        settings.useWideViewPort = true
        settings.loadWithOverviewMode = true
        settings.setSupportZoom(true)
        settings.builtInZoomControls = true
        settings.displayZoomControls = false
        settings.domStorageEnabled = false
        settings.allowFileAccess = false
        settings.allowContentAccess = false
        settings.mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
        settings.javaScriptCanOpenWindowsAutomatically = false
        settings.setSupportMultipleWindows(false)
        webChromeClient = WebChromeClient()
        webViewClient = ArtifactClient(pageId, onLoadAsset, onShown)
    }

private class ArtifactClient(
    private val pageId: () -> String,
    private val onLoadAsset: (asset: String, rangeHeader: String?) -> WebResourceResponse,
    private val onShown: () -> Unit,
) : WebViewClient() {
    override fun shouldInterceptRequest(
        view: WebView,
        request: WebResourceRequest,
    ): WebResourceResponse? {
        val uri = request.url
        if (!uri.scheme.equals("https", ignoreCase = true) || !uri.host.equals(ARTIFACT_HOST, ignoreCase = true)) {
            return null
        }
        val activePageId = pageId()
        val prefix = "/$activePageId/"
        val encodedPath = uri.encodedPath.orEmpty()
        if (!encodedPath.startsWith(prefix)) {
            return ArtifactAssetResponder.emptyResponse(STATUS_NOT_FOUND, "Not Found")
        }
        val asset = encodedPath.removePrefix(prefix)
        val range =
            request.requestHeaders?.entries
                ?.firstOrNull { it.key.equals("Range", ignoreCase = true) }
                ?.value
        return onLoadAsset(asset, range)
    }

    override fun shouldOverrideUrlLoading(
        view: WebView,
        request: WebResourceRequest,
    ): Boolean {
        val uri = request.url
        if (uri.host.equals(ARTIFACT_HOST, ignoreCase = true)) return true
        when (uri.scheme?.lowercase()) {
            in INLINE_SCHEMES -> return false
            in EXTERNAL_SCHEMES -> if (request.hasGesture()) openOutside(view.context, uri)
        }
        return true
    }

    override fun onPageFinished(
        view: WebView,
        url: String?,
    ) {
        applyMobileLayout(view)
        onShown()
    }
}

private fun applyMobileLayout(view: WebView) {
    view.evaluateJavascript(MOBILE_LAYOUT_SCRIPT, null)
}

private val MOBILE_LAYOUT_SCRIPT =
    """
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
    """.trimIndent()

private fun openOutside(
    context: Context,
    uri: Uri,
) {
    try {
        if (uri.scheme.equals("mailto", ignoreCase = true)) {
            context.startActivity(Intent(Intent.ACTION_SENDTO, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        } else {
            CustomTabsIntent.Builder().setShowTitle(true).build().launchUrl(context, uri)
        }
    } catch (_: ActivityNotFoundException) {
        return
    }
}

private const val ARTIFACT_HOST = "sikemux.page"
private const val STATUS_NOT_FOUND = 404
private val INLINE_SCHEMES = setOf("about", "data", "blob")
private val EXTERNAL_SCHEMES = setOf("http", "https", "mailto")

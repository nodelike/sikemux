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
    bottomClearanceDp: Int = 0,
) {
    val shown by rememberUpdatedState(onShown)
    val loadAsset by rememberUpdatedState(onLoadAsset)
    val currentPageId by rememberUpdatedState(pageId)
    val currentClearance by rememberUpdatedState(bottomClearanceDp)
    AndroidView(
        modifier = modifier,
        factory = { context ->
            sandboxedWebView(
                context = context,
                pageId = { currentPageId },
                bottomClearance = { currentClearance },
                onLoadAsset = { asset, range -> loadAsset(asset, range) },
                onShown = { shown() },
            )
        },
        update = { view ->
            val state = (view.tag as? ArtifactWebState) ?: ArtifactWebState().also { view.tag = it }
            val key = Pair(pageId, page.htmlKey)
            if (state.pageKey != key) {
                state.pageKey = key
                state.appliedClearanceDp = -1
                val baseUrl = if (page.lazyAssets) "https://$ARTIFACT_HOST/$pageId.html" else "about:blank"
                view.loadDataWithBaseURL(baseUrl, page.html, "text/html", "utf-8", null)
            } else if (state.appliedClearanceDp != bottomClearanceDp) {
                state.appliedClearanceDp = bottomClearanceDp
                applyFootPadding(view, bottomClearanceDp)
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
    var appliedClearanceDp: Int = -1,
)

@SuppressLint("SetJavaScriptEnabled")
private fun sandboxedWebView(
    context: Context,
    pageId: () -> String,
    bottomClearance: () -> Int,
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
        webViewClient = ArtifactClient(pageId, bottomClearance, onLoadAsset, onShown)
    }

private class ArtifactClient(
    private val pageId: () -> String,
    private val bottomClearance: () -> Int,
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
        val clearance = bottomClearance()
        (view.tag as? ArtifactWebState)?.appliedClearanceDp = clearance
        applyFootPadding(view, clearance)
        onShown()
    }
}

private fun applyFootPadding(
    view: WebView,
    clearanceDp: Int,
) {
    val covered = clearanceDp.coerceAtLeast(0)
    val script =
        """
        ((covered) => {
          if (!document.body) return;
          const id = "__sikemuxFoot";
          let el = document.getElementById(id);
          if (!el) {
            el = document.createElement("style");
            el.id = id;
            (document.head || document.documentElement).appendChild(el);
          }
          el.textContent = "";
          if (covered <= 0) return;
          const own = parseFloat(getComputedStyle(document.body).paddingBottom) || 0;
          el.textContent = "body { padding-bottom: " + (own + covered) + "px !important; }";
        })($covered);
        """.trimIndent()
    view.evaluateJavascript(script, null)
}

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

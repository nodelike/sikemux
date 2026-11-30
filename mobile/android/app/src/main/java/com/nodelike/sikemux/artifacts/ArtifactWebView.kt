package com.nodelike.sikemux.artifacts

import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.view.ViewGroup
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.viewinterop.AndroidView
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
fun ArtifactWebView(
    page: ArtifactPage.Ready,
    onShown: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val ground = SikemuxTheme.palette.ground.toArgb()
    val shown by rememberUpdatedState(onShown)
    AndroidView(
        modifier = modifier,
        factory = { context -> sandboxedWebView(context, ground) { shown() } },
        update = { view ->
            if (view.tag != page.htmlKey) {
                view.tag = page.htmlKey
                view.loadDataWithBaseURL("about:blank", page.html, "text/html", "utf-8", null)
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

@SuppressLint("SetJavaScriptEnabled")
private fun sandboxedWebView(
    context: Context,
    background: Int,
    onShown: () -> Unit,
): WebView =
    WebView(context).apply {
        setBackgroundColor(background)
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = false
        settings.allowFileAccess = false
        settings.allowContentAccess = false
        settings.mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
        settings.javaScriptCanOpenWindowsAutomatically = false
        settings.setSupportMultipleWindows(false)
        webViewClient = ArtifactClient(onShown)
    }

private class ArtifactClient(
    private val onShown: () -> Unit,
) : WebViewClient() {
    override fun shouldOverrideUrlLoading(
        view: WebView,
        request: WebResourceRequest,
    ): Boolean {
        val uri = request.url
        when (uri.scheme?.lowercase()) {
            in INLINE_SCHEMES -> return false
            in EXTERNAL_SCHEMES -> if (request.hasGesture()) openOutside(view.context, uri)
        }
        return true
    }

    override fun onPageFinished(
        view: WebView,
        url: String?,
    ) = onShown()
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

private val INLINE_SCHEMES = setOf("about", "data", "blob")
private val EXTERNAL_SCHEMES = setOf("http", "https", "mailto")

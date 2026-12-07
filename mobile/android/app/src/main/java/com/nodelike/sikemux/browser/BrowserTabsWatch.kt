package com.nodelike.sikemux.browser

import android.graphics.BitmapFactory
import android.util.Base64
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import com.nodelike.sikemux.core.BrowserCloseTabParams
import com.nodelike.sikemux.core.BrowserNewTabParams
import com.nodelike.sikemux.core.BrowserTabSummary
import com.nodelike.sikemux.core.BrowserTabsParams
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.isUnsupportedHostCall
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

@Immutable
data class BrowserTabsState(
    val tabs: List<BrowserTabSummary> = emptyList(),
    val activeTabId: String? = null,
    val listed: Boolean = false,
    val canClose: Boolean = true,
)

@Stable
class BrowserTabsWatch(
    private val hub: Hub,
    private val core: String,
    private val agentId: String,
) {
    private val _state = MutableStateFlow(BrowserTabsState())
    val state: StateFlow<BrowserTabsState> = _state.asStateFlow()

    private var unsupported = false

    suspend fun follow(everyMs: Long = 4_000L) {
        while (!unsupported) {
            refresh()
            delay(everyMs)
        }
    }

    suspend fun refresh() {
        val connection = hub.live(core).connection ?: return
        try {
            val list = connection.call(PhoneCall.BrowserTabs, BrowserTabsParams(agentId = agentId))
            _state.update { it.copy(tabs = list.tabs, activeTabId = list.activeTabId, listed = true) }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (isUnsupportedHostCall(error)) {
                unsupported = true
                _state.update { it.copy(listed = false) }
            }
        }
    }

    suspend fun newTab(): String? {
        val connection = hub.live(core).connection ?: return null
        val opened = connection.call(PhoneCall.BrowserNewTab, BrowserNewTabParams(agentId = agentId, url = null))
        refresh()
        return opened.tabId
    }

    suspend fun close(tabId: String) {
        val connection = hub.live(core).connection ?: return
        _state.update { it.copy(tabs = it.tabs.filterNot { tab -> tab.id == tabId }) }
        try {
            connection.call(PhoneCall.BrowserCloseTab, BrowserCloseTabParams(agentId = agentId, tabId = tabId))
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (isUnsupportedHostCall(error)) _state.update { it.copy(canClose = false) }
        }
        BrowserThumbs.forget(core, tabId)
        refresh()
    }
}

@Composable
fun rememberBrowserTabs(
    hub: Hub,
    core: String,
    agentId: String,
    following: Boolean,
    everyMs: Long = 4_000L,
): BrowserTabsWatch {
    val watch = remember(hub, core, agentId) { BrowserTabsWatch(hub, core, agentId) }
    LaunchedEffect(watch, following) {
        if (following) watch.follow(everyMs)
    }
    return watch
}

object BrowserThumbs {
    private val frames = HashMap<String, ImageBitmap>()
    private val icons = HashMap<String, ImageBitmap>()

    fun keep(
        core: String,
        tabId: String,
        bitmap: ImageBitmap,
    ) {
        frames["$core|$tabId"] = bitmap
    }

    fun frame(
        core: String,
        tabId: String,
    ): ImageBitmap? = frames["$core|$tabId"]

    fun forget(
        core: String,
        tabId: String,
    ) {
        frames.remove("$core|$tabId")
    }

    fun icon(dataUrl: String?): ImageBitmap? {
        val url = dataUrl?.takeIf { it.startsWith("data:") } ?: return null
        icons[url]?.let { return it }
        val encoded = url.substringAfter("base64,", missingDelimiterValue = "").ifEmpty { return null }
        val bytes = runCatching { Base64.decode(encoded, Base64.DEFAULT) }.getOrNull() ?: return null
        val bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap() ?: return null
        icons[url] = bitmap
        return bitmap
    }
}

val BrowserTabSummary.shownTitle: String
    get() = title.ifBlank { domain.ifBlank { "New tab" } }

val BrowserTabSummary.domain: String
    get() =
        runCatching { java.net.URI(url).host.orEmpty() }
            .getOrDefault("")
            .removePrefix("www.")

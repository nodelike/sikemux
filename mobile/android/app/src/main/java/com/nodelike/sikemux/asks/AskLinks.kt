package com.nodelike.sikemux.asks

import androidx.compose.ui.platform.UriHandler
import com.nodelike.sikemux.chat.transcript.ArtifactLink
import com.nodelike.sikemux.haptics.Haptics

/** Opens a link in an ask's words: an artifact in the app, anything else with the phone. */
internal fun openAskLink(
    url: String,
    uriHandler: UriHandler,
    onOpenArtifact: (pageId: String) -> Unit,
) {
    val artifact = ArtifactLink.page(url)
    if (artifact != null) {
        Haptics.tabSwitch()
        onOpenArtifact(artifact)
    } else {
        runCatching { uriHandler.openUri(url) }
    }
}

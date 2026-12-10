package com.nodelike.sikemux.core

import android.graphics.BitmapFactory
import android.util.Base64
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.MobileException

val LocalOrgLogos = staticCompositionLocalOf<OrgLogos?> { null }

/** Org logos by the id the core names them with, fetched once from whichever host has them. */
class OrgLogos(
    private val hub: Hub,
    private val scope: CoroutineScope,
) {
    private val loaded = MutableStateFlow<Map<String, ImageBitmap>>(emptyMap())
    val logos: StateFlow<Map<String, ImageBitmap>> = loaded.asStateFlow()
    private val asked = HashSet<String>()

    fun want(logo: String) {
        synchronized(asked) { if (!asked.add(logo)) return }
        scope.launch(Dispatchers.IO) {
            val image = fetch(logo)
            if (image == null) {
                synchronized(asked) { asked.remove(logo) }
            } else {
                loaded.update { it + (logo to image) }
            }
        }
    }

    private suspend fun fetch(logo: String): ImageBitmap? {
        for ((_, connection) in hub.openConnections()) {
            fetchFrom(connection, logo)?.let { return it }
        }
        return null
    }

    private suspend fun fetchFrom(
        connection: ConnectionInterface,
        logo: String,
    ): ImageBitmap? {
        val picture =
            try {
                connection.call(PhoneCall.OrgLogo, OrgLogoParams(logo))
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: HostCallError) {
                null
            } catch (_: MobileException) {
                null
            } ?: return null
        val bytes = runCatching { Base64.decode(picture.data, Base64.DEFAULT) }.getOrNull() ?: return null
        return BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
    }
}

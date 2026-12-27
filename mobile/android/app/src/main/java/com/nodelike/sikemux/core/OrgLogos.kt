package com.nodelike.sikemux.core

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.Base64
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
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
import android.graphics.Color as AndroidColor

private const val CLEAR_ALPHA = 127
private const val CLEAR_SHARE = 20
private const val NEAR_WHITE = 200

val LocalOrgLogos = staticCompositionLocalOf<OrgLogos?> { null }

/** An org's logo once a host has sent it. */
@Composable
fun orgLogo(logo: String?): OrgLogo? {
    val logos = LocalOrgLogos.current ?: return null
    if (logo.isNullOrBlank()) return null
    LaunchedEffect(logo) { logos.want(logo) }
    val loaded by logos.logos.collectAsState()
    return loaded[logo]
}

/** [pale] is mostly near-white over nothing, so a light theme's surface would swallow it. */
@Immutable
class OrgLogo(val image: ImageBitmap, val pale: Boolean)

/** Org logos by the id the core names them with, fetched once from whichever host has them. */
class OrgLogos(
    private val hub: Hub,
    private val scope: CoroutineScope,
) {
    private val loaded = MutableStateFlow<Map<String, OrgLogo>>(emptyMap())
    val logos: StateFlow<Map<String, OrgLogo>> = loaded.asStateFlow()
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

    private suspend fun fetch(logo: String): OrgLogo? {
        for ((_, connection) in hub.openConnections()) {
            fetchFrom(connection, logo)?.let { return it }
        }
        return null
    }

    private suspend fun fetchFrom(
        connection: ConnectionInterface,
        logo: String,
    ): OrgLogo? {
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
        val bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.size) ?: return null
        return OrgLogo(bitmap.asImageBitmap(), bitmap.isPale())
    }
}

/** The Mac's rule: over a twentieth as much clear as drawn, and over half of what is drawn near-white. */
private fun Bitmap.isPale(): Boolean {
    val pixels = IntArray(width * height)
    getPixels(pixels, 0, width, 0, 0, width, height)
    var seen = 0
    var white = 0
    for (pixel in pixels) {
        if (AndroidColor.alpha(pixel) <= CLEAR_ALPHA) continue
        seen++
        if (minOf(AndroidColor.red(pixel), AndroidColor.green(pixel), AndroidColor.blue(pixel)) >= NEAR_WHITE) white++
    }
    return (pixels.size - seen) * CLEAR_SHARE > seen && white * 2 > seen
}

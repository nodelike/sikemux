package com.nodelike.sikemux.browser

import android.graphics.BitmapFactory
import android.util.Base64
import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import com.nodelike.sikemux.core.BrowserStreamFrame
import com.nodelike.sikemux.core.BrowserStreamInput
import com.nodelike.sikemux.core.BrowserStreamInputParams
import com.nodelike.sikemux.core.BrowserStreamInputResult
import com.nodelike.sikemux.core.BrowserStreamNextParams
import com.nodelike.sikemux.core.BrowserStreamStartParams
import com.nodelike.sikemux.core.BrowserStreamStopParams
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.call
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface

@Immutable
data class BrowserStreamTier(
    val maxWidth: Long,
    val quality: Double,
    val maxFps: Long,
    val waitMs: Long,
) {
    companion object {
        val CardPreview = BrowserStreamTier(maxWidth = 640L, quality = 0.58, maxFps = 2L, waitMs = 1_600L)
        val Interactive = BrowserStreamTier(maxWidth = 1_080L, quality = 0.72, maxFps = 10L, waitMs = 1_200L)
    }
}

@Immutable
data class BrowserFrameData(
    val streamId: String,
    val tabId: String,
    val agentId: String,
    val seq: Long,
    val changed: Boolean,
    val viewportWidth: Int,
    val viewportHeight: Int,
    val url: String,
    val title: String,
    val loading: Boolean,
    val canGoBack: Boolean,
    val canGoForward: Boolean,
    val bitmap: ImageBitmap?,
)

@Immutable
sealed interface BrowserStreamState {
    data object Idle : BrowserStreamState

    data object Connecting : BrowserStreamState

    data class Live(
        val frame: BrowserFrameData,
        val inputPending: Boolean = false,
    ) : BrowserStreamState

    data class Unavailable(
        val reason: String,
        val olderCore: Boolean = false,
    ) : BrowserStreamState
}

interface BrowserFrameTransport {
    suspend fun start(
        tabId: String?,
        agentId: String?,
        tier: BrowserStreamTier,
    ): BrowserFrameData

    suspend fun nextFrame(
        streamId: String,
        afterSeq: Long,
        tier: BrowserStreamTier,
    ): BrowserFrameData

    suspend fun sendInput(
        streamId: String,
        event: BrowserStreamInput,
    ): BrowserStreamInputResult

    suspend fun stop(streamId: String)
}

class Phase1JpegStreamTransport(
    private val connection: ConnectionInterface,
) : BrowserFrameTransport {
    override suspend fun start(
        tabId: String?,
        agentId: String?,
        tier: BrowserStreamTier,
    ): BrowserFrameData {
        val frame =
            connection.call(
                PhoneCall.BrowserStreamStart,
                BrowserStreamStartParams(
                    tabId = tabId,
                    agentId = agentId,
                    maxWidth = tier.maxWidth,
                    quality = tier.quality,
                    maxFps = tier.maxFps,
                ),
            )
        return decodeFrame(frame)
    }

    override suspend fun nextFrame(
        streamId: String,
        afterSeq: Long,
        tier: BrowserStreamTier,
    ): BrowserFrameData {
        val frame =
            connection.call(
                PhoneCall.BrowserStreamNext,
                BrowserStreamNextParams(
                    streamId = streamId,
                    afterSeq = afterSeq,
                    waitMs = tier.waitMs,
                    maxWidth = tier.maxWidth,
                    quality = tier.quality,
                ),
            )
        return decodeFrame(frame)
    }

    override suspend fun sendInput(
        streamId: String,
        event: BrowserStreamInput,
    ): BrowserStreamInputResult =
        connection.call(
            PhoneCall.BrowserStreamInput,
            BrowserStreamInputParams(streamId = streamId, event = event),
        )

    override suspend fun stop(streamId: String) {
        runCatching {
            connection.call(PhoneCall.BrowserStreamStop, BrowserStreamStopParams(streamId = streamId))
        }
    }

    private suspend fun decodeFrame(frame: BrowserStreamFrame): BrowserFrameData {
        val decoded =
            frame.data?.takeIf { it.isNotEmpty() }?.let { encoded ->
                withContext(Dispatchers.Default) {
                    runCatching {
                        val bytes = Base64.decode(encoded, Base64.DEFAULT)
                        BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
                    }.getOrNull()
                }
            }
        return BrowserFrameData(
            streamId = frame.streamId,
            tabId = frame.tabId,
            agentId = frame.agentId,
            seq = frame.seq,
            changed = frame.changed,
            viewportWidth = frame.width.toInt().coerceAtLeast(1),
            viewportHeight = frame.height.toInt().coerceAtLeast(1),
            url = frame.url,
            title = frame.title,
            loading = frame.loading,
            canGoBack = frame.canGoBack,
            canGoForward = frame.canGoForward,
            bitmap = decoded,
        )
    }
}

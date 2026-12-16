package com.nodelike.sikemux.chat.transcript

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DeliverableInfoParams
import com.nodelike.sikemux.core.DeliverableKind
import com.nodelike.sikemux.core.DeliverableRef
import com.nodelike.sikemux.core.DeliverableSet
import com.nodelike.sikemux.core.DeliverableShare
import com.nodelike.sikemux.core.ShareDeliverableParams
import com.nodelike.sikemux.core.ShareSource
import com.nodelike.sikemux.core.StopDeliverableShareParams
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Immutable
private sealed interface DeliverableSlot {
    @Immutable
    data object Set : DeliverableSlot

    @Immutable
    data class Item(val index: Int) : DeliverableSlot
}

@Stable
private class DeliverableCardState(
    initial: DeliverableSet,
    private val context: Context,
    private val scope: CoroutineScope,
) {
    var liveSet by mutableStateOf(initial)
    var busy by mutableStateOf<Set<DeliverableSlot>>(emptySet())
    var copiedSlot by mutableStateOf<DeliverableSlot?>(null)

    suspend fun refresh(loader: (suspend (DeliverableInfoParams) -> DeliverableSet?)?) {
        if (loader == null) return
        val paths = liveSet.items.mapNotNull { it.path }
        val pageIds = liveSet.items.filter { it.path == null }.mapNotNull { it.pageId }
        if (paths.isEmpty() && pageIds.isEmpty()) return
        val params =
            DeliverableInfoParams(
                paths = paths.takeIf { it.isNotEmpty() },
                pageIds = pageIds.takeIf { it.isNotEmpty() },
                title = null,
            )
        val now = loader(params) ?: return
        liveSet = mergeLiveSet(liveSet, now)
    }

    fun copyUrl(
        url: String,
        slot: DeliverableSlot,
    ) {
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        clipboard?.setPrimaryClip(ClipData.newPlainText("Public link", url))
        Haptics.copy()
        copiedSlot = slot
        Toast.makeText(context, "Public link copied", Toast.LENGTH_SHORT).show()
        scope.launch {
            delay(COPIED_FLASH_MS)
            if (copiedSlot == slot) copiedSlot = null
        }
    }

    fun share(
        slot: DeliverableSlot,
        ctx: TranscriptRowContext,
    ) {
        val existing = shareFor(liveSet, slot)
        if (existing != null) {
            copyUrl(existing.url, slot)
            return
        }
        val shareCall = ctx.shareDeliverable ?: return
        val items = sourcesFor(liveSet, slot)
        if (items.isEmpty() || slot in busy) return
        busy = busy + slot
        val title = if (slot is DeliverableSlot.Set) liveSet.title else null
        scope.launch {
            try {
                val params =
                    ShareDeliverableParams(
                        items = items,
                        title = title,
                        told = true,
                        stripSpeakerNotes = true,
                    )
                val result = shareCall(params)
                liveSet = updateShared(liveSet, slot, result.share)
                copyUrl(result.share.url, slot)
            } catch (error: Exception) {
                Haptics.errorReject()
                ctx.onReportNotice?.invoke(problemOf(error))
            } finally {
                busy = busy - slot
            }
        }
    }

    fun stop(
        slot: DeliverableSlot,
        ctx: TranscriptRowContext,
    ) {
        val existing = shareFor(liveSet, slot) ?: return
        val stopCall = ctx.stopDeliverableShare ?: return
        if (slot in busy) return
        busy = busy + slot
        val items = sourcesFor(liveSet, slot)
        scope.launch {
            try {
                stopCall(StopDeliverableShareParams(shareId = existing.shareId, path = null, items = items))
                liveSet = updateShared(liveSet, slot, null)
                Haptics.tabSwitch()
                Toast.makeText(context, "Stopped sharing", Toast.LENGTH_SHORT).show()
            } catch (error: Exception) {
                Haptics.errorReject()
                ctx.onReportNotice?.invoke(problemOf(error))
            } finally {
                busy = busy - slot
            }
        }
    }
}

@Composable
fun DeliverableCardView(
    partId: String,
    folded: DeliverableSet,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
    modifier: Modifier = Modifier,
) {
    if (folded.items.isEmpty()) return
    val palette = SikemuxTheme.palette
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val state = remember(partId, folded.items.size) { DeliverableCardState(folded, context, scope) }
    val fetchKey =
        remember(ctx.core, partId, folded) {
            val paths = folded.items.mapNotNull { it.path }.joinToString("|")
            val pages = folded.items.mapNotNull { it.pageId }.joinToString("|")
            "${ctx.core.orEmpty()}|$partId|$paths|$pages"
        }

    LaunchedEffect(fetchKey, ctx.loadDeliverableInfo) { state.refresh(ctx.loadDeliverableInfo) }

    val liveSet = state.liveSet
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(vertical = 6.dp)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape),
    ) {
        if (liveSet.items.size > 1) {
            DeliverableSetHeader(
                count = liveSet.items.size,
                shared = liveSet.shared != null,
                busy = DeliverableSlot.Set in state.busy,
                justCopied = state.copiedSlot == DeliverableSlot.Set,
                canAct = ctx.canAct,
                onShare = { state.share(DeliverableSlot.Set, ctx) },
                onStop = { state.stop(DeliverableSlot.Set, ctx) },
            )
        }
        liveSet.items.forEachIndexed { index, item ->
            if (index > 0 || liveSet.items.size > 1) Hairline(color = palette.border)
            val slot = DeliverableSlot.Item(index)
            DeliverableTileRow(
                item = item,
                core = ctx.core,
                fileCache = ctx.fileCache,
                canAct = ctx.canAct,
                busy = slot in state.busy,
                justCopied = state.copiedSlot == slot,
                onOpen = deliverableOpener(item, ctx.core, callbacks),
                onShare = { state.share(slot, ctx) },
                onStop = { state.stop(slot, ctx) },
            )
        }
    }
}

private fun deliverableOpener(
    item: DeliverableRef,
    core: String?,
    callbacks: MessageRowCallbacks,
): (() -> Unit)? {
    val pageId = item.pageId?.takeIf { it.isNotBlank() }
    if (pageId != null && core != null && callbacks.onOpenArtifact != null) {
        val title = item.name.trim().ifEmpty { "Artifact" }
        return { callbacks.onOpenArtifact.invoke(pageId, title) }
    }
    if (item.kind == DeliverableKind.IMAGE && core != null) {
        val imagePath = item.path?.let(HostFileRules::imagePath)
        if (imagePath != null) return { callbacks.onOpenHostImage(imagePath) }
    }
    val url = item.shared?.url?.let(HostFileRules::openableUrl)
    if (url != null) return { callbacks.onOpenUrl(url) }
    return null
}

private fun shareFor(
    set: DeliverableSet,
    slot: DeliverableSlot,
): DeliverableShare? =
    when (slot) {
        DeliverableSlot.Set -> set.shared
        is DeliverableSlot.Item -> set.items.getOrNull(slot.index)?.shared
    }

private fun updateShared(
    set: DeliverableSet,
    slot: DeliverableSlot,
    share: DeliverableShare?,
): DeliverableSet {
    val alone = set.items.size == 1
    val nextSetShare = if (slot is DeliverableSlot.Set || alone) share else set.shared
    val nextItems =
        if (slot is DeliverableSlot.Item) {
            set.items.mapIndexed { idx, item -> if (idx == slot.index) item.copy(shared = share) else item }
        } else {
            set.items
        }
    return set.copy(items = nextItems, shared = nextSetShare)
}

private fun sourcesFor(
    set: DeliverableSet,
    slot: DeliverableSlot,
): List<ShareSource> {
    val slice =
        when (slot) {
            DeliverableSlot.Set -> set.items
            is DeliverableSlot.Item -> listOfNotNull(set.items.getOrNull(slot.index))
        }
    return slice.mapNotNull { item ->
        when {
            item.path != null -> ShareSource.File(path = item.path, title = null)
            item.pageId != null -> ShareSource.Page(id = item.pageId, title = null)
            else -> null
        }
    }
}

private fun mergeLiveSet(
    current: DeliverableSet,
    live: DeliverableSet,
): DeliverableSet {
    val files = ArrayDeque(live.items.filter { it.path != null })
    val pages = ArrayDeque(live.items.filter { it.path == null })
    val merged =
        current.items.map { item ->
            val next = if (item.path != null) files.removeFirstOrNull() else pages.removeFirstOrNull()
            next ?: item
        }
    return current.copy(items = merged, shared = live.shared)
}

private const val COPIED_FLASH_MS = 1600L

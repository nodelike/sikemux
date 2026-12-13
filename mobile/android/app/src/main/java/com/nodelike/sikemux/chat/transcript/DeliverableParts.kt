package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.DeliverableKind
import com.nodelike.sikemux.core.DeliverableRef
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun DeliverableSetHeader(
    count: Int,
    shared: Boolean,
    busy: Boolean,
    justCopied: Boolean,
    canAct: Boolean,
    onShare: () -> Unit,
    onStop: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier.fillMaxWidth().height(36.dp).padding(start = 12.dp, end = 6.dp),
    ) {
        Text(
            text = "$count FILES",
            style = typography.ui(10.5f, FontWeight.SemiBold).copy(letterSpacing = 0.6.sp),
            color = palette.tertiary,
            maxLines = 1,
        )
        if (shared) DeliverableSharedBadge()
        Hairline(color = palette.border, modifier = Modifier.weight(1f))
        DeliverableShareControls(
            shared = shared,
            busy = busy,
            justCopied = justCopied,
            canAct = canAct,
            onShare = onShare,
            onStop = onStop,
        )
    }
}

@Composable
internal fun DeliverableTileRow(
    item: DeliverableRef,
    core: String?,
    fileCache: HostFiles?,
    canAct: Boolean,
    busy: Boolean,
    justCopied: Boolean,
    onOpen: (() -> Unit)?,
    onShare: () -> Unit,
    onStop: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val summary = item.shortSummary.ifBlank { item.summary }
    val clickMod =
        if (onOpen != null) {
            Modifier.clickable(role = Role.Button) {
                Haptics.tabSwitch()
                onOpen()
            }
        } else {
            Modifier
        }

    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(end = 6.dp),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .weight(1f)
                    .then(clickMod)
                    .padding(start = 10.dp, top = 8.dp, bottom = 8.dp),
        ) {
            DeliverableThumbnail(item = item, core = core, fileCache = fileCache)
            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(
                    text = item.name,
                    style = typography.ui(14f, FontWeight.Medium),
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Row(
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    BrandMark(vector = deliverableKindIcon(item.kind), size = 11.dp, tint = palette.tertiary)
                    if (item.shared != null) {
                        DeliverableSharedBadge()
                    } else if (summary.isNotEmpty()) {
                        Text(
                            text = summary,
                            style = typography.ui(12f),
                            color = palette.inkFaint,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
        DeliverableShareControls(
            shared = item.shared != null,
            busy = busy,
            justCopied = justCopied,
            canAct = canAct,
            onShare = onShare,
            onStop = onStop,
        )
    }
}

@Composable
internal fun DeliverableSharedBadge() {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(modifier = Modifier.size(6.dp).clip(CircleShape).background(palette.live))
        Text(text = "Shared", style = typography.ui(11.5f, FontWeight.Medium), color = palette.live, maxLines = 1)
    }
}

@Composable
internal fun DeliverableShareControls(
    shared: Boolean,
    busy: Boolean,
    justCopied: Boolean,
    canAct: Boolean,
    onShare: () -> Unit,
    onStop: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val showShare = shared || canAct
    val showStop = shared && canAct
    if (!showShare && !busy) return

    Row(horizontalArrangement = Arrangement.spacedBy(2.dp), verticalAlignment = Alignment.CenterVertically) {
        if (busy) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.size(28.dp)) {
                CircularProgressIndicator(
                    strokeWidth = 1.5.dp,
                    color = palette.tertiary,
                    modifier = Modifier.size(12.dp),
                )
            }
        }
        if (showStop) {
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .clickable(enabled = !busy, role = Role.Button, onClick = onStop),
            ) {
                BrandMark(
                    vector = PhoneIcons.Unlink,
                    size = 14.dp,
                    tint = palette.secondary,
                    contentDescription = "Stop sharing",
                )
            }
        }
        if (showShare) {
            val icon = if (justCopied) PhoneIcons.Check else PhoneIcons.Share
            val tint =
                when {
                    justCopied -> palette.live
                    shared -> palette.accent
                    else -> palette.secondary
                }
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .clickable(enabled = !busy, role = Role.Button, onClick = onShare),
            ) {
                BrandMark(
                    vector = icon,
                    size = 14.dp,
                    tint = tint,
                    contentDescription = if (shared) "Copy public link" else "Share",
                )
            }
        }
    }
}

@Composable
private fun DeliverableThumbnail(
    item: DeliverableRef,
    core: String?,
    fileCache: HostFiles?,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(THUMB_RADIUS_DP.dp)
    var preview by remember(core, item.pageId, item.path, item.kind) {
        val cached =
            if (core != null && fileCache != null && !item.pageId.isNullOrBlank()) {
                fileCache.cachedPagePicture(core, item.pageId)
            } else {
                null
            }
        mutableStateOf<ImageBitmap?>(cached)
    }

    LaunchedEffect(core, fileCache, item.pageId, item.path, item.kind) {
        if (core == null || fileCache == null) return@LaunchedEffect
        val pageId = item.pageId?.takeIf { it.isNotBlank() }
        if (pageId != null) {
            if (preview == null) preview = fileCache.readPagePicture(core, pageId)
            return@LaunchedEffect
        }
        if (item.kind == DeliverableKind.IMAGE) {
            val path = item.path?.let(HostFileRules::imagePath)
            if (path != null) preview = fileCache.readImage(core, path, maxDimensionPx = 256)
        }
    }

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(width = THUMB_WIDTH_DP.dp, height = THUMB_HEIGHT_DP.dp)
                .clip(shape)
                .background(palette.sunken)
                .border(1.dp, palette.border, shape),
    ) {
        val bmp = preview
        if (bmp != null) {
            Image(
                bitmap = bmp,
                contentDescription = null,
                contentScale = ContentScale.Crop,
                alignment = if (item.pageId != null) Alignment.TopCenter else Alignment.Center,
                modifier = Modifier.fillMaxSize(),
            )
        } else {
            BrandMark(vector = deliverableKindIcon(item.kind), size = 17.dp, tint = palette.inkDim)
        }
    }
}

internal fun deliverableKindIcon(kind: DeliverableKind): ImageVector =
    when (kind) {
        DeliverableKind.WORKBOOK, DeliverableKind.TABLE -> PhoneIcons.Dashboard
        DeliverableKind.DECK, DeliverableKind.ARTIFACT -> PhoneIcons.Presentation
        DeliverableKind.PDF, DeliverableKind.DOCUMENT, DeliverableKind.MARKDOWN -> PhoneIcons.Text
        DeliverableKind.IMAGE -> PhoneIcons.Image
        DeliverableKind.HTML -> PhoneIcons.Globe
        DeliverableKind.CODE -> PhoneIcons.Code
        DeliverableKind.VIDEO -> PhoneIcons.Video
        DeliverableKind.ARCHIVE -> PhoneIcons.Cube
        DeliverableKind.AUDIO, DeliverableKind.FILE -> PhoneIcons.File
    }

private const val THUMB_WIDTH_DP = 68
private const val THUMB_HEIGHT_DP = 46
private const val THUMB_RADIUS_DP = 6

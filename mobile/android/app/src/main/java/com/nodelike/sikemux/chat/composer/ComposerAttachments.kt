package com.nodelike.sikemux.chat.composer

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.URIS
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.util.Locale

private val tileShape = RoundedCornerShape(9.dp)
private val dim = Color(0x8C09090B)
private const val THUMBNAIL_PIXELS = 240

// What the next message carries, in a row over the composer's field: chips from the stash and earlier chats first,
// then pictures as thumbnails and files by name. A file that did not reach the host is edged red; a tap tries again.
@Composable
fun ComposerAttachments(
    attachments: List<Attachment>,
    onRemove: (String) -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    chips: List<ChatContext> = emptyList(),
    onRemoveChip: (String) -> Unit = {},
    core: String? = null,
    hostFiles: HostFiles? = null,
    lead: @Composable RowScope.() -> Unit = {},
) {
    val failed = attachments.filter { it.upload == Upload.Failed }
    Column(modifier) {
        Row(
            Modifier
                .horizontalScroll(rememberScrollState())
                .padding(start = 4.dp, end = 4.dp, top = 4.dp, bottom = 2.dp),
            horizontalArrangement = Arrangement.spacedBy(7.dp),
        ) {
            lead()
            chips.forEach { chip ->
                key(chip.uri) { ContextChip(chip, onRemove = { onRemoveChip(chip.uri) }) }
            }
            attachments.forEachIndexed { index, attachment ->
                key(attachment.id) {
                    AttachmentTile(
                        attachment = attachment,
                        number = index + 1,
                        core = core,
                        hostFiles = hostFiles,
                        onRemove = { onRemove(attachment.id) },
                        onRetry = onRetry,
                    )
                }
            }
        }
        failed.firstOrNull()?.let { first ->
            val what =
                if (failed.size == 1) {
                    "${first.name} did not reach the host"
                } else {
                    "${failed.size} files did not reach the host"
                }
            Text(
                first.problem?.let { "$what: $it. Tap to try again." } ?: "$what. Tap to try again.",
                style = SikemuxTheme.typography.ui(12f),
                color = SikemuxTheme.palette.danger,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(start = 6.dp, end = 6.dp, top = 6.dp),
            )
        }
    }
}

@Composable
private fun AttachmentTile(
    attachment: Attachment,
    number: Int,
    core: String?,
    hostFiles: HostFiles?,
    onRemove: () -> Unit,
    onRetry: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val sending = attachment.upload == Upload.Sending
    val broken = attachment.upload == Upload.Failed
    val described =
        when {
            broken ->
                attachment.problem?.let { "${attachment.name} did not reach the host: $it. Try again" }
                    ?: "${attachment.name} did not reach the host. Try again"
            sending -> "${attachment.name}, sending"
            else -> attachment.name
        }
    val tap = if (broken) Modifier.clickable(role = Role.Button, onClick = onRetry) else Modifier
    Box(
        Modifier
            .height(44.dp)
            .clip(tileShape)
            .background(palette.sunken)
            .border(1.dp, if (broken) palette.danger else palette.border, tileShape)
            .then(tap)
            .semantics { contentDescription = described },
    ) {
        if (attachment.kind == AttachmentKind.Image) {
            TileImage(attachment, core, hostFiles, Modifier.width(58.dp).fillMaxHeight())
        } else {
            FileChip(attachment.name, attachment.size.takeIf { it > 0 }, Modifier.widthIn(max = 190.dp).fillMaxHeight())
        }
        when {
            sending || broken -> TileShade(sending)
            else -> {
                if (attachment.kind == AttachmentKind.Image) NumberBadge(number, Modifier.align(Alignment.BottomStart))
                RemoveButton(attachment.name, onRemove, Modifier.align(Alignment.TopEnd))
            }
        }
    }
}

@Composable
private fun TileShade(sending: Boolean) {
    val palette = SikemuxTheme.palette
    Box(Modifier.fillMaxSize().clip(tileShape).background(dim), contentAlignment = Alignment.Center) {
        if (sending) {
            CircularProgressIndicator(Modifier.size(16.dp), color = palette.ink, strokeWidth = 1.5.dp)
        } else {
            Icon(PhoneIcons.Refresh, contentDescription = null, tint = palette.ink, modifier = Modifier.size(18.dp))
        }
    }
}

// The number the picture goes by in the words, `[Image #n]`.
@Composable
private fun NumberBadge(
    number: Int,
    modifier: Modifier,
) {
    val palette = SikemuxTheme.palette
    Text(
        "#$number",
        style = SikemuxTheme.typography.mono(9.5f),
        color = palette.ink,
        modifier =
            modifier
                .padding(3.dp)
                .background(palette.sunken.copy(alpha = 0.72f), RoundedCornerShape(4.dp))
                .padding(horizontal = 4.dp, vertical = 1.dp),
    )
}

@Composable
private fun RemoveButton(
    name: String,
    onRemove: () -> Unit,
    modifier: Modifier,
) {
    val palette = SikemuxTheme.palette
    Box(
        modifier
            .size(24.dp)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                role = Role.Button,
                onClick = onRemove,
            ).semantics { contentDescription = "Remove $name" },
        contentAlignment = Alignment.Center,
    ) {
        Box(Modifier.size(18.dp).background(palette.ink, CircleShape), contentAlignment = Alignment.Center) {
            Icon(PhoneIcons.Close, contentDescription = null, tint = palette.ground, modifier = Modifier.size(10.dp))
        }
    }
}

// A picture on the composer, from this phone's copy; one only the host has shows its mark until it is read.
@Composable
private fun TileImage(
    attachment: Attachment,
    core: String?,
    hostFiles: HostFiles?,
    modifier: Modifier,
) {
    var image by remember(attachment.uri, core) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(attachment.uri, core, hostFiles) {
        image =
            if (attachment.onHostOnly) {
                if (core != null && hostFiles != null) {
                    hostFiles.readImage(core, attachment.uri, maxDimensionPx = THUMBNAIL_PIXELS)
                } else {
                    null
                }
            } else {
                withContext(Dispatchers.IO) { thumbnail(attachment.uri)?.asImageBitmap() }
            }
    }
    Box(modifier, contentAlignment = Alignment.Center) {
        val shown = image
        if (shown != null) {
            Image(shown, contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
        } else {
            Icon(
                PhoneIcons.Image,
                contentDescription = null,
                tint = SikemuxTheme.palette.inkDim,
                modifier = Modifier.size(16.dp),
            )
        }
    }
}

private fun thumbnail(path: String): Bitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(path, bounds)
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
    var sample = 1
    while (minOf(bounds.outWidth, bounds.outHeight) / (sample * 2) >= THUMBNAIL_PIXELS) sample *= 2
    return BitmapFactory.decodeFile(path, BitmapFactory.Options().apply { inSampleSize = sample })
}

@Composable
private fun FileChip(
    name: String,
    size: Long?,
    modifier: Modifier,
) {
    ChipBody(PhoneIcons.File, name, size?.let(::bytes), modifier)
}

@Composable
private fun ContextChip(
    chip: ChatContext,
    onRemove: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val icon = if (chip.uri.startsWith(URIS.EARLIER_URI)) PhoneIcons.Message else PhoneIcons.Link
    Box(
        Modifier
            .height(44.dp)
            .clip(tileShape)
            .background(palette.sunken)
            .border(1.dp, palette.border, tileShape),
    ) {
        ChipBody(icon, chip.title, null, Modifier.widthIn(max = 190.dp).fillMaxHeight())
        RemoveButton(chip.title, onRemove, Modifier.align(Alignment.TopEnd))
    }
}

@Composable
private fun ChipBody(
    icon: ImageVector,
    title: String,
    detail: String?,
    modifier: Modifier,
) {
    val palette = SikemuxTheme.palette
    Row(
        modifier.padding(start = 10.dp, end = 26.dp, top = 7.dp, bottom = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(icon, contentDescription = null, tint = palette.inkDim, modifier = Modifier.size(16.dp))
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                middle(title),
                style = SikemuxTheme.typography.mono(12f),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            detail?.let { Text(it, style = SikemuxTheme.typography.ui(11f), color = palette.inkFaint, maxLines = 1) }
        }
    }
}

// Long names keep their end, where the extension is.
private fun middle(name: String): String = if (name.length <= 28) name else name.take(13) + "…" + name.takeLast(14)

private fun bytes(size: Long): String {
    val units = listOf("KB", "MB", "GB")
    if (size < 1024) return "$size B"
    var value = size / 1024.0
    var unit = 0
    while (value >= 1024 && unit < units.lastIndex) {
        value /= 1024
        unit++
    }
    return if (value < 10) {
        String.format(
            Locale.US,
            "%.1f %s",
            value,
            units[unit],
        )
    } else {
        "${value.toLong()} ${units[unit]}"
    }
}

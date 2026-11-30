package com.nodelike.sikemux.stash

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

private const val PHOTOS_SHOWN = 4
private val PHOTO = 56.dp
private val FACE = 46.dp
private const val QUOTE_LINES = 6

/** What is about to be stashed: the files with their photos, else the link, else the text. */
@Composable
fun SharePreview(items: List<Outgoing>) {
    val files = items.filterIsInstance<Outgoing.Upload>().map { it.file }
    val link = items.firstNotNullOfOrNull { it as? Outgoing.Link }
    val text = items.firstNotNullOfOrNull { it as? Outgoing.Text }
    when {
        files.isNotEmpty() -> {
            val pictures = files.filter { it.file != null && it.mime.startsWith("image/") }
            val named =
                when {
                    files.size == 1 -> files.first().name
                    pictures.size == files.size -> "${files.size} photos"
                    else -> "${files.size} files"
                }
            Card {
                if (pictures.isEmpty()) {
                    Face(if (files.first().mime.startsWith("video/")) PhoneIcons.Image else PhoneIcons.File)
                } else {
                    Row(horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1)) {
                        pictures.take(PHOTOS_SHOWN).forEach { picture -> picture.file?.let { Photo(it) } }
                    }
                }
                Words(named, formatBytes(files.sumOf { it.size.coerceAtLeast(0) }))
            }
        }
        link != null ->
            Card {
                Face(PhoneIcons.Link)
                Words(link.title ?: link.url.removePrefix("https://").removePrefix("http://"), siteOf(link.url))
            }
        else ->
            Text(
                text?.text.orEmpty(),
                style = SikemuxTheme.typography.body,
                color = SikemuxTheme.palette.secondary,
                maxLines = QUOTE_LINES,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.fillMaxWidth().cardLook().padding(SikemuxSpace.s3h),
            )
    }
}

@Composable
private fun Modifier.cardLook(): Modifier {
    val shape = RoundedCornerShape(SikemuxRadius.card)
    return clip(shape).background(SikemuxTheme.palette.raised).border(1.dp, SikemuxTheme.palette.border, shape)
}

@Composable
private fun Card(content: @Composable RowScope.() -> Unit) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier = Modifier.fillMaxWidth().cardLook().padding(SikemuxSpace.s2h),
    ) { content() }
}

@Composable
private fun RowScope.Words(
    title: String,
    under: String,
) {
    Column(modifier = Modifier.weight(1f)) {
        Text(
            title,
            style = SikemuxTheme.typography.row,
            color = SikemuxTheme.palette.ink,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        Text(under, style = SikemuxTheme.typography.meta, color = SikemuxTheme.palette.tertiary, maxLines = 1)
    }
}

@Composable
private fun Face(icon: ImageVector) {
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier.size(FACE).background(SikemuxTheme.palette.overlay, shape),
    ) {
        BrandMark(icon, size = 20.dp, tint = SikemuxTheme.palette.secondary)
    }
}

@Composable
private fun Photo(file: File) {
    val side = with(LocalDensity.current) { PHOTO.roundToPx() }
    val bitmap by produceState<ImageBitmap?>(
        null,
        file,
    ) { value = withContext(Dispatchers.IO) { thumbnail(file, side) } }
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)
    Box(modifier = Modifier.size(PHOTO).clip(shape).background(SikemuxTheme.palette.overlay)) {
        bitmap?.let {
            Image(
                it,
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.size(PHOTO),
            )
        }
    }
}

/** The photo decoded at no more than twice the size it is drawn, so a camera's full picture never lands in memory. */
private fun thumbnail(
    file: File,
    side: Int,
): ImageBitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(file.path, bounds)
    var sample = 1
    while (minOf(bounds.outWidth, bounds.outHeight) / (sample * 2) >= side * 2) sample *= 2
    return BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample })?.asImageBitmap()
}

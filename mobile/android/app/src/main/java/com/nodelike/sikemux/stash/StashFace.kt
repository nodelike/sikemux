package com.nodelike.sikemux.stash

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme

private val StashKind.icon: ImageVector
    get() =
        when (this) {
            StashKind.Link -> PhoneIcons.Globe
            StashKind.Text -> PhoneIcons.Text
            StashKind.Image -> PhoneIcons.Image
            StashKind.Video -> PhoneIcons.Video
            StashKind.File, StashKind.Unknown -> PhoneIcons.File
            StashKind.Prompt -> PhoneIcons.Message
        }

/** A square naming what kind of thing an item is, beside its title in a list. */
@Composable
fun StashFace(
    item: StashItem,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(size)
                .background(palette.raised, shape)
                .border(1.dp, palette.border, shape),
    ) {
        BrandMark(item.kind.icon, size = size * FACE_ICON, tint = palette.secondary)
    }
}

private const val FACE_ICON = 0.45f

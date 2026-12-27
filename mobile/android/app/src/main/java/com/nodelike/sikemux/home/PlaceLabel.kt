package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.PlaceMark
import com.nodelike.sikemux.core.ProjectPlace
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

/** Fills [size] with an org's mark; a line icon weighs more, so it draws a little smaller. */
@Composable
private fun PlaceGlyph(
    mark: PlaceMark,
    size: Dp,
) {
    Box(contentAlignment = Alignment.Center, modifier = Modifier.size(size).clearAndSetSemantics {}) {
        when (mark) {
            is PlaceMark.Org -> ProjectGlyph(org = mark.org, size = size)
            is PlaceMark.Icon ->
                BrandMark(spaceIcon(mark.name), size = size - 2.dp, tint = SikemuxTheme.palette.secondary)
            PlaceMark.Folder -> ProjectGlyph(org = null, size = size - 1.dp)
        }
    }
}

/** Where an agent works, small and quiet beside its name; a long name gives way. */
@Composable
fun PlaceLabel(
    place: ProjectPlace,
    style: TextStyle,
    color: Color,
    modifier: Modifier = Modifier,
    glyph: Dp = 14.dp,
    gap: Dp = 5.dp,
) {
    Row(
        horizontalArrangement = Arrangement.spacedBy(gap),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier,
    ) {
        PlaceGlyph(place.mark, glyph)
        Text(text = place.name, style = style, color = color, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** A Space's icon by the name the core gives it, which is the Mac's file name for it. */
private fun spaceIcon(name: String?): ImageVector {
    if (name.isNullOrEmpty()) return PhoneIcons.Folder
    return PhoneIcons.named(name)
        ?: PhoneIcons.named("Icon" + name.replaceFirstChar(Char::uppercase))
        ?: PhoneIcons.Folder
}

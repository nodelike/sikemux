package com.nodelike.sikemux.design

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/** A company's or org's logo, or its first letter until there is one. */
@Composable
fun LogoTile(
    name: String,
    imageUrl: String?,
    size: Dp,
    modifier: Modifier = Modifier,
) = LogoTile(name, rememberPicture(imageUrl, size), size, modifier)

@Composable
fun LogoTile(
    name: String,
    logo: ImageBitmap?,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    Tile(size, modifier) {
        if (logo != null) {
            Image(
                bitmap = logo,
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
            )
        } else {
            Text(
                text = name.firstOrNull { it.isLetterOrDigit() }?.uppercase().orEmpty(),
                style = SikemuxTheme.typography.ui(size.value * 0.42f, FontWeight.SemiBold),
                color = SikemuxTheme.palette.ink,
            )
        }
    }
}

@Composable
fun SikemuxTile(
    size: Dp,
    modifier: Modifier = Modifier,
) {
    Tile(size, modifier) { SikemuxMark(size = size * 0.52f, tint = SikemuxTheme.palette.accent) }
}

@Composable
private fun Tile(
    size: Dp,
    modifier: Modifier,
    content: @Composable BoxScope.() -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape =
        RoundedCornerShape(
            when {
                size > 60.dp -> 18.dp
                size >= 48.dp -> 13.dp
                size >= 32.dp -> 10.dp
                size >= 20.dp -> 6.dp
                else -> 4.dp
            },
        )
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(size)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, if (size > 48.dp) palette.borderStrong else palette.border, shape),
        content = content,
    )
}

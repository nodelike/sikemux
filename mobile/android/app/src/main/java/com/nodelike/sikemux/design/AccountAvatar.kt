package com.nodelike.sikemux.design

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

@Composable
fun AccountAvatar(
    name: String?,
    imageUrl: String?,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val photo = rememberPicture(imageUrl, size)
    val initials = remember(name) { avatarInitials(name) }
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(size)
                .clip(CircleShape)
                .background(palette.raised)
                .border(1.dp, palette.border, CircleShape),
    ) {
        if (initials != null) {
            Text(
                text = initials,
                style = typography.ui((size.value * 0.4f).roundToInt().toFloat(), FontWeight.SemiBold),
                color = palette.secondary,
            )
        } else {
            BrandMark(vector = PhoneIcons.User, size = size * 0.54f, tint = palette.secondary)
        }
        if (photo != null) {
            Image(
                bitmap = photo.image,
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
            )
        }
    }
}

private fun avatarInitials(name: String?): String? {
    val words = name?.trim()?.split(Regex("\\s+"))?.filter { it.isNotEmpty() }.orEmpty()
    if (words.isEmpty()) return null
    val first = words.first().firstOrNull { it.isLetterOrDigit() }
    val last = if (words.size > 1) words.last().firstOrNull { it.isLetterOrDigit() } else null
    return listOfNotNull(first, last).joinToString("").uppercase().ifEmpty { null }
}

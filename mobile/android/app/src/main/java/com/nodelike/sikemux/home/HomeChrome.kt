package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
fun HomeEmptyState(
    icon: ImageVector,
    text: String,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier = modifier.fillMaxWidth().padding(vertical = 48.dp, horizontal = SikemuxSpace.s6),
    ) {
        BrandMark(vector = icon, size = 24.dp, tint = palette.tertiary)
        Text(
            text = text,
            style = typography.meta,
            color = palette.tertiary,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
fun HomePromptState(
    icon: ImageVector,
    title: String,
    modifier: Modifier = Modifier,
    body: String? = null,
    content: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier = modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s6, vertical = 48.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(52.dp)
                    .clip(RoundedCornerShape(SikemuxRadius.card))
                    .background(palette.raised)
                    .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.card)),
        ) {
            BrandMark(vector = icon, size = 24.dp, tint = palette.secondary)
        }
        Text(
            text = title,
            style = typography.heading,
            color = palette.ink,
            textAlign = TextAlign.Center,
        )
        if (body != null) {
            Text(
                text = body,
                style = typography.meta,
                color = palette.tertiary,
                textAlign = TextAlign.Center,
            )
        }
        content?.invoke()
    }
}

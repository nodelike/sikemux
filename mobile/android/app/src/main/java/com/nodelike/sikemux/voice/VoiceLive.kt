package com.nodelike.sikemux.voice

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SikemuxTheme

fun VoiceCallSession.isIn(
    core: String,
    agentId: String,
): Boolean = active && this.core == core && this.agentId == agentId

/** Says a chat has a call on. */
@Composable
fun VoiceLiveBadge(modifier: Modifier = Modifier) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(999.dp)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        modifier =
            modifier
                .clip(shape)
                .background(palette.live.copy(alpha = 0.14f))
                .border(1.dp, palette.live.copy(alpha = 0.35f), shape)
                .padding(horizontal = 6.dp, vertical = 2.dp),
    ) {
        LiveDot(size = 5)
        Text(
            text = "Live",
            style = SikemuxTheme.typography.mono(10f),
            color = palette.live,
        )
    }
}

@Composable
internal fun LiveDot(size: Int = 7) {
    Box(
        Modifier
            .size(size.dp)
            .clip(CircleShape)
            .background(SikemuxTheme.palette.live),
    )
}

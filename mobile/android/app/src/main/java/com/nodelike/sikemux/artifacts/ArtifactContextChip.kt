package com.nodelike.sikemux.artifacts

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
internal fun ArtifactContextChip(hasLinkedCall: Boolean) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    Row(
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s0),
    ) {
        Text(
            text = if (hasLinkedCall) "On this artifact, ask stays open" else "On this artifact",
            style = SikemuxTheme.typography.ui(11.5f, FontWeight.Medium),
            color = palette.secondary,
            modifier =
                Modifier
                    .clip(shape)
                    .background(palette.raised)
                    .border(1.dp, palette.border, shape)
                    .padding(horizontal = SikemuxSpace.s2, vertical = 3.dp),
        )
    }
}

package com.nodelike.sikemux.artifacts

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
internal fun ArtifactContextChip(
    hasLinkedCall: Boolean,
    olderVersion: Long? = null,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    val isOlder = olderVersion != null
    val label =
        when {
            olderVersion != null && hasLinkedCall -> "Commenting on v$olderVersion, ask stays open"
            olderVersion != null -> "Commenting on v$olderVersion"
            hasLinkedCall -> "On this artifact, ask stays open"
            else -> "On this artifact"
        }
    val ink = if (isOlder) palette.warn else palette.secondary
    val fill = if (isOlder) palette.warn.copy(alpha = OLDER_FILL_ALPHA) else palette.raised
    val stroke = if (isOlder) palette.warn.copy(alpha = OLDER_STROKE_ALPHA) else palette.border

    Row(
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s0),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            modifier =
                Modifier
                    .clip(shape)
                    .background(fill)
                    .border(1.dp, stroke, shape)
                    .padding(horizontal = SikemuxSpace.s2, vertical = 3.dp),
        ) {
            if (isOlder) {
                BrandMark(vector = PhoneIcons.History, size = 12.dp, tint = ink)
            }
            Text(
                text = label,
                style = SikemuxTheme.typography.ui(11.5f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
                color = ink,
            )
        }
    }
}

private const val OLDER_FILL_ALPHA = 0.14f
private const val OLDER_STROKE_ALPHA = 0.32f

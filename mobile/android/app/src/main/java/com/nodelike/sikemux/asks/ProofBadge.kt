package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ProofBadge
import com.nodelike.sikemux.core.ProofState
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme

private val BADGE_SHAPE = RoundedCornerShape(SikemuxRadius.chip)

@Composable
internal fun ProofBadgeChip(badge: ProofBadge) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val (icon, iconTint, textTint) =
        when (badge.state) {
            ProofState.VERIFIED -> Triple(PhoneIcons.ShieldCheck, palette.live, palette.secondary)
            ProofState.FAILED -> Triple(PhoneIcons.CircleAlert, palette.danger, palette.danger)
            else -> Triple(PhoneIcons.Warning, palette.warn, palette.warn)
        }
    val passed = badge.passed ?: 0L
    val label = if (badge.state == ProofState.VERIFIED && passed > 1) "${badge.label} ($passed)" else badge.label
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .height(19.dp)
                .background(palette.raised, BADGE_SHAPE)
                .border(1.dp, palette.border, BADGE_SHAPE)
                .padding(horizontal = 6.dp),
    ) {
        BrandMark(vector = icon, size = 11.dp, tint = iconTint)
        Text(
            text = label,
            style = typography.ui(11f).copy(fontFeatureSettings = "tnum"),
            color = textTint,
            maxLines = 1,
        )
    }
}

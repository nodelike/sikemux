package com.nodelike.sikemux.artifacts

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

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

@Composable
internal fun ArtifactQuickPickBar(
    call: PersonCall,
    onPick: (optionId: String) -> Unit,
) {
    if (call.options.isEmpty()) return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        modifier =
            Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1h),
    ) {
        Text(text = "Pick:", style = typography.meta, color = palette.tertiary)
        call.options.forEach { option ->
            val isAgentPick = option.id == call.pick
            val shape = RoundedCornerShape(SikemuxRadius.chip)
            Text(
                text = option.label.trim().let { if (it.length <= 24) it else "${it.take(22)}…" },
                style = typography.ui(12.5f, FontWeight.Medium),
                color = if (isAgentPick) palette.accent else palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier =
                    Modifier
                        .clip(shape)
                        .background(if (isAgentPick) palette.accentSoft else palette.raised)
                        .border(1.dp, if (isAgentPick) palette.accent else palette.border, shape)
                        .clickable(role = Role.Button) {
                            Haptics.select()
                            onPick(option.id)
                        }.padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1),
            )
        }
    }
}

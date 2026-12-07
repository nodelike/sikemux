package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.CallAsker
import com.nodelike.sikemux.design.AgentBuddyMark
import com.nodelike.sikemux.design.BuddyFace
import com.nodelike.sikemux.design.BuddyState
import com.nodelike.sikemux.design.InlinePill
import com.nodelike.sikemux.design.SikemuxTheme
import java.util.Locale

private const val TEAMMATE_PILL_TEXT_SP = 12.5f
private const val INITIAL_TEXT_SCALE = 0.52f
private const val INITIAL_MIN_SP = 9f

@Composable
fun AskerMark(
    asker: CallAsker,
    modifier: Modifier = Modifier,
    size: Dp = 18.dp,
    face: AgentFace? = null,
    asking: Boolean = false,
    moves: Boolean = false,
) {
    if (asker.chief != true && asker.agentId.isBlank()) {
        TeammateInitialMark(name = asker.name, size = size, modifier = modifier)
        return
    }
    val buddy = face?.let { BuddyFace(it.pack, it.shape, it.color.toInt(), it.box) }
    AgentBuddyMark(
        provider = asker.cli,
        face = buddy,
        modifier = modifier,
        chief = asker.chief == true,
        state = if (asking) BuddyState.Waiting else BuddyState.Idle,
        moves = moves,
        size = size,
    )
}

@Composable
internal fun TeammateInitialMark(
    name: String,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val initial = name.trim().firstOrNull()?.toString()?.uppercase(Locale.US) ?: "?"
    val textSp = (size.value * INITIAL_TEXT_SCALE).coerceAtLeast(INITIAL_MIN_SP)
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(size)
                .clip(CircleShape)
                .background(palette.raised)
                .border(1.dp, palette.border, CircleShape),
    ) {
        Text(
            text = initial,
            style = SikemuxTheme.typography.ui(textSp, FontWeight.SemiBold),
            color = palette.secondary,
            maxLines = 1,
        )
    }
}

@Composable
internal fun TeammateInlinePill(
    name: String,
    modifier: Modifier = Modifier,
) {
    InlinePill(
        label = name,
        textSizeSp = TEAMMATE_PILL_TEXT_SP,
        onClick = null,
        mark = { TeammateInitialMark(name = name, size = 14.dp) },
        modifier = modifier,
    )
}

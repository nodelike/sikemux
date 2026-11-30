package com.nodelike.sikemux.asks

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.CallAsker
import com.nodelike.sikemux.design.AgentBuddyMark
import com.nodelike.sikemux.design.BuddyFace
import com.nodelike.sikemux.design.BuddyState

@Composable
fun AskerMark(
    asker: CallAsker,
    modifier: Modifier = Modifier,
    size: Dp = 18.dp,
    face: AgentFace? = null,
    asking: Boolean = false,
    moves: Boolean = false,
) {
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

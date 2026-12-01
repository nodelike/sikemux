package com.nodelike.sikemux.home

import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.RecentInfo
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
fun RecentChatRow(
    chat: RecentInfo,
    nowMs: Long,
    resuming: Boolean,
    onResume: () -> Unit,
    modifier: Modifier = Modifier,
    projectName: String? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current

    ListRow(
        modifier = modifier,
        title = chat.title,
        place = projectName,
        mark = { AgentFaceMark(provider = chat.provider, size = 20.dp) },
        end = {
            if (resuming) {
                WorkingSquares()
            } else {
                Text(
                    text = formatAgeShort(chat.activeAt, nowMs),
                    style = typography.ui(12f).copy(fontFeatureSettings = "tnum"),
                    color = palette.tertiary,
                    maxLines = 1,
                )
            }
        },
        onClick = {
            haptics.tabSwitch()
            onResume()
        },
    )
}

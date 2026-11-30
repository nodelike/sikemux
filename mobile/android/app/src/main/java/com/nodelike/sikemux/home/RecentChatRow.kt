package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.RecentInfo
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.SikemuxSpace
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
    hostTag: String? = null,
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
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (hostTag != null) {
                    HostTag(name = hostTag)
                }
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
            }
        },
        onClick = {
            haptics.tabSwitch()
            onResume()
        },
    )
}

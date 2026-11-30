package com.nodelike.sikemux.stash

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private const val SHOWN = 4

/** The stash items an `&` word in the composer names, above the composer as its slash commands show; a tap attaches one. */
@Composable
fun StashMenu(
    stash: Stash,
    query: String,
    onPick: (StashItem) -> Unit,
    modifier: Modifier = Modifier,
    nowMs: Long = System.currentTimeMillis(),
) {
    val haptics = LocalHaptics.current
    val matches = remember(stash.items, query) { stashMatches(stash.items, query).take(SHOWN) }
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier = modifier.padding(bottom = SikemuxSpace.s2),
    ) {
        if (matches.isEmpty()) {
            val words =
                if (stash.items.isEmpty()) {
                    "Nothing stashed. Share to Sikemux from any app to keep it here."
                } else {
                    "Nothing in the stash matches $query"
                }
            MenuItem(
                minHeight = 40.dp,
            ) { Text(words, style = SikemuxTheme.typography.meta, color = SikemuxTheme.palette.tertiary) }
        } else {
            matches.forEach { item ->
                MenuItem(
                    onClick = {
                        haptics.tabSwitch()
                        onPick(item)
                    },
                ) {
                    StashFace(item, size = 34.dp)
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            item.title,
                            style = SikemuxTheme.typography.row,
                            color = SikemuxTheme.palette.ink,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            item.note?.takeIf { it.isNotBlank() } ?: item.place(nowMs),
                            style = SikemuxTheme.typography.meta,
                            color = SikemuxTheme.palette.tertiary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun MenuItem(
    minHeight: Dp = 48.dp,
    onClick: (() -> Unit)? = null,
    content: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = minHeight)
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .let { if (onClick != null) it.clickable(role = Role.Button, onClick = onClick) else it }
                .padding(horizontal = SikemuxSpace.s2, vertical = 5.dp),
    ) { content() }
}

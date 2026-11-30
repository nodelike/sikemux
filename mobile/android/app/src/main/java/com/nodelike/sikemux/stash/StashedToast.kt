package com.nodelike.sikemux.stash

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

/**
 * Over the composer while its prompt goes into the stash, then with Undo to put it back. `stashed` is the new item's
 * id once the stash holds it, which `onUndo` gets.
 */
@Composable
fun StashedToast(
    stashed: String?,
    onUndo: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            modifier
                .padding(bottom = SikemuxSpace.s2)
                .height(36.dp)
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .semantics { liveRegion = LiveRegionMode.Polite }
                .padding(start = SikemuxSpace.s3, end = SikemuxSpace.s1),
    ) {
        if (stashed == null) {
            CircularProgressIndicator(color = palette.inkDim, strokeWidth = 1.5.dp, modifier = Modifier.size(13.dp))
            Text(
                "Stashing…",
                style = typography.meta,
                color = palette.secondary,
                modifier = Modifier.padding(end = SikemuxSpace.s2),
            )
        } else {
            BrandMark(PhoneIcons.Check, size = 13.dp, tint = palette.live)
            Text("Stashed", style = typography.meta, color = palette.secondary)
            Text(
                "Undo",
                style = typography.meta,
                color = palette.accent,
                modifier =
                    Modifier
                        .clip(RoundedCornerShape(SikemuxRadius.rowPress))
                        .clickable(role = Role.Button, onClickLabel = "Undo, put the prompt back") {
                            haptics.select()
                            onUndo(stashed)
                        }
                        .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1h),
            )
        }
    }
}

package com.nodelike.sikemux.chat.composer

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
internal fun NewChatWorktreeFooter(
    branch: String,
    checked: Boolean,
    enabled: Boolean,
    onToggle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val branchTint = if (checked) palette.accent else palette.tertiary
    val statusText = if (checked) "new worktree from $branch" else branch

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(start = 16.dp, end = 16.dp, top = 6.dp, bottom = 6.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            modifier = Modifier.weight(1f),
        ) {
            BrandMark(PhoneIcons.Git, size = 12.dp, tint = branchTint)
            Text(
                text = statusText,
                style = typography.mono(11f),
                color = branchTint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier =
                Modifier
                    .heightIn(min = 32.dp)
                    .alpha(if (enabled) 1f else 0.55f)
                    .clip(CircleShape)
                    .clickable(
                        enabled = enabled,
                        role = Role.Switch,
                        onClick = {
                            haptics.select()
                            onToggle()
                        },
                    )
                    .semantics {
                        contentDescription = "Worktree"
                        stateDescription = if (checked) "On" else "Off"
                    }
                    .padding(horizontal = 4.dp),
        ) {
            BrandMark(PhoneIcons.Git, size = 12.dp, tint = if (checked) palette.accent else palette.tertiary)
            Text(
                text = "Worktree",
                style = typography.ui(12f, FontWeight.Medium),
                color = if (checked) palette.ink else palette.tertiary,
                maxLines = 1,
            )
            WorktreeSlimSwitch(checked = checked)
        }
    }
}

@Composable
private fun WorktreeSlimSwitch(checked: Boolean) {
    val palette = SikemuxTheme.palette
    val duration = if (SikemuxTheme.reducedMotion) 0 else 160
    val track by animateColorAsState(
        targetValue = if (checked) palette.accent else palette.sunken,
        animationSpec = tween(duration),
        label = "worktreeTrack",
    )
    val border by animateColorAsState(
        targetValue = if (checked) palette.accent else palette.borderStrong,
        animationSpec = tween(duration),
        label = "worktreeBorder",
    )
    val thumbColor: Color by animateColorAsState(
        targetValue = if (checked) palette.ground else palette.tertiary,
        animationSpec = tween(duration),
        label = "worktreeThumbColor",
    )
    val thumbOffset by animateDpAsState(
        targetValue = if (checked) 19.dp else 3.dp,
        animationSpec = tween(duration),
        label = "worktreeThumbOffset",
    )

    Box(
        contentAlignment = Alignment.CenterStart,
        modifier =
            Modifier
                .width(34.dp)
                .height(18.dp)
                .clip(CircleShape)
                .background(track)
                .border(1.dp, border, CircleShape),
    ) {
        Box(
            modifier =
                Modifier
                    .offset(x = thumbOffset)
                    .size(12.dp)
                    .clip(CircleShape)
                    .background(thumbColor),
        )
    }
}

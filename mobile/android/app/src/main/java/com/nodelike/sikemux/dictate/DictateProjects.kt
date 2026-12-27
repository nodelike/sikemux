package com.nodelike.sikemux.dictate

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InsetActionRow
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.ResolvedDictationTarget

private val CHOICES_MAX = 240.dp

/** Names the project the words are going to; a tap opens the others under it while the microphone keeps listening. */
@Composable
internal fun ProjectPill(
    target: ResolvedDictationTarget?,
    open: Boolean,
    enabled: Boolean,
    onToggle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val name = target?.projectName?.ifBlank { null } ?: "Finding your project…"
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        modifier =
            Modifier
                .clip(CircleShape)
                .border(1.dp, palette.border, CircleShape)
                .background(palette.raised)
                .clickable(enabled = enabled, role = Role.Button) {
                    haptics.select()
                    onToggle()
                }.semantics { contentDescription = "Project: $name. Tap to change" }
                .heightIn(min = 40.dp)
                .padding(horizontal = SikemuxSpace.s3h),
    ) {
        Text(
            text = name,
            style = SikemuxTheme.typography.ui(14f),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
        )
        if (enabled) {
            BrandMark(
                PhoneIcons.Chevron,
                size = 13.dp,
                tint = palette.tertiary,
                modifier = Modifier.rotate(if (open) -90f else 90f),
            )
        }
    }
}

@Composable
internal fun ProjectChoices(
    projects: List<ResolvedDictationTarget>,
    current: ResolvedDictationTarget?,
    onPick: (ResolvedDictationTarget) -> Unit,
) {
    val haptics = LocalHaptics.current
    InsetCard {
        Column(Modifier.fillMaxWidth().heightIn(max = CHOICES_MAX).verticalScroll(rememberScrollState())) {
            projects.forEachIndexed { index, project ->
                if (index > 0) InsetDivider(insetStart = SikemuxSpace.s3h)
                ProjectChoice(
                    title = project.projectName,
                    detail = project.hostName,
                    chosen = project.core == current?.core && project.projectId == current.projectId,
                    onClick = {
                        haptics.select()
                        onPick(project)
                    },
                )
            }
        }
    }
}

@Composable
internal fun ProjectChoice(
    title: String,
    detail: String,
    chosen: Boolean,
    onClick: () -> Unit,
) {
    InsetActionRow(
        title = title,
        onClick = onClick,
        detail = { RowDetail(detail) },
        end = {
            if (chosen) BrandMark(PhoneIcons.Check, size = 16.dp, tint = SikemuxTheme.palette.ink)
        },
    )
}

@Composable
internal fun RowDetail(text: String) {
    Text(text = text, style = SikemuxTheme.typography.ui(12f), color = SikemuxTheme.palette.tertiary)
}

package com.nodelike.sikemux.settings

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AttentionPolicy
import com.nodelike.sikemux.core.AttentionStateView
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PlaybookGraduationCandidate
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.InsetSectionLabel
import com.nodelike.sikemux.design.InsetSwitchRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PlaybookSheet(
    hub: Hub,
    core: String,
    projectPath: String?,
    onClose: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val project =
        remember(hub, core, projectPath) {
            projectPath ?: hub.snapshots.value[core]?.view?.workspace?.projects?.firstOrNull()?.path
        }
    val sheet = remember(hub, core, project) { PlaybookSheetState(hub, core, project) }
    LaunchedEffect(sheet) { sheet.refresh() }

    SikemuxSheet(onDismissRequest = onClose) {
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(bottom = SikemuxSpace.s4),
        ) {
            PlaybookSheetHeader(sheet.status, sheet.problem, sheet.unsupported)
            val current = sheet.attention.takeUnless { sheet.unsupported } ?: return@Column
            PlaybookAttentionSection(
                current = current,
                onUpdatePolicy = { feedback, transform -> scope.launch { sheet.updatePolicy(feedback, transform) } },
                onReleaseDeck = { scope.launch { sheet.releaseDeck() } },
            )
            PlaybookGraduationSection(
                candidates = sheet.playbook?.graduationCandidates.orEmpty(),
                onDecide = { candidate, approve -> scope.launch { sheet.decide(candidate, approve) } },
            )
        }
    }
}

@Composable
private fun PlaybookSheetHeader(
    statusBanner: String?,
    problem: String?,
    unsupported: Boolean,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Text(
        text = "Attention and Playbook",
        style = typography.ui(18f, FontWeight.SemiBold),
        color = palette.ink,
        modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
    )
    statusBanner?.let {
        Text(
            text = it,
            style = typography.meta,
            color = palette.live,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
        )
    }
    problem?.let {
        Text(
            text = it,
            style = typography.meta,
            color = palette.danger,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
        )
    }
    if (unsupported) {
        Text(
            text = "Update Sikemux on this host to manage Attention and Playbook from mobile.",
            style = typography.body,
            color = palette.secondary,
            modifier = Modifier.padding(SikemuxSpace.s2),
        )
    }
}

@Composable
private fun PlaybookAttentionSection(
    current: AttentionStateView,
    onUpdatePolicy: (String, (AttentionPolicy) -> AttentionPolicy) -> Unit,
    onReleaseDeck: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val policy = current.snapshot.policy
    InsetSectionLabel(text = "Attention", first = true)
    InsetCard {
        DecisionDecksRow(
            windows = policy.deckWindowsMin.orEmpty(),
            queued = current.snapshot.deckQueued ?: 0L,
            onToggleWindow = { min ->
                onUpdatePolicy("Updated deck schedule") { p ->
                    val now = p.deckWindowsMin.orEmpty()
                    val updated = if (min in now) now - min else (now + min).sorted()
                    p.copy(deckWindowsMin = updated)
                }
            },
            onReleaseDeck = onReleaseDeck,
        )
        InsetDivider()
        InsetSwitchRow(
            title = "Quiet hours",
            checked = policy.quietHoursEnabled == true,
            onCheckedChange = { on ->
                onUpdatePolicy(if (on) "Quiet hours on" else "Quiet hours off") { it.copy(quietHoursEnabled = on) }
            },
            icon = { BrandMark(PhoneIcons.Clock, size = 18.dp, tint = palette.secondary) },
            detail = {
                val start = formatMinutesOfDay(policy.quietHoursStartMin ?: 22 * 60L)
                val end = formatMinutesOfDay(policy.quietHoursEndMin ?: 8 * 60L)
                Text(text = "$start to $end", style = typography.meta, color = palette.tertiary)
            },
        )
        InsetDivider()
        DailyCapRow(
            cap = policy.dailyTasteCap ?: 12L,
            today = current.snapshot.tasteToday ?: 0L,
            onChange = { next -> onUpdatePolicy("Daily cap set to $next") { it.copy(dailyTasteCap = next) } },
        )
    }
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s2),
    ) {
        Text(text = "Always rings:", style = typography.meta, color = palette.tertiary)
        listOf("Money", "Access", "Production").forEach { tag ->
            Text(
                text = tag,
                style = typography.ui(11.5f, FontWeight.Medium),
                color = palette.warn,
                modifier =
                    Modifier
                        .clip(RoundedCornerShape(SikemuxRadius.chip))
                        .background(palette.warn.copy(alpha = 0.14f))
                        .padding(horizontal = 7.dp, vertical = 2.dp),
            )
        }
    }
}

@Composable
private fun PlaybookGraduationSection(
    candidates: List<PlaybookGraduationCandidate>,
    onDecide: (PlaybookGraduationCandidate, Boolean) -> Unit,
) {
    if (candidates.isEmpty()) return
    InsetSectionLabel(text = "Trust graduation")
    InsetCard {
        candidates.forEachIndexed { index, candidate ->
            if (index > 0) InsetDivider()
            GraduationCandidateRow(
                candidate = candidate,
                onApprove = { onDecide(candidate, true) },
                onDismiss = { onDecide(candidate, false) },
            )
        }
    }
}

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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AttentionPolicy
import com.nodelike.sikemux.core.AttentionStateView
import com.nodelike.sikemux.core.DismissGraduationCallParams
import com.nodelike.sikemux.core.FlushDeckParams
import com.nodelike.sikemux.core.GraduateRuleCallParams
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.PlaybookCallParams
import com.nodelike.sikemux.core.PlaybookCalls
import com.nodelike.sikemux.core.PlaybookGraduationCandidate
import com.nodelike.sikemux.core.PlaybookSnapshot
import com.nodelike.sikemux.core.ReleaseBundleParams
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.isUnsupportedHostCall
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.InsetSectionLabel
import com.nodelike.sikemux.design.InsetSwitchRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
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
    var state by remember(core) { mutableStateOf<AttentionStateView?>(null) }
    var playbook by remember(core, projectPath) { mutableStateOf<PlaybookSnapshot?>(null) }
    var statusBanner by remember { mutableStateOf<String?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }
    var unsupported by remember { mutableStateOf(false) }

    val activeProject =
        remember(hub, core, projectPath) {
            projectPath ?: hub.snapshots.value[core]?.view?.workspace?.projects?.firstOrNull()?.path
        }

    suspend fun refreshAll() {
        val connection = hub.live(core).connection ?: return
        runCatching { connection.call(PhoneCall.AttentionState) }
            .onSuccess {
                state = it
                problem = null
            }.onFailure { err ->
                if (isUnsupportedHostCall(err)) unsupported = true else problem = problemOf(err)
            }
        if (activeProject != null) {
            runCatching { connection.call(PlaybookCalls.Read, PlaybookCallParams(activeProject)) }
                .onSuccess { playbook = it }
        }
    }

    LaunchedEffect(core, activeProject) { refreshAll() }

    fun updatePolicy(
        feedback: String,
        transform: (AttentionPolicy) -> AttentionPolicy,
    ) {
        val current = state?.snapshot?.policy ?: return
        val next = transform(current)
        val connection = hub.live(core).connection ?: return
        Haptics.select()
        state = state?.copy(snapshot = state!!.snapshot.copy(policy = next))
        scope.launch {
            runCatching { connection.call(PhoneCall.SetAttentionPolicy, next) }
                .onSuccess { updated ->
                    state = updated
                    statusBanner = feedback
                    problem = null
                }.onFailure { err ->
                    state = state?.copy(snapshot = state!!.snapshot.copy(policy = current))
                    problem = problemOf(err)
                    Haptics.errorReject()
                }
        }
    }

    SikemuxSheet(onDismissRequest = onClose) {
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(bottom = SikemuxSpace.s4),
        ) {
            PlaybookSheetHeader(statusBanner = statusBanner, problem = problem, unsupported = unsupported)
            val current = if (unsupported) null else state
            if (current == null) return@Column
            PlaybookAttentionSection(
                current = current,
                onUpdatePolicy = ::updatePolicy,
                onReleaseDeck = {
                    val connection = hub.live(core).connection ?: return@PlaybookAttentionSection
                    scope.launch {
                        runCatching {
                            connection.call(PhoneCall.FlushDecisionDeck, FlushDeckParams(activeProject, false))
                        }.onSuccess { res ->
                            statusBanner = "Released ${res.released} asks from deck"
                            Haptics.askApprove()
                            refreshAll()
                        }.onFailure { err ->
                            problem = problemOf(err)
                            Haptics.errorReject()
                        }
                    }
                },
            )
            PlaybookOutboundSection(
                current = current,
                onReleaseBundle = { id, target ->
                    val connection = hub.live(core).connection ?: return@PlaybookOutboundSection
                    scope.launch {
                        runCatching {
                            connection.call(PhoneCall.ReleaseOutboundBundle, ReleaseBundleParams(id, false))
                        }.onSuccess {
                            statusBanner = "Released $target"
                            refreshAll()
                        }
                    }
                },
            )
            PlaybookGraduationSection(
                candidates = playbook?.graduationCandidates.orEmpty(),
                onDecide = { candidate, approve ->
                    val connection = hub.live(core).connection ?: return@PlaybookGraduationSection
                    val proj = activeProject ?: return@PlaybookGraduationSection
                    scope.launch {
                        decideGraduation(connection, proj, candidate, approve).onSuccess { updated ->
                            playbook = updated
                            statusBanner = if (approve) "Graduated rule to Playbook" else "Dismissed offer"
                            if (approve) Haptics.askApprove()
                        }
                    }
                },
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

private suspend fun decideGraduation(
    connection: uniffi.sikemux_mobile.ConnectionInterface,
    project: String,
    candidate: PlaybookGraduationCandidate,
    approve: Boolean,
): Result<PlaybookSnapshot> =
    if (approve) {
        runCatching {
            connection.call(
                PlaybookCalls.Graduate,
                GraduateRuleCallParams(project, candidate.id, candidate.proposedRule),
            )
        }
    } else {
        runCatching {
            connection.call(
                PlaybookCalls.DismissGraduation,
                DismissGraduationCallParams(project, candidate.id),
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
        InsetSwitchRow(
            title = "Seen for me",
            checked = policy.autoFoldLook == true,
            onCheckedChange = { on ->
                onUpdatePolicy(if (on) "Auto-folding Look asks" else "Showing Look asks") { it.copy(autoFoldLook = on) }
            },
            icon = { BrandMark(PhoneIcons.Eye, size = 18.dp, tint = palette.secondary) },
            detail = {
                Text(
                    text = "Folds low-stakes Look updates into your digest.",
                    style = typography.meta,
                    color = palette.tertiary,
                )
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
private fun PlaybookOutboundSection(
    current: AttentionStateView,
    onReleaseBundle: (id: String, target: String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val rules = current.outbound.rules.orEmpty()
    val bundled = current.outbound.bundled.orEmpty()
    if (rules.isEmpty() && bundled.isEmpty()) return
    InsetSectionLabel(text = "Outbound limits")
    InsetCard {
        rules.forEachIndexed { index, rule ->
            if (index > 0) InsetDivider()
            OutboundRuleRow(rule)
        }
        bundled.forEach { item ->
            InsetDivider()
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                modifier = Modifier.fillMaxWidth().padding(SikemuxSpace.s3),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(text = item.target, style = typography.ui(14f, FontWeight.Medium), color = palette.ink)
                    Text(
                        text = item.summary,
                        style = typography.meta,
                        color = palette.tertiary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                SikemuxChip(title = "Release", primary = true, onClick = { onReleaseBundle(item.id, item.target) })
            }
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

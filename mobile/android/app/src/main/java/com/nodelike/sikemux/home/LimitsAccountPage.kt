package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.LimitAccount
import com.nodelike.sikemux.core.LimitReading
import com.nodelike.sikemux.core.LimitReset
import com.nodelike.sikemux.core.ResetKind
import com.nodelike.sikemux.core.UsageWindow
import com.nodelike.sikemux.core.limitRefillsAt
import com.nodelike.sikemux.core.limitRefillsIn
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot
import com.nodelike.sikemux.design.WorkingSquares

private const val WEEK_MS = 7 * 86_400_000L
private const val HALF_TURN = 180f
private val USED_COLUMN = 50.dp
private val REFILLS_COLUMN = 158.dp
private val CLOCK_WIDTH = 92.dp

@Immutable
internal data class LimitsAccountActions(
    val onBack: () -> Unit,
    val onUse: (ResetKind) -> Unit,
    val onUndo: () -> Unit,
)

@Immutable
private data class LimitLine(
    val name: String,
    val window: UsageWindow,
)

private fun linesOf(account: LimitAccount): List<LimitLine> =
    buildList {
        account.session?.let { add(LimitLine("Session", it)) }
        account.week?.let { add(LimitLine("Week", it)) }
        account.scopes.forEach { scope ->
            scope.session?.let { add(LimitLine("${scope.name} · 5h", it)) }
            scope.week?.let {
                val named = scope.session != null || it.scope != null
                add(LimitLine(if (named) "${scope.name} · week" else scope.name, it))
            }
        }
    }

/** One account's plan: every limit with when it refills, and the resets it has left. */
@Composable
internal fun LimitsAccountPage(
    account: LimitAccount,
    reset: LimitReset?,
    nowMs: Long,
    actions: LimitsAccountActions,
    refresh: @Composable () -> Unit,
) {
    val mine = reset?.takeIf { it.account == account.id }
    Column(modifier = Modifier.fillMaxWidth()) {
        Row(
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            BackToAccounts(actions.onBack)
            refresh()
        }
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .weight(1f, fill = false)
                    .verticalScroll(rememberScrollState())
                    .padding(top = SikemuxSpace.s1, bottom = SikemuxSpace.s4),
        ) {
            AccountIdentity(account)
            if (account.hasLimits) LimitsTable(account, nowMs) else AccountNothing(account)
            account.usage.problem?.takeIf(String::isNotBlank)?.let { problem ->
                Text(
                    text = problem,
                    style = SikemuxTheme.typography.ui(12.5f),
                    color = SikemuxTheme.palette.tertiary,
                    modifier = Modifier.padding(top = SikemuxSpace.s2),
                )
            }
        }
        if (account.resets.isNotEmpty() || mine != null) {
            LimitsResets(account, mine, resetBusy = reset?.busy == true, nowMs = nowMs, actions = actions)
        }
    }
}

@Composable
private fun BackToAccounts(onBack: () -> Unit) {
    val ink = SikemuxTheme.palette.secondary
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    role = Role.Button,
                    onClick = onBack,
                ).defaultMinSize(minHeight = 48.dp),
    ) {
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 14.dp,
            tint = ink,
            modifier = Modifier.graphicsLayer { rotationZ = HALF_TURN },
        )
        Text(text = "All accounts", style = SikemuxTheme.typography.ui(14f), color = ink)
    }
}

@Composable
private fun AccountIdentity(account: LimitAccount) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier = Modifier.padding(bottom = 18.dp).semantics(mergeDescendants = true) { },
    ) {
        PhoneIcons.agentMark(account.provider)?.let { BrandMark(vector = it, size = 24.dp, tint = palette.ink) }
        Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s0)) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = account.agent,
                    style = typography.ui(16f, FontWeight.SemiBold),
                    color = palette.ink,
                    maxLines = 1,
                )
                (account.usage.usage?.tier ?: account.usage.usage?.plan)
                    ?.takeIf(String::isNotBlank)
                    ?.let { TierPill(it) }
            }
            account.signIn?.let {
                Text(
                    text = it,
                    style = typography.ui(13f),
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (account.startsHere) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.padding(top = SikemuxSpace.s0),
                ) {
                    StatusDot(color = palette.accent, size = 6.dp)
                    Text(text = "New chats start here", style = typography.ui(12.5f), color = palette.secondary)
                }
            }
        }
    }
}

@Composable
private fun TierPill(tier: String) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .height(18.dp)
                .background(palette.raised, shape)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = SikemuxSpace.s1h),
    ) {
        Text(
            text = tier,
            style = SikemuxTheme.typography.ui(11f, FontWeight.Medium),
            color = palette.secondary,
            maxLines = 1,
        )
    }
}

@Composable
private fun LimitsTable(
    account: LimitAccount,
    nowMs: Long,
) {
    val lines = remember(account) { linesOf(account) }
    Row(modifier = Modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s1h).clearAndSetSemantics { }) {
        LimitCaps("LIMITS", Modifier.weight(1f), align = TextAlign.Start)
        LimitCaps("USED", Modifier.width(USED_COLUMN))
        LimitCaps("REFILLS", Modifier.width(REFILLS_COLUMN))
    }
    lines.forEach { line -> LimitLineRow(line.name, account.reading(line.window, nowMs), nowMs) }
}

@Composable
private fun LimitLineRow(
    name: String,
    reading: LimitReading,
    nowMs: Long,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val note = typography.ui(12.5f).copy(fontFeatureSettings = "tnum")
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 36.dp)
                .semantics(mergeDescendants = true) { },
    ) {
        Text(
            text = name,
            style = typography.ui(14f),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        when (reading) {
            is LimitReading.Used -> {
                LimitPercent(reading.percent)
                RefillsCell {
                    reading.refillsAtMs?.let { at ->
                        if (at - nowMs < WEEK_MS) {
                            Text(limitRefillsIn(at, nowMs), style = note, color = palette.secondary, maxLines = 1)
                        }
                        Text(
                            text = limitRefillsAt(at, nowMs),
                            style = note,
                            color = palette.tertiary,
                            textAlign = TextAlign.End,
                            maxLines = 1,
                            modifier = Modifier.widthIn(min = CLOCK_WIDTH),
                        )
                    }
                }
            }
            LimitReading.Refilling -> {
                LimitPercent(0.0)
                RefillsCell { WorkingSquares() }
            }
            is LimitReading.Old ->
                Text(
                    text = if (reading.age.isEmpty()) "not read yet" else "last read ${reading.age} ago",
                    style = note,
                    color = palette.tertiary,
                )
        }
    }
}

@Composable
private fun RefillsCell(content: @Composable () -> Unit) {
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2, Alignment.End),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.width(REFILLS_COLUMN),
    ) { content() }
}

package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentNotice
import com.nodelike.sikemux.core.ChiefWeek
import com.nodelike.sikemux.core.ClosedCard
import com.nodelike.sikemux.core.DecidedLine
import com.nodelike.sikemux.core.GoalMarker
import com.nodelike.sikemux.core.KeptRule
import com.nodelike.sikemux.core.OverruledDecision
import com.nodelike.sikemux.core.RuleChange
import com.nodelike.sikemux.core.SliceState
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@Composable
private fun DecisionLineLayout(
    icon: ImageVector,
    head: String,
    action: String?,
    sending: Boolean,
    onAction: () -> Unit,
    quote: String?,
    why: String?,
    refused: String?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var expanded by remember(head, quote, why) { mutableStateOf(false) }
    val nonEmptyQuote = quote?.takeIf { it.isNotEmpty() }
    val nonEmptyWhy = why?.takeIf { it.isNotEmpty() }
    val summary = nonEmptyQuote?.let(ChiefNoticeWords::quoted) ?: nonEmptyWhy

    Column(
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .then(if (summary != null) Modifier.clickable { expanded = !expanded } else Modifier)
                .padding(vertical = 6.dp),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            BrandMark(vector = icon, size = 12.dp, tint = palette.tertiary)
            Text(text = head, style = typography.ui(13f), color = palette.tertiary, maxLines = 1)
            if (expanded) {
                Spacer(modifier = Modifier.weight(1f))
            } else if (summary != null) {
                Text(
                    text = "· $summary",
                    style = typography.ui(13f),
                    color = if (nonEmptyQuote != null) palette.ink else palette.tertiary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
            }
            if (action != null) {
                if (!expanded) Text(text = "·", style = typography.ui(13f), color = palette.tertiary)
                Text(
                    text = action,
                    style = typography.ui(13f, FontWeight.Medium),
                    color = palette.ink,
                    maxLines = 1,
                    modifier =
                        Modifier
                            .alpha(if (sending) 0.5f else 1f)
                            .then(if (!sending) Modifier.clickable(onClick = onAction) else Modifier),
                )
            }
        }
        if (expanded && nonEmptyQuote != null) {
            Text(text = ChiefNoticeWords.quoted(nonEmptyQuote), style = typography.ui(13.5f), color = palette.ink)
        }
        if (expanded && nonEmptyWhy != null) {
            Text(text = nonEmptyWhy, style = typography.ui(12.5f), color = palette.tertiary)
        }
        if (!refused.isNullOrEmpty()) {
            Text(text = refused, style = typography.ui(12.5f), color = palette.danger)
        }
    }
}

@Composable
internal fun AgentDecidedRow(
    decided: DecidedLine,
    ctx: TranscriptRowContext,
) {
    val scope = rememberCoroutineScope()
    var sending by remember(decided.decision) { mutableStateOf(false) }
    var refused by remember(decided.decision) { mutableStateOf<String?>(null) }
    val act = ctx.onOverruleDecision
    DecisionLineLayout(
        icon = PhoneIcons.Check,
        head = ChiefNoticeWords.DECIDED,
        action = if (ctx.canAct && act != null) ChiefNoticeWords.OVERRULE else null,
        sending = sending,
        onAction = {
            if (sending || act == null) return@DecisionLineLayout
            Haptics.tabSwitch()
            sending = true
            refused = null
            scope.launch {
                try {
                    act(decided)
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    refused = problemOf(error)
                } finally {
                    sending = false
                }
            }
        },
        quote = decided.text,
        why = decided.why,
        refused = refused,
    )
}

@Composable
internal fun OverruledDecisionRow(
    overruled: OverruledDecision,
    ctx: TranscriptRowContext,
) {
    val scope = rememberCoroutineScope()
    var sending by remember(overruled.decision, overruled.undone) { mutableStateOf(false) }
    var refused by remember(overruled.decision, overruled.undone) { mutableStateOf<String?>(null) }
    val act = ctx.onUndoOverrule
    val canUndo = ctx.canAct && act != null && overruled.undone != true && overruled.stoppedAuto != true
    DecisionLineLayout(
        icon = PhoneIcons.Reply,
        head = ChiefNoticeWords.overruledHead(overruled),
        action = if (canUndo) ChiefNoticeWords.UNDO else null,
        sending = sending,
        onAction = {
            if (sending || act == null) return@DecisionLineLayout
            Haptics.tabSwitch()
            sending = true
            refused = null
            scope.launch {
                try {
                    act(overruled)
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    refused = problemOf(error)
                } finally {
                    sending = false
                }
            }
        },
        quote = overruled.text,
        why = ChiefNoticeWords.overruledWhy(overruled),
        refused = refused,
    )
}

@Composable
internal fun ClosedCardRow(
    closed: ClosedCard,
    ctx: TranscriptRowContext,
) {
    val scope = rememberCoroutineScope()
    var sending by remember(closed.card, closed.reopened) { mutableStateOf(false) }
    var refused by remember(closed.card, closed.reopened) { mutableStateOf<String?>(null) }
    val act = ctx.onReopenCard
    val canUndo = ctx.canAct && act != null && closed.reopened != true
    DecisionLineLayout(
        icon = PhoneIcons.Check,
        head = ChiefNoticeWords.closedHead(closed),
        action = if (canUndo) ChiefNoticeWords.UNDO else null,
        sending = sending,
        onAction = {
            if (sending || act == null) return@DecisionLineLayout
            Haptics.tabSwitch()
            sending = true
            refused = null
            scope.launch {
                try {
                    act(closed)
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    refused = problemOf(error)
                } finally {
                    sending = false
                }
            }
        },
        quote = "#${closed.card} ${closed.title}",
        why = ChiefNoticeWords.checkPassed(closed.commit),
        refused = refused,
    )
}

@Composable
internal fun ChiefWeekRow(week: ChiefWeek) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier.fillMaxWidth().padding(vertical = 10.dp),
    ) {
        Text(text = ChiefNoticeWords.weekCame(week.to), style = typography.ui(12f), color = palette.tertiary)
        Text(text = ChiefNoticeWords.weekCount(week), style = typography.ui(14.5f), color = palette.ink)
    }
}

@Composable
internal fun RuleChangeRow(line: RuleChange) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val (head, tail) = remember(line) { ChiefNoticeWords.ruleChange(line) }
    val rule = ChiefNoticeWords.quoted(line.text)
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(vertical = 6.dp),
    ) {
        BrandMark(vector = PhoneIcons.Check, size = 12.dp, tint = palette.tertiary)
        Text(text = head, style = typography.ui(13f), color = palette.tertiary)
        Text(
            text = "· $rule",
            style = typography.ui(13f),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
        )
        if (tail != null) {
            Text(text = "· $tail", style = typography.ui(13f), color = palette.tertiary)
        }
    }
}

@Composable
internal fun KeptRuleRow(rule: KeptRule) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val head = remember(rule) { ChiefNoticeWords.keptRuleHead(rule) }
    val words = rule.words?.takeIf { it.isNotBlank() && rule.sensitive != true }
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
    ) {
        BrandMark(
            vector = if (rule.sensitive == true) PhoneIcons.Lock else PhoneIcons.Book,
            size = 12.dp,
            tint = palette.tertiary,
        )
        Text(text = head, style = typography.ui(12.5f), color = palette.tertiary)
        if (words != null) {
            Text(
                text = "· $words",
                style = typography.ui(12.5f),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
        }
    }
}

@Composable
internal fun GoalMarkerRow(
    notice: AgentNotice,
    goal: GoalMarker,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val (state, word) = ChiefNoticeWords.goalSaid(goal)
    val name = goal.name?.takeIf { it.isNotEmpty() } ?: notice.title
    val progress = ChiefNoticeWords.goalProgress(goal)
    val steps = goal.steps.orEmpty()
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().heightIn(min = 34.dp).padding(vertical = 6.dp),
    ) {
        GoalStateDot(state = state, palette = palette)
        Text(text = word, style = typography.ui(12.5f, FontWeight.SemiBold), color = state.ink(palette))
        Text(
            text = name,
            style = typography.ui(12.5f),
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (steps.isNotEmpty()) {
            GoalStepsStrip(steps = steps, palette = palette)
        }
        if (progress != null) {
            Text(text = progress, style = typography.ui(12.5f), color = palette.tertiary)
        }
        val took = goal.took
        if (took != null && took >= 1000L) {
            Text(text = ChatWords.duration(took.toDouble()), style = typography.ui(11.5f), color = palette.inkFaint)
        }
    }
}

private fun SliceState.ink(palette: SikemuxPalette): Color =
    when (this) {
        SliceState.DONE, SliceState.MOVING -> palette.live
        SliceState.NEEDS_YOU -> palette.warn
        SliceState.FAILED -> palette.danger
        else -> palette.tertiary
    }

@Composable
private fun GoalStateDot(
    state: SliceState,
    palette: SikemuxPalette,
) {
    val ink = state.ink(palette)
    Box(contentAlignment = Alignment.Center, modifier = Modifier.size(14.dp)) {
        Canvas(modifier = Modifier.size(8.dp)) {
            when (state) {
                SliceState.MOVING -> drawCircle(color = ink, style = Stroke(width = 1.5.dp.toPx()))
                SliceState.WAITING ->
                    drawCircle(
                        color = ink,
                        style =
                            Stroke(
                                width = 1.dp.toPx(),
                                pathEffect = PathEffect.dashPathEffect(floatArrayOf(2.dp.toPx(), 1.5.dp.toPx())),
                            ),
                    )
                else -> drawCircle(color = ink)
            }
        }
    }
}

@Composable
private fun GoalStepsStrip(
    steps: List<SliceState>,
    palette: SikemuxPalette,
) {
    val widthDp = minOf(96f, steps.size * 14f + (steps.size - 1) * 3f).dp
    Row(horizontalArrangement = Arrangement.spacedBy(3.dp), modifier = Modifier.width(widthDp)) {
        steps.forEach { step ->
            val color =
                when (step) {
                    SliceState.DONE -> palette.live
                    SliceState.MOVING -> palette.live.copy(alpha = 0.45f)
                    SliceState.NEEDS_YOU -> palette.warn
                    SliceState.FAILED -> palette.danger
                    else -> palette.inkFaint.copy(alpha = 0.4f)
                }
            Box(modifier = Modifier.weight(1f).height(4.dp).clip(RoundedCornerShape(2.dp)).background(color))
        }
    }
}

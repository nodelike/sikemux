package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.LimitAccount
import com.nodelike.sikemux.core.LimitReading
import com.nodelike.sikemux.core.LimitScope
import com.nodelike.sikemux.core.LimitSignal
import com.nodelike.sikemux.core.UsageWindow
import com.nodelike.sikemux.core.limitRefillsIn
import com.nodelike.sikemux.core.limitSignalFor
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot
import com.nodelike.sikemux.design.WorkingSquares
import kotlin.math.roundToInt

private const val SMALL_SQUARES = 0.75f
private val PRESS_BLEED = 8.dp

/** One account: its agent over the email it is signed in with, then its session and week. */
@Composable
internal fun LimitRow(
    account: LimitAccount,
    nowMs: Long,
    onOpen: () -> Unit,
) {
    // A plan with neither session nor week shows its first other limit in their places.
    val standIn = account.scopes.firstOrNull().takeIf { account.session == null && account.week == null }
    val session = standIn?.session ?: account.session
    val week = standIn?.week ?: account.week
    val spoken = remember(account, nowMs) { spokenLimits(account, session, week, nowMs) }
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val pressGround = SikemuxTheme.palette.active

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 54.dp)
                .drawBehind {
                    if (!pressed) return@drawBehind
                    val bleed = PRESS_BLEED.toPx()
                    drawRoundRect(
                        color = pressGround,
                        topLeft = Offset(-bleed, 0f),
                        size = Size(size.width + bleed * 2, size.height),
                        cornerRadius = CornerRadius(SikemuxRadius.control.toPx()),
                    )
                }.clickable(
                    interactionSource = interaction,
                    indication = null,
                    role = Role.Button,
                    onClick = onOpen,
                ).semantics(mergeDescendants = true) { contentDescription = spoken }
                .padding(vertical = SikemuxSpace.s2),
    ) {
        AccountMark(account)
        AccountName(account, standIn?.name, Modifier.weight(1f))
        if (account.hasLimits) {
            LimitCells(account, session, week, tightElsewhere(account, standIn, nowMs), nowMs)
        } else {
            AccountNothing(account)
        }
    }
}

/** Whether a limit the columns leave out is nearly used up. */
private fun tightElsewhere(
    account: LimitAccount,
    standIn: LimitScope?,
    nowMs: Long,
): Boolean =
    account.scopes.any { scope ->
        scope != standIn &&
            listOfNotNull(scope.session, scope.week)
                .any { limitSignalFor(account.used(it, nowMs)) == LimitSignal.Danger }
    }

private fun spokenLimits(
    account: LimitAccount,
    session: UsageWindow?,
    week: UsageWindow?,
    nowMs: Long,
): String =
    listOfNotNull(
        listOfNotNull(account.agent, account.signIn).joinToString(" "),
        account.nothing.takeIf { !account.hasLimits },
        session?.let { "session ${account.used(it, nowMs).roundToInt()} percent used" },
        week?.let { "week ${account.used(it, nowMs).roundToInt()} percent used" },
        "new chats start here".takeIf { account.startsHere && account.hasLimits },
    ).joinToString(", ")

@Composable
private fun AccountMark(account: LimitAccount) {
    val palette = SikemuxTheme.palette
    Box(modifier = Modifier.size(20.dp).clearAndSetSemantics { }) {
        PhoneIcons.agentMark(account.provider)?.let { BrandMark(vector = it, size = 20.dp, tint = palette.ink) }
        if (account.startsHere && account.hasLimits) {
            Box(
                modifier =
                    Modifier
                        .align(Alignment.BottomEnd)
                        .offset(x = 3.5.dp, y = 3.5.dp)
                        .background(palette.overlay, CircleShape)
                        .padding(1.5.dp),
            ) {
                StatusDot(color = palette.accent, size = 6.dp)
            }
        }
    }
}

@Composable
private fun AccountName(
    account: LimitAccount,
    standIn: String?,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(verticalArrangement = Arrangement.spacedBy(1.dp), modifier = modifier.clearAndSetSemantics { }) {
        Text(
            text = account.agent,
            style = typography.ui(14.5f, FontWeight.Medium),
            color = if (account.usage.signedIn) palette.ink else palette.secondary,
            maxLines = 1,
        )
        account.signIn?.let { signIn ->
            Text(
                text = signIn,
                style = typography.ui(12f),
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        standIn?.let { name ->
            Text(
                text = name,
                style = typography.ui(11.5f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun LimitCells(
    account: LimitAccount,
    session: UsageWindow?,
    week: UsageWindow?,
    tightElsewhere: Boolean,
    nowMs: Long,
) {
    val danger = SikemuxTheme.palette.danger
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.clearAndSetSemantics { },
    ) {
        LimitCell(session?.let { account.reading(it, nowMs) }, nowMs)
        Box {
            LimitCell(week?.let { account.reading(it, nowMs) }, nowMs)
            if (tightElsewhere) {
                StatusDot(color = danger, size = 5.dp, modifier = Modifier.offset(x = 6.dp, y = 7.dp))
            }
        }
    }
}

/** One limit in its column: how much of it is used, over how long until it refills. */
@Composable
private fun LimitCell(
    reading: LimitReading?,
    nowMs: Long,
) {
    val palette = SikemuxTheme.palette
    Column(
        horizontalAlignment = Alignment.End,
        verticalArrangement = Arrangement.spacedBy(1.dp),
        modifier = Modifier.width(LimitColumn),
    ) {
        when (reading) {
            is LimitReading.Used -> {
                LimitPercent(reading.percent)
                CellNote(reading.refillsAtMs?.let { limitRefillsIn(it, nowMs) } ?: " ")
            }
            LimitReading.Refilling -> {
                LimitPercent(0.0)
                WorkingSquares(
                    modifier =
                        Modifier.graphicsLayer {
                            scaleX = SMALL_SQUARES
                            scaleY = SMALL_SQUARES
                            transformOrigin = TransformOrigin(1f, 0.5f)
                        },
                )
            }
            is LimitReading.Old -> {
                Dash(palette.tertiary)
                CellNote(reading.age)
            }
            null -> {
                Dash(palette.inkFaint)
                CellNote(" ")
            }
        }
    }
}

@Composable
private fun Dash(color: Color) {
    Text(text = "–", style = SikemuxTheme.typography.ui(14.5f), color = color)
}

@Composable
private fun CellNote(text: String) {
    Text(
        text = text,
        style = SikemuxTheme.typography.ui(11.5f).copy(fontFeatureSettings = "tnum"),
        color = SikemuxTheme.palette.tertiary,
        maxLines = 1,
        softWrap = false,
    )
}

/** Why an account has no limits to show. */
@Composable
internal fun AccountNothing(account: LimitAccount) {
    val palette = SikemuxTheme.palette
    Text(
        text = account.nothing,
        style =
            SikemuxTheme.typography.ui(12.5f, if (account.isInactive) FontWeight.Medium else FontWeight.Normal),
        color = if (account.isInactive) palette.warn else palette.tertiary,
        maxLines = 1,
    )
}

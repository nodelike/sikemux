package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentNames
import com.nodelike.sikemux.core.AgentNeed
import com.nodelike.sikemux.core.ChatAccounts
import com.nodelike.sikemux.core.ChatConnection
import com.nodelike.sikemux.core.ChatFailure
import com.nodelike.sikemux.core.FailureKind
import com.nodelike.sikemux.core.QueuedMessage
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith

@Composable
fun QueuedMessagesFooter(held: List<QueuedMessage>) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val bubbleColor = palette.accent.mixedWith(palette.ink, 0.25f).mixedWith(palette.sunken, 0.1f)
    Column(
        horizontalAlignment = Alignment.End,
        modifier = Modifier.fillMaxWidth().padding(top = 20.dp, bottom = 10.dp),
    ) {
        held.forEach { msg ->
            if (msg.text.isNotEmpty()) {
                Box(
                    modifier =
                        Modifier
                            .padding(bottom = 4.dp)
                            .alpha(0.55f)
                            .clip(RoundedCornerShape(16.dp, 16.dp, 6.dp, 16.dp))
                            .background(bubbleColor)
                            .padding(horizontal = 14.dp, vertical = 10.dp),
                ) {
                    Text(text = msg.text, style = typography.ui(14f), color = palette.ink)
                }
            }
        }
        Text(
            text = "Sends when this turn ends",
            style = typography.ui(11f),
            color = palette.inkFaint,
            modifier = Modifier.padding(top = 4.dp),
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TroubleSection(
    rows: ChatRows,
    agent: AgentNames,
    hostName: String,
    canAct: Boolean,
    loadAccounts: suspend () -> ChatAccounts?,
    onRetryAttach: () -> Unit,
    onFailedTurn: (FailedTurnAction) -> Unit,
    onMoveAccount: (String) -> Unit,
    onHandOff: (String) -> Unit,
) {
    val head = rows.head
    val failure = head.failure
    val dropped = head.connection == ChatConnection.ERROR || head.connection == ChatConnection.STOPPED
    val signedOut = head.ended?.failure == FailureKind.SIGN_IN
    var accounts by remember { mutableStateOf<ChatAccounts?>(null) }

    LaunchedEffect(canAct, failure?.kind, failure?.account) {
        if (canAct && (failure?.kind == FailureKind.SIGN_IN || failure?.kind == FailureKind.LIMIT)) {
            accounts = loadAccounts()
        }
    }

    if (dropped && (rows.messages.isNotEmpty() || signedOut)) {
        DroppedSessionTrouble(
            endedMessage = head.ended?.message,
            signedOut = signedOut,
            agentName = agent.label,
            hostName = hostName,
            canAct = canAct,
            onRetryAttach = onRetryAttach,
        )
    } else if (head.error != null) {
        ErrorTurnTrouble(
            errorText = head.error,
            failure = failure,
            agentName = agent.on(accounts?.account),
            hostName = hostName,
            accounts = accounts,
            canAct = canAct,
            onFailedTurn = onFailedTurn,
            onMoveAccount = onMoveAccount,
            onHandOff = onHandOff,
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun DroppedSessionTrouble(
    endedMessage: String?,
    signedOut: Boolean,
    agentName: String,
    hostName: String,
    canAct: Boolean,
    onRetryAttach: () -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(top = 10.dp)) {
        if (signedOut) {
            SignInNeeded(
                title = AgentNeed.SignIn.title(agentName, hostName),
                hint = "Then reconnect here, or pick another agent from the model menu.".takeIf { canAct },
                said = endedMessage,
            )
        } else {
            val msg = endedMessage?.let { "This session dropped: $it" } ?: "This session dropped."
            TroubleLine(icon = PhoneIcons.Plug, text = msg)
        }
        if (canAct) {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(start = 22.dp)) {
                TroubleActionPill("Reconnect", onRetryAttach)
            }
        }
    }
}

@Composable
private fun ErrorTurnTrouble(
    errorText: String,
    failure: ChatFailure?,
    agentName: String,
    hostName: String,
    accounts: ChatAccounts?,
    canAct: Boolean,
    onFailedTurn: (FailedTurnAction) -> Unit,
    onMoveAccount: (String) -> Unit,
    onHandOff: (String) -> Unit,
) {
    val isNet = failure?.kind == FailureKind.NETWORK
    val verifyUrl = failure?.verifyAt?.let(HostFileRules::openableUrl)
    Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(top = 10.dp)) {
        val line =
            when {
                isNet -> "Lost connection to the model provider. Sikemux sends it again when you're back online."
                verifyUrl != null -> errorText.lineSequence().firstOrNull().orEmpty()
                else -> errorText
            }
        if (failure?.kind == FailureKind.SIGN_IN && verifyUrl == null) {
            SignInNeeded(
                title = AgentNeed.SignIn.title(agentName, hostName),
                hint = "Then retry here, or pick another agent from the model menu.".takeIf { canAct },
                said = errorText,
            )
        } else {
            TroubleLine(icon = PhoneIcons.Warning, text = line)
        }
        if (isNet && failure?.details != null) AgentWords(failure.details)
        if (canAct || verifyUrl != null) {
            ErrorTurnActions(
                failure = failure,
                accounts = accounts,
                canAct = canAct,
                verifyUrl = verifyUrl,
                onFailedTurn = onFailedTurn,
                onMoveAccount = onMoveAccount,
                onHandOff = onHandOff,
            )
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ErrorTurnActions(
    failure: ChatFailure?,
    accounts: ChatAccounts?,
    canAct: Boolean,
    verifyUrl: String?,
    onFailedTurn: (FailedTurnAction) -> Unit,
    onMoveAccount: (String) -> Unit,
    onHandOff: (String) -> Unit,
) {
    val uriHandler = LocalUriHandler.current
    val items =
        buildErrorActionItems(
            failure = failure,
            accounts = accounts,
            canAct = canAct,
            verifyUrl = verifyUrl,
            onOpenUrl = { url -> runCatching { uriHandler.openUri(url) } },
            onFailedTurn = onFailedTurn,
            onMoveAccount = onMoveAccount,
            onHandOff = onHandOff,
        )
    if (items.isEmpty()) return
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier.padding(start = 22.dp),
    ) {
        items.forEach { (title, action) -> TroubleActionPill(title, action) }
    }
}

private fun buildErrorActionItems(
    failure: ChatFailure?,
    accounts: ChatAccounts?,
    canAct: Boolean,
    verifyUrl: String?,
    onOpenUrl: (String) -> Unit,
    onFailedTurn: (FailedTurnAction) -> Unit,
    onMoveAccount: (String) -> Unit,
    onHandOff: (String) -> Unit,
): List<Pair<String, () -> Unit>> =
    buildList {
        val kind = failure?.kind
        if (canAct && kind == FailureKind.NETWORK) {
            add("Retry now" to { onFailedTurn(FailedTurnAction.Retry) })
            add("Discard" to { onFailedTurn(FailedTurnAction.Discard) })
        }
        if (canAct && kind == FailureKind.LIMIT) {
            addLimitActions(failure, accounts, onFailedTurn, onMoveAccount, onHandOff)
        }
        if (verifyUrl != null) {
            add("Verify account" to { onOpenUrl(verifyUrl) })
        }
        if (canAct && (kind == FailureKind.SIGN_IN || verifyUrl != null)) {
            add("Retry" to { onFailedTurn(FailedTurnAction.Retry) })
        }
    }

private fun MutableList<Pair<String, () -> Unit>>.addLimitActions(
    failure: ChatFailure,
    accounts: ChatAccounts?,
    onFailedTurn: (FailedTurnAction) -> Unit,
    onMoveAccount: (String) -> Unit,
    onHandOff: (String) -> Unit,
) {
    if ((failure.resumesAt ?: 0L) > System.currentTimeMillis()) {
        add("Don't resume" to { onFailedTurn(FailedTurnAction.CancelResume) })
    }
    accounts?.others.orEmpty().forEach { other ->
        add("Continue on ${other.label}" to { onMoveAccount(other.id) })
    }
    failure.carryOnWith?.let { target ->
        add("Hand to $target" to { onHandOff(target) })
    }
}

@Composable
private fun TroubleLine(
    icon: ImageVector,
    text: String,
) {
    val palette = SikemuxTheme.palette
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.Top) {
        BrandMark(vector = icon, size = 14.dp, tint = palette.danger, modifier = Modifier.padding(top = 3.dp))
        Text(text = text, style = SikemuxTheme.typography.ui(13.5f), color = palette.secondary)
    }
}

@Composable
private fun SignInNeeded(
    title: String,
    hint: String?,
    said: String?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.Top) {
        BrandMark(PhoneIcons.Key, size = 14.dp, tint = palette.tertiary, modifier = Modifier.padding(top = 3.dp))
        Text(text = title, style = typography.ui(13.5f, FontWeight.Medium), color = palette.ink)
    }
    hint?.let {
        Text(
            text = it,
            style = typography.ui(13f),
            color = palette.tertiary,
            modifier = Modifier.padding(start = 22.dp),
        )
    }
    said?.let { AgentWords(it) }
}

@Composable
private fun AgentWords(words: String) {
    Text(
        text = words,
        style = SikemuxTheme.typography.mono(11.5f),
        color = SikemuxTheme.palette.tertiary,
        modifier = Modifier.padding(start = 22.dp),
    )
}

@Composable
private fun TroubleActionPill(
    title: String,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .height(32.dp)
                .clip(CircleShape)
                .border(1.dp, palette.border, CircleShape)
                .clickable(onClick = onClick)
                .padding(horizontal = 13.dp),
    ) {
        Text(text = title, style = SikemuxTheme.typography.ui(13f, FontWeight.SemiBold), color = palette.ink)
    }
}

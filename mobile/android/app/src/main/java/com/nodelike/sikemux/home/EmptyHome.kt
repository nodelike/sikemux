package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.auth.Prompt
import com.nodelike.sikemux.auth.ServerReach
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.listed
import com.nodelike.sikemux.auth.needsSomeone
import com.nodelike.sikemux.auth.reach
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.updates.UpdatePill
import com.nodelike.sikemux.updates.UpdateState
import kotlinx.coroutines.launch

/** The company standing between the person and their hosts, when no other server could list any. */
private val List<ServerSummary>.keptOutBy: ServerSummary?
    get() {
        val joined = listed().filter { it.reach != ServerReach.SignedOut }
        if (joined.any { it.isCloud || !it.needsSomeone }) return null
        return joined.firstOrNull { it.reach == ServerReach.AuthExpired } ?: joined.firstOrNull()
    }

@Composable
fun EmptyHome(
    unpaired: List<AccountHostInfo>,
    servers: List<ServerSummary>,
    loaded: Boolean,
    problem: String?,
    accountLabel: String?,
    hostJoins: HostJoins?,
    callbacks: HomeCallbacks,
    modifier: Modifier = Modifier,
    updateState: UpdateState = UpdateState.Idle,
    dismissedUpdateVersionCode: Int = 0,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    var addingAt by remember { mutableStateOf<Int?>(null) }
    val adding = addingAt == unpaired.size
    val empty = unpaired.isEmpty() && loaded
    val keptOutBy = servers.keptOutBy.takeIf { unpaired.isEmpty() }

    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding(),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(
                        start = SikemuxSpace.s4,
                        end = SikemuxSpace.s2,
                        top = SikemuxSpace.s2,
                        bottom = SikemuxSpace.s1,
                    ),
        ) {
            Text(text = "Home", style = typography.title, color = palette.ink, modifier = Modifier.weight(1f))
            if (unpaired.isNotEmpty()) {
                IconActionButton(
                    onClick = {
                        haptics.tabSwitch()
                        addingAt = unpaired.size
                    },
                    contentDescription = "Pair a host",
                    tint = palette.ink,
                ) {
                    BrandMark(vector = PhoneIcons.Plus, size = 20.dp, tint = palette.ink)
                }
            }
            IconActionButton(
                onClick = {
                    haptics.tabSwitch()
                    callbacks.onOpenAccount()
                },
                contentDescription = "Settings",
                tint = palette.tertiary,
            ) {
                BrandMark(vector = PhoneIcons.Settings, size = 20.dp, tint = palette.tertiary)
            }
        }

        UpdatePill(
            state = updateState,
            onAction = callbacks.onUpdateAction,
            dismissedVersionCode = dismissedUpdateVersionCode,
            onDismiss = callbacks.onUpdateDismiss,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1),
        )

        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            modifier =
                Modifier
                    .weight(1f)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2),
        ) {
            unpaired.forEach { host -> AccountHostCard(host = host, hostJoins = hostJoins) }
            if (keptOutBy != null) {
                KeptOut(server = keptOutBy, onSignIn = callbacks.onServerSignIn)
            } else if (unpaired.isEmpty() && !loaded) {
                AccountNote(problem = problem, onRetry = callbacks.onRetryAccountHosts)
            } else if (empty || adding) {
                HostSlot(onDismiss = if (adding && unpaired.isNotEmpty()) ({ addingAt = null }) else null)
                BringItIn(accountLabel = accountLabel, onCode = { callbacks.onOpenHostSignIn(null, null) })
            }
            if (unpaired.isNotEmpty() && problem != null) {
                AccountNote(problem = problem, onRetry = callbacks.onRetryAccountHosts)
            }
        }
    }
}

@Composable
fun AccountNote(
    problem: String?,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.fillMaxWidth().padding(vertical = SikemuxSpace.s6, horizontal = SikemuxSpace.s2),
    ) {
        if (problem == null) WorkingSquares()
        Text(
            text =
                if (problem != null) {
                    "Couldn't list the hosts on your account."
                } else {
                    "Looking for hosts on your account"
                },
            style = typography.meta,
            color = palette.tertiary,
            textAlign = TextAlign.Center,
        )
        if (problem != null) SikemuxChip(title = "Try again", onClick = onRetry)
    }
}

@Composable
private fun KeptOut(
    server: ServerSummary,
    onSignIn: suspend (ServerSummary) -> Unit,
) {
    if (server.reach == ServerReach.PendingApproval) {
        Prompt(
            icon = PhoneIcons.Hourglass,
            title = "Waiting for an admin to approve you",
            detail = "${server.displayName} lets you in once an admin says yes.",
        )
        return
    }
    val scope = rememberCoroutineScope()
    var signingIn by remember { mutableStateOf(false) }
    Prompt(
        icon = PhoneIcons.Lock,
        title = "Your sign-in to ${server.displayName} expired",
        detail = "Sign in again to see its hosts.",
    ) {
        ActionButton(
            title = "Sign in",
            onClick = {
                signingIn = true
                scope.launch {
                    onSignIn(server)
                    signingIn = false
                }
            },
            kind = ButtonKind.Primary,
            busy = signingIn,
            modifier = Modifier.padding(top = SikemuxSpace.s6),
        )
    }
}

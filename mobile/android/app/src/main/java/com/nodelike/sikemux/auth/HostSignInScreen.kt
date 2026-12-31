package com.nodelike.sikemux.auth

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

private fun DevicePlatform.label(): String =
    when (this) {
        DevicePlatform.Ios -> "iOS"
        DevicePlatform.Android -> "Android"
        DevicePlatform.Macos -> "macOS"
        DevicePlatform.Linux -> "Linux"
        DevicePlatform.Windows -> "Windows"
        DevicePlatform.Web -> "A browser"
        DevicePlatform.Unknown -> "A host"
    }

// Adds the host that `sikemux login` is signing in, from the code it shows.
@Composable
fun HostSignInScreen(
    store: AccountStore?,
    onBack: () -> Unit,
    onDone: () -> Unit,
    elsewhere: String = HostSignInRequest.ELSEWHERE,
    onReverifyOidc: (suspend () -> Unit)? = null,
    unregisteredProblem: String? = null,
) {
    val request =
        remember(store, elsewhere, onReverifyOidc) {
            store?.let { HostSignInRequest(it, elsewhere, onReverifyOidc) }
        }
    if (request == null) {
        UnregisteredHostSignInScreen(unregisteredProblem, onBack)
        return
    }
    ActiveHostSignInScreen(request, onBack, onDone)
}

@Composable
private fun UnregisteredHostSignInScreen(
    unregisteredProblem: String?,
    onBack: () -> Unit,
) {
    val haptics = LocalHaptics.current
    var typed by remember { mutableStateOf("") }
    var problem by remember(unregisteredProblem) { mutableStateOf(unregisteredProblem) }
    EnterCode(typed, { typed = it }, false, problem, onBack) {
        problem = unregisteredProblem ?: "This server is not added on this phone."
        haptics.errorReject()
    }
}

@Composable
private fun ActiveHostSignInScreen(
    request: HostSignInRequest,
    onBack: () -> Unit,
    onDone: () -> Unit,
) {
    val verify by request.recent.verify.collectAsState()
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var step by remember { mutableStateOf<HostSignInStep>(HostSignInStep.Enter) }
    var typed by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf<String?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }

    fun run(
        which: String,
        work: suspend () -> HostSignInStep,
    ) {
        if (busy != null) return
        busy = which
        problem = null
        scope.launch {
            val ok =
                attempt({ problem = it }) {
                    val next = work()
                    if (next is HostSignInStep.Done && next.added) haptics.askApprove()
                    step = next
                }
            if (!ok && problem != null) haptics.errorReject()
            busy = null
        }
    }

    val pending = verify
    val current = step
    when {
        pending != null -> ConfirmItsYou(request.recent, pending, "Add host")
        current is HostSignInStep.Enter ->
            EnterCode(typed, { typed = it }, busy != null, problem, onBack) {
                run("look") { request.look(typed) }
            }
        current is HostSignInStep.Check ->
            CheckHost(current, busy, problem, onBack = { step = HostSignInStep.Enter }) { add ->
                run(if (add) "add" else "refuse") {
                    if (add) request.add(current) else request.refuse(current)
                }
            }
        current is HostSignInStep.Done -> HostDone(current, onDone)
    }
}

@Composable
private fun EnterCode(
    typed: String,
    onTyped: (String) -> Unit,
    busy: Boolean,
    problem: String?,
    onBack: () -> Unit,
    onContinue: () -> Unit,
) {
    AuthScreen(onBack) {
        Prompt(PhoneIcons.Server, "Add a host with a code", "Enter the code sikemux login shows on the host.")
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            modifier = Modifier.fillMaxWidth().padding(SikemuxSpace.s6),
        ) {
            AuthField(
                value = typed,
                onValueChange = onTyped,
                placeholder = "BCDF-GHJK",
                icon = PhoneIcons.Key,
                keyboard =
                    KeyboardOptions(
                        capitalization = KeyboardCapitalization.Characters,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Go,
                    ),
                onDone = onContinue,
                enabled = !busy,
                autoFocus = true,
                textStyle = SikemuxTheme.typography.mono(20f),
            )
            problem?.let { ProblemLine(it) }
            ActionButton(
                title = "Continue",
                onClick = onContinue,
                kind = ButtonKind.Primary,
                busy = busy,
                enabled = HostSignInRequest.codeOf(typed).isNotEmpty(),
            )
        }
    }
}

@Composable
private fun CheckHost(
    check: HostSignInStep.Check,
    busy: String?,
    problem: String?,
    onBack: () -> Unit,
    onAnswer: (add: Boolean) -> Unit,
) {
    val host = check.host
    AuthScreen(onBack) {
        Prompt(
            PhoneIcons.Laptop,
            "Add ${host.name} to your account?",
            "${host.platform.label()} · ${host.channel.wire}. Only add a host you are setting up right now.",
        )
        Column(Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s4).padding(top = SikemuxSpace.s6)) {
            ListRow(title = agoOf(host.requestedAt), mark = { RowIcon(PhoneIcons.Clock) })
            ListRow(
                title = host.requestedNear?.let { "From $it" } ?: "From an unknown place",
                detail = host.requestedFrom?.takeIf { host.requestedNear != null },
                mark = { RowIcon(PhoneIcons.Globe) },
            )
            host.removedAt?.let { removed ->
                ProblemLine(
                    "This host was removed from your account on ${dayOf(removed)}. " +
                        "Add it back only if you are setting it up again yourself.",
                )
            }
        }
        Spacer(Modifier.weight(1f))
        AuthActions {
            problem?.let { ProblemLine(it, centred = true) }
            ActionButton(
                title = "Add host",
                onClick = { onAnswer(true) },
                kind = ButtonKind.Primary,
                busy = busy == "add",
                enabled = busy == null,
            )
            ActionButton(
                title = "Not mine",
                onClick = { onAnswer(false) },
                kind = ButtonKind.Danger,
                busy = busy == "refuse",
                enabled = busy == null,
            )
        }
    }
}

@Composable
private fun RowIcon(icon: ImageVector) {
    Icon(icon, contentDescription = null, tint = SikemuxTheme.palette.tertiary, modifier = Modifier.size(18.dp))
}

@Composable
private fun HostDone(
    done: HostSignInStep.Done,
    onDone: () -> Unit,
) {
    PromptScreen(
        icon = if (done.added) PhoneIcons.Check else PhoneIcons.Close,
        title = if (done.added) "${done.name} is on your account" else "Refused",
        detail = if (done.added) null else "${done.name} was not added.",
    ) {
        ActionButton(title = "Done", onClick = onDone, kind = ButtonKind.Primary)
    }
}

package com.nodelike.sikemux.auth

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTile
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

/**
 * Signs in with an email address: at the company server it belongs to, else to Sikemux Cloud in `store` with a password
 * or a code. `startEmail` is an address already typed somewhere else.
 */
@Composable
fun SignInScreen(
    store: AccountStore,
    servers: Servers,
    startEmail: String,
    onJoined: (ServerId) -> Unit,
    onLeave: () -> Unit,
) {
    val flow = remember(store) { EmailSignIn(store) }
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var step by remember { mutableStateOf<SignInStep>(SignInStep.Email) }
    var email by remember { mutableStateOf(startEmail) }
    var password by remember { mutableStateOf("") }
    var code by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }

    fun go(next: SignInStep) {
        problem = null
        password = ""
        code = ""
        step = next
    }

    fun run(
        clearingCode: Boolean = false,
        work: suspend () -> SignInStep?,
    ) {
        haptics.select()
        busy = true
        problem = null
        scope.launch {
            var next: SignInStep? = null
            val done = attempt({ problem = it }) { next = work() }
            busy = false
            if (clearingCode) code = ""
            if (done) {
                next?.let(::go)
            } else if (problem != null) {
                haptics.errorReject()
            }
        }
    }

    fun submit() {
        if (!busy) submitting(flow, step, password)?.let { run(work = it) }
    }

    fun back() {
        if (step == SignInStep.Email) return onLeave()
        flow.reset()
        go(SignInStep.Email)
    }

    val current = step
    AuthScreen(onBack = ::back) {
        if (current == SignInStep.Email) {
            EmailStep(servers, email, onJoined) { address ->
                email = address
                go(flow.submitEmail(address))
            }
            return@AuthScreen
        }
        Prompt(PhoneIcons.Logo, titleOf(current), detailOf(current, email)) {
            if (current is SignInStep.Code) {
                CodeStep(code, busy, problem) { typed ->
                    code = typed
                    if (typed.length == CODE_LENGTH) {
                        run(
                            clearingCode = true,
                        ) { flow.submitCode(current.purpose, typed) }
                    }
                }
            }
        }
        if (current !is SignInStep.Code) {
            SignInForm(
                step = current,
                password = password,
                onPassword = { password = it },
                busy = busy,
                problem = problem,
                onSubmit = ::submit,
                onForgot = { run { flow.forgot() } },
            )
        }
        Spacer(Modifier.weight(1f))
    }
}

@Composable
private fun ColumnScope.EmailStep(
    servers: Servers,
    email: String,
    onJoined: (ServerId) -> Unit,
    onCloud: suspend (String) -> Unit,
) {
    Column(
        Modifier
            .weight(1f)
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 22.dp)
            .padding(top = 28.dp, bottom = SikemuxSpace.s6),
    ) {
        ServerForm(servers, onCloud, onJoined, startEmail = email) {
            FormHeading("Sign in to Sikemux") { SikemuxTile(72.dp) }
        }
    }
}

private fun submitting(
    flow: EmailSignIn,
    step: SignInStep,
    password: String,
): (suspend () -> SignInStep?)? =
    when (step) {
        SignInStep.Password -> ({ flow.submitPassword(password) })
        SignInStep.Create -> ({ flow.submitNewAccount(password) })
        SignInStep.NewPassword -> ({ flow.submitNewPassword(password) })
        SignInStep.Email, is SignInStep.Code -> null
    }

@Composable
private fun CodeStep(
    code: String,
    busy: Boolean,
    problem: String?,
    onCode: (String) -> Unit,
) {
    CodeEntry(
        code = code,
        onCodeChange = onCode,
        failed = problem != null && code.isEmpty(),
        disabled = busy,
        modifier = Modifier.padding(top = SikemuxSpace.s6),
    )
    problem?.let { ProblemLine(it, centred = true) }
}

@Composable
private fun SignInForm(
    step: SignInStep,
    password: String,
    onPassword: (String) -> Unit,
    busy: Boolean,
    problem: String?,
    onSubmit: () -> Unit,
    onForgot: () -> Unit,
) {
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s6).padding(top = SikemuxSpace.s6),
    ) {
        key(step) { PasswordField(password, onPassword, onSubmit, enabled = !busy) }
        problem?.let { ProblemLine(it) }
        ActionButton(
            title = buttonOf(step),
            onClick = onSubmit,
            kind = ButtonKind.Primary,
            busy = busy,
            enabled = password.isNotEmpty(),
        )
        if (step == SignInStep.Password) {
            WordButton("Forgot your password?", onForgot, enabled = !busy)
        }
    }
}

private fun titleOf(step: SignInStep): String =
    when (step) {
        SignInStep.Password -> "Enter your password"
        SignInStep.Create -> "Choose a password"
        is SignInStep.Code -> "Check your email"
        else -> "Choose a new password"
    }

private fun detailOf(
    step: SignInStep,
    email: String,
): String =
    when (step) {
        is SignInStep.Code -> "Sikemux sent a code to $email."
        SignInStep.Create -> "At least 15 characters."
        else -> email
    }

private fun buttonOf(step: SignInStep): String =
    when (step) {
        SignInStep.Password -> "Sign in"
        SignInStep.Create -> "Create account"
        else -> "Save password"
    }

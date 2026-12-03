package com.nodelike.sikemux.auth

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

@Composable
fun SignInScreen(
    store: AccountStore,
    onLeave: () -> Unit,
) {
    val flow = remember(store) { EmailSignIn(store) }
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var step by remember { mutableStateOf<SignInStep>(SignInStep.Email) }
    var email by remember { mutableStateOf("") }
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
        if (!busy) submitting(flow, step, email, password)?.let { run(work = it) }
    }

    fun back() {
        if (step == SignInStep.Email) return onLeave()
        flow.reset()
        go(SignInStep.Email)
    }

    val current = step
    AuthScreen(onBack = ::back) {
        Prompt(PhoneIcons.Logo, titleOf(current), detailOf(current, email.trim())) {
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
                email = email,
                onEmail = { email = it },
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

private fun submitting(
    flow: EmailSignIn,
    step: SignInStep,
    email: String,
    password: String,
): (suspend () -> SignInStep?)? =
    when (step) {
        SignInStep.Email -> if (email.isBlank()) null else ({ flow.submitEmail(email) })
        SignInStep.Password -> ({ flow.submitPassword(password) })
        SignInStep.Create -> ({ flow.submitNewAccount(password) })
        SignInStep.NewPassword -> ({ flow.submitNewPassword(password) })
        is SignInStep.Code -> null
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
    email: String,
    onEmail: (String) -> Unit,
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
        if (step == SignInStep.Email) {
            AuthField(
                value = email,
                onValueChange = onEmail,
                placeholder = "you@example.com",
                icon = PhoneIcons.Inbox,
                keyboard = KeyboardOptions(keyboardType = KeyboardType.Email, imeAction = ImeAction.Next),
                onDone = onSubmit,
                autoFocus = true,
            )
        } else {
            key(step) { PasswordField(password, onPassword, onSubmit, enabled = !busy) }
        }
        problem?.let { ProblemLine(it) }
        ActionButton(
            title = buttonOf(step),
            onClick = onSubmit,
            kind = ButtonKind.Primary,
            busy = busy,
            enabled = if (step == SignInStep.Email) email.isNotBlank() else password.isNotEmpty(),
        )
        if (step == SignInStep.Password) {
            Text(
                "Forgot your password?",
                style = SikemuxTheme.typography.ui(15f, FontWeight.Medium),
                color = SikemuxTheme.palette.secondary,
                textAlign = TextAlign.Center,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .heightIn(min = 44.dp)
                        .clickable(enabled = !busy, onClick = onForgot)
                        .padding(top = 12.dp),
            )
        }
    }
}

private fun titleOf(step: SignInStep): String =
    when (step) {
        SignInStep.Email -> "Continue with email"
        SignInStep.Password -> "Enter your password"
        SignInStep.Create -> "Choose a password"
        is SignInStep.Code -> "Check your email"
        SignInStep.NewPassword -> "Choose a new password"
    }

private fun detailOf(
    step: SignInStep,
    email: String,
): String? =
    when (step) {
        SignInStep.Email -> null
        is SignInStep.Code -> "Sikemux sent a code to $email."
        SignInStep.Create -> "At least 15 characters."
        else -> email
    }

private fun buttonOf(step: SignInStep): String =
    when (step) {
        SignInStep.Email -> "Continue"
        SignInStep.Password -> "Sign in"
        SignInStep.Create -> "Create account"
        else -> "Save password"
    }

package com.nodelike.sikemux.lock

import android.content.Context
import android.content.ContextWrapper
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricPrompt
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.InsetSwitchRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.delay

@Composable
fun LockScreen(
    store: LockStore,
    modifier: Modifier = Modifier,
) {
    val state by store.state.collectAsState()
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val context = LocalContext.current

    var digits by remember { mutableStateOf("") }
    var statusMessage by remember { mutableStateOf<String?>(null) }
    var remainingLockSeconds by remember { mutableLongStateOf(0L) }

    LaunchedEffect(state.lockoutUntilMs) {
        while (true) {
            val remaining = store.state.value.remainingLockoutMs(System.currentTimeMillis())
            remainingLockSeconds = (remaining + 999L) / 1_000L
            if (remaining <= 0L) break
            delay(500L)
        }
    }

    val launchBiometrics = {
        promptBiometrics(
            context = context,
            title = "Unlock Sikemux",
            onStart = { store.beginBiometricPrompt() },
            onSucceeded = {
                haptics.askApprove()
                store.onBiometricSucceeded()
            },
            onUnavailable = { store.onBiometricUnavailable() },
            onFailed = {
                haptics.errorReject()
                store.onBiometricFailed()
            },
        )
    }

    LaunchedEffect(state.phase) {
        if (state.phase == LockPhase.Locked) {
            launchBiometrics()
        }
    }

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .safeDrawingPadding()
                .padding(horizontal = SikemuxSpace.s6),
    ) {
        BrandMark(
            vector = PhoneIcons.Lock,
            size = 28.dp,
            tint = palette.secondary,
        )
        Spacer(modifier = Modifier.height(SikemuxSpace.s3))
        Text(
            text = "Sikemux is locked",
            style = typography.heading,
            color = palette.ink,
            textAlign = TextAlign.Center,
        )

        val message =
            when {
                remainingLockSeconds > 0L -> "Too many tries · wait ${remainingLockSeconds}s"
                statusMessage != null -> statusMessage
                else -> null
            }
        if (message != null) {
            Spacer(modifier = Modifier.height(SikemuxSpace.s1h))
            Text(
                text = message,
                style = typography.meta,
                color = palette.danger,
                textAlign = TextAlign.Center,
            )
        }

        if (state.hasPasscode) {
            Spacer(modifier = Modifier.height(SikemuxSpace.s5))
            PasscodeDots(filledCount = digits.length, totalCount = LockStore.PASSCODE_DIGITS)
            Spacer(modifier = Modifier.height(SikemuxSpace.s5))
            PasscodeKeypad(
                enabled = remainingLockSeconds == 0L,
                onDigit = { digit ->
                    if (digits.length >= LockStore.PASSCODE_DIGITS) return@PasscodeKeypad
                    haptics.tabSwitch()
                    val next = digits + digit
                    digits = next
                    statusMessage = null
                    if (next.length == LockStore.PASSCODE_DIGITS) {
                        when (val result = store.verifyPasscode(next)) {
                            PasscodeVerifyResult.Unlocked -> {
                                haptics.askApprove()
                                digits = ""
                            }
                            is PasscodeVerifyResult.Invalid -> {
                                haptics.errorReject()
                                digits = ""
                                statusMessage =
                                    "Incorrect passcode · ${result.remainingBeforeLockout} tries left"
                            }
                            is PasscodeVerifyResult.LockedOut -> {
                                haptics.errorReject()
                                digits = ""
                                remainingLockSeconds = (result.retryAfterMs + 999L) / 1_000L
                            }
                        }
                    }
                },
                onBackspace = {
                    if (digits.isNotEmpty()) {
                        haptics.tabSwitch()
                        digits = digits.dropLast(1)
                    }
                },
            )
            Spacer(modifier = Modifier.height(SikemuxSpace.s4))
            ActionButton(
                title = "Use biometrics",
                kind = ButtonKind.Text,
                busy = state.asking,
                onClick = launchBiometrics,
                modifier = Modifier.widthIn(max = 260.dp),
            )
        } else {
            Spacer(modifier = Modifier.height(SikemuxSpace.s5))
            ActionButton(
                title = "Unlock",
                kind = ButtonKind.Primary,
                busy = state.asking,
                onClick = launchBiometrics,
                modifier = Modifier.widthIn(max = 260.dp),
            )
        }
    }
}

@Composable
fun LockRow(
    store: LockStore,
    modifier: Modifier = Modifier,
) {
    val state by store.state.collectAsState()
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val context = LocalContext.current
    var problem by remember { mutableStateOf<String?>(null) }

    InsetSwitchRow(
        title = "Lock Sikemux",
        checked = state.on,
        enabled = !state.asking,
        modifier = modifier,
        icon = { BrandMark(vector = PhoneIcons.Lock, size = 18.dp, tint = palette.secondary) },
        detail =
            problem?.let { text ->
                {
                    Text(
                        text = text,
                        style = typography.meta,
                        color = palette.danger,
                    )
                }
            },
        onCheckedChange = { wantOn ->
            problem = null
            if (!wantOn) {
                haptics.tabSwitch()
                problem = store.setEnabled(false)
            } else {
                promptBiometrics(
                    context = context,
                    title = "Lock Sikemux",
                    onStart = { true },
                    onSucceeded = {
                        haptics.askApprove()
                        problem = store.setEnabled(true)
                    },
                    onUnavailable = {
                        haptics.errorReject()
                        problem = "Set a screen lock in Settings first"
                    },
                    onFailed = {
                        haptics.errorReject()
                    },
                )
            }
        },
    )
}

@Composable
private fun PasscodeDots(
    filledCount: Int,
    totalCount: Int,
) {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        for (i in 0 until totalCount) {
            val filled = i < filledCount
            Box(
                modifier =
                    Modifier
                        .size(12.dp)
                        .clip(CircleShape)
                        .background(if (filled) palette.ink else palette.raised)
                        .border(1.dp, if (filled) palette.ink else palette.borderStrong, CircleShape),
            )
        }
    }
}

@Composable
private fun PasscodeKeypad(
    enabled: Boolean,
    onDigit: (String) -> Unit,
    onBackspace: () -> Unit,
) {
    val rows =
        remember {
            listOf(
                listOf("1", "2", "3"),
                listOf("4", "5", "6"),
                listOf("7", "8", "9"),
                listOf("", "0", "⌫"),
            )
        }
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier = Modifier.fillMaxWidth(),
    ) {
        rows.forEach { row ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s4),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                row.forEach { key ->
                    when (key) {
                        "" -> Spacer(modifier = Modifier.size(68.dp))
                        "⌫" -> KeypadButton(label = "⌫", enabled = enabled, onClick = onBackspace)
                        else -> KeypadButton(label = key, enabled = enabled, onClick = { onDigit(key) })
                    }
                }
            }
        }
    }
}

@Composable
private fun KeypadButton(
    label: String,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(68.dp)
                .clip(CircleShape)
                .background(palette.raised)
                .border(1.dp, palette.border, CircleShape)
                .clickable(
                    enabled = enabled,
                    role = Role.Button,
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = onClick,
                ),
    ) {
        Text(
            text = label,
            style = typography.ui(22f, FontWeight.Medium),
            color = if (enabled) palette.ink else palette.inkFaint,
        )
    }
}

private const val AUTHENTICATORS =
    BiometricManager.Authenticators.BIOMETRIC_STRONG or BiometricManager.Authenticators.DEVICE_CREDENTIAL

private fun promptBiometrics(
    context: Context,
    title: String,
    onStart: () -> Boolean,
    onSucceeded: () -> Unit,
    onUnavailable: () -> Unit,
    onFailed: () -> Unit,
) {
    val activity = context.findFragmentActivity()
    val canAuth = BiometricManager.from(context).canAuthenticate(AUTHENTICATORS)
    if (activity == null || canAuth != BiometricManager.BIOMETRIC_SUCCESS) {
        onUnavailable()
        return
    }
    if (!onStart()) return
    val executor = ContextCompat.getMainExecutor(activity)
    val callback =
        object : BiometricPrompt.AuthenticationCallback() {
            override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                onSucceeded()
            }

            override fun onAuthenticationError(
                errorCode: Int,
                errString: CharSequence,
            ) {
                if (errorCode == BiometricPrompt.ERROR_NO_BIOMETRICS ||
                    errorCode == BiometricPrompt.ERROR_NO_DEVICE_CREDENTIAL
                ) {
                    onUnavailable()
                } else {
                    onFailed()
                }
            }
        }
    val promptInfo =
        BiometricPrompt.PromptInfo.Builder()
            .setTitle(title)
            .setAllowedAuthenticators(AUTHENTICATORS)
            .build()
    BiometricPrompt(activity, executor, callback).authenticate(promptInfo)
}

private tailrec fun Context.findFragmentActivity(): FragmentActivity? =
    when (this) {
        is FragmentActivity -> this
        is ContextWrapper -> baseContext.findFragmentActivity()
        else -> null
    }

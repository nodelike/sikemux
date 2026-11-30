package com.nodelike.sikemux.auth

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import kotlinx.coroutines.launch

// Asks for the password, or the code sent to the account's email, whose sixth digit sends it.
@Composable
fun ConfirmItsYou(
    recent: RecentSignIn,
    verify: Reverify,
    action: String,
    kind: ButtonKind = ButtonKind.Primary,
    icon: ImageVector? = null,
) {
    val scope = rememberCoroutineScope()
    DisposableEffect(recent) { onDispose(recent::cancel) }
    AuthScreen(onBack = recent::cancel) {
        val factor = verify.factor
        if (factor is ReverifyFactor.EmailCode) {
            Prompt(PhoneIcons.Shield, "Confirm it's you", "Sikemux sent a code to your email.") {
                CodeEntry(
                    code = verify.entry,
                    onCodeChange = { typed ->
                        recent.enter(typed)
                        if (typed.length == CODE_LENGTH) scope.launch { recent.check() }
                    },
                    failed = verify.problem != null && verify.entry.isEmpty(),
                    disabled = verify.checking,
                    modifier = Modifier.padding(top = SikemuxSpace.s6),
                )
                verify.problem?.let { ProblemLine(it, centred = true) }
            }
        } else {
            Prompt(PhoneIcons.Shield, "Confirm it's you")
            Column(
                verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
                modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s6).padding(top = SikemuxSpace.s6),
            ) {
                PasswordField(
                    value = verify.entry,
                    onValueChange = recent::enter,
                    onDone = { scope.launch { recent.check() } },
                    enabled = !verify.checking,
                )
                ActionButton(
                    title = if (verify.checking) "Checking…" else action,
                    onClick = { scope.launch { recent.check() } },
                    kind = kind,
                    enabled = !verify.checking && verify.entry.isNotEmpty(),
                    leadingIcon = icon?.let { { Icon(it, contentDescription = null) } },
                )
                verify.problem?.let { ProblemLine(it) }
            }
        }
        Spacer(Modifier.weight(1f))
    }
}

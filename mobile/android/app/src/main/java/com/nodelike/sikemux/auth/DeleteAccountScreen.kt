package com.nodelike.sikemux.auth

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.withStyle
import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.launch

private const val WORD = "delete"

private val gone =
    listOf(
        "Hosts are signed out.",
        "Phones, this one too, are signed out and removed from every host.",
        "After ${AppConfig.restorableDays} days your sign-in, device keys and history are erased, " +
            "and backups ${AppConfig.backupDays} days later.",
    )

// Deletes the account once the person types the word and, when the server asks, proves it is them again.
@Composable
fun DeleteAccountScreen(
    store: AccountStore,
    onBack: () -> Unit,
) {
    val recent = remember(store) { RecentSignIn(store, "Delete it at app.sikemux.com/delete-account.") }
    val verify by recent.verify.collectAsState()
    val scope = rememberCoroutineScope()
    var typed by remember { mutableStateOf("") }
    var deleting by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    val pending = verify
    if (pending != null) {
        ConfirmItsYou(recent, pending, "Delete account", ButtonKind.Danger, PhoneIcons.Trash)
        return
    }
    val confirmed = typed.trim().lowercase() == WORD
    val start = {
        if (confirmed && !deleting) {
            deleting = true
            problem = null
            scope.launch {
                if (!attempt({ problem = it }) { recent.run { store.deleteAccount(null) } }) deleting = false
            }
        }
    }
    AuthScreen(onBack) {
        Column(Modifier.verticalScroll(rememberScrollState())) {
            Prompt(
                PhoneIcons.Trash,
                "Delete your account",
                "This deletes your account. You can restore it within ${AppConfig.restorableDays} days.",
                GlyphTone.Danger,
            )
            Column(
                verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
                modifier = Modifier.fillMaxWidth().padding(SikemuxSpace.s6),
            ) {
                gone.forEach { Bullet(it) }
                TypeToConfirm()
                AuthField(
                    value = typed,
                    onValueChange = { typed = it },
                    placeholder = WORD,
                    keyboard =
                        KeyboardOptions(
                            capitalization = KeyboardCapitalization.None,
                            autoCorrectEnabled = false,
                            imeAction = ImeAction.Go,
                        ),
                    onDone = start,
                    enabled = !deleting,
                )
                problem?.let { ProblemLine(it) }
                ActionButton(
                    title = if (deleting) "Deleting…" else "Delete account",
                    onClick = start,
                    kind = ButtonKind.Danger,
                    enabled = confirmed && !deleting,
                    leadingIcon = { Icon(PhoneIcons.Trash, contentDescription = null) },
                )
            }
        }
    }
}

@Composable
private fun Bullet(line: String) {
    val palette = SikemuxTheme.palette
    Row(horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h)) {
        Text("•", style = SikemuxTheme.typography.body, color = palette.tertiary)
        Text(line, style = SikemuxTheme.typography.body, color = palette.secondary, modifier = Modifier.weight(1f))
    }
}

@Composable
private fun TypeToConfirm() {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Text(
        buildAnnotatedString {
            append("Type ")
            withStyle(SpanStyle(fontFamily = typography.mono.fontFamily, color = palette.ink)) { append(WORD) }
            append(" to confirm")
        },
        style = typography.meta,
        color = palette.tertiary,
        modifier = Modifier.padding(top = SikemuxSpace.s2),
    )
}

package com.nodelike.sikemux.auth

import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import kotlinx.coroutines.launch

@Composable
fun RestoreAccountScreen(
    store: AccountStore,
    deletesAt: String,
) {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    PromptScreen(
        icon = PhoneIcons.Hourglass,
        title = "Your account is being deleted",
        detail = "It will be deleted for good on ${dayOf(deletesAt)}.",
    ) {
        problem?.let { ProblemLine(it, centred = true) }
        ActionButton(
            title = "Restore account",
            onClick = {
                busy = true
                problem = null
                scope.launch {
                    attempt({ problem = it }) { store.restoreAccount() }
                    busy = false
                }
            },
            kind = ButtonKind.Primary,
            busy = busy,
        )
        ActionButton(
            title = "Sign out",
            onClick = { scope.launch { store.signOutHere(confirmed = true) } },
            enabled = !busy,
            leadingIcon = { Icon(PhoneIcons.LogOut, contentDescription = null) },
        )
    }
}

@Composable
fun FarewellScreen(
    reason: FarewellReason,
    onContinue: () -> Unit,
) {
    val restore = "Sign in again within ${AppConfig.restorableDays} days to restore it."
    when (reason) {
        FarewellReason.Removed ->
            PromptScreen(PhoneIcons.Phone, "This phone was removed from your account") {
                ActionButton(title = "Continue", onClick = onContinue, kind = ButtonKind.Primary)
            }
        FarewellReason.Deleted ->
            PromptScreen(PhoneIcons.Trash, "Your account was deleted", restore) {
                ActionButton(title = "Continue", onClick = onContinue, kind = ButtonKind.Primary)
            }
        FarewellReason.DeletedHere ->
            PromptScreen(PhoneIcons.Trash, "Your account is deleted", restore) {
                ActionButton(title = "Continue", onClick = onContinue, kind = ButtonKind.Primary)
            }
    }
}

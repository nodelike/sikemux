package com.nodelike.sikemux.app

import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.Checking
import com.nodelike.sikemux.auth.DeleteAccountScreen
import com.nodelike.sikemux.auth.FarewellScreen
import com.nodelike.sikemux.auth.FoldScreen
import com.nodelike.sikemux.auth.RestoreAccountScreen
import com.nodelike.sikemux.auth.SignInScreen
import com.nodelike.sikemux.auth.WelcomeScreen

@Composable
internal fun AccountGate(
    state: AccountState,
    container: AppContainer,
) {
    when (state) {
        AccountState.Loading, is AccountState.Confirming -> Checking()
        is AccountState.Farewell ->
            FarewellScreen(reason = state.reason, onContinue = container.accountStore::dismissFarewell)
        is AccountState.SignedOut -> SignedOutFlow(container)
        is AccountState.Folding -> FoldingFlow(state, container)
        is AccountState.Deleted -> RestoreAccountScreen(container.accountStore, state.deletesAt)
        is AccountState.SignedIn -> Unit
    }
}

@Composable
private fun SignedOutFlow(container: AppContainer) {
    var emailSignIn by remember { mutableStateOf(false) }
    BackHandler(enabled = emailSignIn) { emailSignIn = false }
    if (emailSignIn) {
        SignInScreen(store = container.accountStore, onLeave = { emailSignIn = false })
    } else {
        WelcomeScreen(
            store = container.accountStore,
            providers = container.providerSignIn,
            onEmail = { emailSignIn = true },
        )
    }
}

@Composable
private fun FoldingFlow(
    state: AccountState.Folding,
    container: AppContainer,
) {
    var deleting by remember { mutableStateOf(false) }
    BackHandler(enabled = deleting) { deleting = false }
    if (deleting) {
        DeleteAccountScreen(store = container.accountStore, onBack = { deleting = false })
    } else {
        FoldScreen(store = container.accountStore, step = state.step, onDeleteAccount = { deleting = true })
    }
}

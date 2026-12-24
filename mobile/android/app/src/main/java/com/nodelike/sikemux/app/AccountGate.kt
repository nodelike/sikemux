package com.nodelike.sikemux.app

import androidx.activity.compose.BackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.Checking
import com.nodelike.sikemux.auth.DeleteAccountScreen
import com.nodelike.sikemux.auth.FarewellScreen
import com.nodelike.sikemux.auth.FoldScreen
import com.nodelike.sikemux.auth.RestoreAccountScreen
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.SignInScreen
import com.nodelike.sikemux.auth.WelcomeScreen

/** What stands in for the app until the person is signed in to a server. */
@Composable
internal fun AccountGate(
    servers: List<ServerSummary>,
    currentRoute: Route,
    container: AppContainer,
) {
    var email by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(currentRoute) {
        if (currentRoute is Route.SignIn) {
            email = currentRoute.email.orEmpty()
            container.router.pop()
        }
    }
    if (servers.any { it.accountState == AccountState.Loading }) {
        Checking()
        return
    }
    CloudSteps(servers.cloudState, container) {
        BackHandler(enabled = email != null) { email = null }
        email?.let { typed -> key(typed) { SignIn(typed, container, onLeave = { email = null }) } }
            ?: WelcomeScreen(
                store = container.accountStore,
                providers = container.providerSignIn,
                onEmail = { email = "" },
            )
    }
}

/** Signing in to Sikemux Cloud, or one more company server, from inside the app. */
@Composable
internal fun SignInRoute(
    route: Route.SignIn,
    container: AppContainer,
    onBack: () -> Unit,
) {
    val servers by container.servers.all.collectAsState()
    val state = servers.cloudState
    if (state is AccountState.SignedIn) {
        LaunchedEffect(Unit) { onBack() }
        Checking()
    } else {
        CloudSteps(state, container) { SignIn(route.email.orEmpty(), container, onBack) }
    }
}

@Composable
private fun SignIn(
    email: String,
    container: AppContainer,
    onLeave: () -> Unit,
) = SignInScreen(
    store = container.accountStore,
    servers = container.servers,
    startEmail = email,
    onJoined = { onLeave() },
    onLeave = onLeave,
)

private val List<ServerSummary>.cloudState: AccountState
    get() = firstOrNull { it.isCloud }?.accountState ?: AccountState.SignedOut(null)

/** What Sikemux Cloud still asks of the person, else `signIn`. */
@Composable
private fun CloudSteps(
    state: AccountState,
    container: AppContainer,
    signIn: @Composable () -> Unit,
) {
    when (state) {
        AccountState.Loading, is AccountState.Confirming -> Checking()
        is AccountState.Farewell ->
            FarewellScreen(reason = state.reason, onContinue = container.accountStore::dismissFarewell)
        is AccountState.SignedOut, is AccountState.Expired -> signIn()
        is AccountState.Folding -> FoldingFlow(state, container)
        is AccountState.Deleted -> RestoreAccountScreen(container.accountStore, state.deletesAt)
        is AccountState.SignedIn -> Unit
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

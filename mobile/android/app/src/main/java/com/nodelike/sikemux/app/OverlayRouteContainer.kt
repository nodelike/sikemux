package com.nodelike.sikemux.app

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import androidx.activity.BackEventCompat
import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.artifacts.ArtifactItem
import com.nodelike.sikemux.artifacts.ArtifactLife
import com.nodelike.sikemux.artifacts.ArtifactScreen
import com.nodelike.sikemux.asks.CallScreen
import com.nodelike.sikemux.auth.AccountProblem
import com.nodelike.sikemux.auth.DeleteAccountScreen
import com.nodelike.sikemux.auth.HostSignInRequest
import com.nodelike.sikemux.auth.HostSignInScreen
import com.nodelike.sikemux.auth.ServerPlane
import com.nodelike.sikemux.auth.ServerRegistry
import com.nodelike.sikemux.auth.planeForOrigin
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.home.PairingScreen
import com.nodelike.sikemux.home.TerminalScreen
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch

@Stable
internal class OverlayBackState(
    private val settleScope: CoroutineScope,
    private val progressAnim: Animatable<Float, AnimationVector1D> = Animatable(0f),
) {
    var edge by mutableIntStateOf(BackEventCompat.EDGE_LEFT)
        private set

    val progress: Float
        get() = progressAnim.value

    private var activeGesture = 0

    suspend fun handleBack(
        events: Flow<BackEventCompat>,
        reducedMotion: Boolean,
        onCommit: () -> Unit,
    ) {
        val gesture = ++activeGesture
        try {
            events.collect { event ->
                if (activeGesture != gesture) return@collect
                edge = event.swipeEdge
                progressAnim.snapTo(event.progress.coerceIn(0f, 1f))
            }
            if (activeGesture == gesture) {
                progressAnim.snapTo(0f)
                onCommit()
            }
        } catch (cancelled: CancellationException) {
            settleAfterCancel(gesture, reducedMotion)
            throw cancelled
        }
    }

    suspend fun reset() {
        activeGesture++
        progressAnim.snapTo(0f)
    }

    private fun settleAfterCancel(
        gesture: Int,
        reducedMotion: Boolean,
    ) {
        if (activeGesture != gesture || progressAnim.value == 0f) return
        // Launch on the composition scope because PredictiveBackHandler cancels its own job on back-cancel.
        settleScope.launch {
            if (activeGesture != gesture) return@launch
            if (reducedMotion) {
                progressAnim.snapTo(0f)
            } else {
                progressAnim.animateTo(0f, SikemuxMotion.fluid(false))
            }
        }
    }
}

@Composable
internal fun OverlayRouteContainer(
    currentRoute: Route,
    overlay: Boolean,
    predictiveBackEnabled: Boolean,
    container: AppContainer,
    goBack: () -> Unit,
    onCallSecure: (Boolean) -> Unit,
) {
    val reduced = SikemuxTheme.reducedMotion
    var lastOverlayRoute by remember { mutableStateOf<Route?>(null) }
    if (overlay) lastOverlayRoute = currentRoute

    val settleScope = rememberCoroutineScope()
    val backState = remember(settleScope) { OverlayBackState(settleScope) }

    LaunchedEffect(currentRoute, overlay, predictiveBackEnabled) {
        backState.reset()
    }

    PredictiveBackHandler(enabled = predictiveBackEnabled) { progressFlow ->
        backState.handleBack(progressFlow, reduced, goBack)
    }

    AnimatedVisibility(
        visible = overlay,
        enter =
            fadeIn(SikemuxMotion.fluid(reduced)) +
                slideInHorizontally(SikemuxMotion.fluid(reduced)) { it / 6 },
        exit =
            fadeOut(SikemuxMotion.snappy(reduced)) +
                slideOutHorizontally(SikemuxMotion.snappy(reduced)) { it / 6 },
    ) {
        val shown = lastOverlayRoute ?: return@AnimatedVisibility
        Box(
            modifier =
                Modifier
                    .fillMaxSize()
                    .graphicsLayer {
                        val p = backState.progress
                        if (p > 0f && !reduced) {
                            val dir = if (backState.edge == BackEventCompat.EDGE_RIGHT) -1f else 1f
                            val scale = 1f - (p * 0.06f)
                            scaleX = scale
                            scaleY = scale
                            translationX = dir * p * 56.dp.toPx()
                            clip = true
                            shape = RoundedCornerShape((p * 24f).dp)
                        }
                    }.pointerInput(Unit) {},
        ) {
            OverlayRoute(shown, container, goBack, onCallSecure)
        }
    }
}

@Composable
internal fun OverlayRoute(
    currentRoute: Route,
    container: AppContainer,
    goBack: () -> Unit,
    onCallSecure: (Boolean) -> Unit,
) {
    HostScopedTheme(container, hostCoreOf(currentRoute)) {
        key(routeKey(currentRoute)) {
            when (currentRoute) {
                is Route.Chat -> ChatHostScreen(currentRoute, container, goBack)
                is Route.Terminal ->
                    TerminalScreen(
                        core = currentRoute.core,
                        session = currentRoute.session,
                        title = currentRoute.title,
                        hub = container.hub,
                        onBack = goBack,
                    )
                is Route.NewChat -> NewChatHostScreen(currentRoute, container, goBack)
                is Route.Call ->
                    CallScreen(
                        hub = container.hub,
                        store = container.callStore,
                        core = currentRoute.core,
                        callId = currentRoute.callId,
                        onBack = goBack,
                        onOpenCall = { core, id -> container.router.replaceTop(Route.Call(core, id)) },
                        onOpenChat = { core, agentId -> container.router.push(Route.Chat(core, agentId)) },
                        onOpenArtifact = { core, pageId, title ->
                            container.router.push(Route.Artifact(core, pageId, title))
                        },
                        onOpenPlaybook = container.router::openPlaybookSheet,
                        onSecure = onCallSecure,
                        hostFiles = container.hostFiles,
                    )
                is Route.Artifact ->
                    ArtifactScreen(
                        store = container.artifactStore,
                        item = resolveArtifactItem(container, currentRoute),
                        onBack = goBack,
                        hub = container.hub,
                        onOpenChat = { core, agentId -> container.router.push(Route.Chat(core, agentId)) },
                    )
                is Route.Pairing ->
                    PairingScreen(
                        core = currentRoute.core,
                        hub = container.hub,
                        identityStore = container.identityStore,
                        hostJoins = container.hostJoins,
                        onBack = goBack,
                        onHostSignInCode = { code, pastedServerOrigin ->
                            val ownerOrigin =
                                pastedServerOrigin
                                    ?: container.hub
                                        .device(currentRoute.core)
                                        ?.owningServerId
                                        ?.let(container.serverRegistry::plane)
                                        ?.origin
                            container.router.push(Route.HostSignIn(code = code, serverOrigin = ownerOrigin))
                        },
                    )
                is Route.HostSignIn -> HostSignInOverlayRoute(currentRoute, container, goBack)
                Route.DeleteAccount -> DeleteAccountScreen(container.accountStore, goBack)
                is Route.ShareChat -> ShareChatRoute(currentRoute, container)
                is Route.SignIn -> SignInRoute(currentRoute, container, goBack)
                Route.Servers -> ServersRoute(container, goBack)
                Route.Home -> Unit
            }
        }
    }
}

@Composable
private fun HostSignInOverlayRoute(
    currentRoute: Route.HostSignIn,
    container: AppContainer,
    goBack: () -> Unit,
) {
    val plane =
        remember(currentRoute.serverOrigin, container) {
            resolveHostSignInPlane(container.serverRegistry, currentRoute.serverOrigin)
        }
    val elsewhere =
        remember(plane) {
            plane?.let(HostSignInRequest::elsewhereFor) ?: HostSignInRequest.ELSEWHERE
        }
    val unregisteredProblem =
        remember(plane, currentRoute.serverOrigin) {
            if (plane == null) unregisteredServerProblem(currentRoute.serverOrigin) else null
        }
    val context = LocalContext.current
    val reverifyOidc: (suspend () -> Unit)? =
        remember(container, plane, elsewhere, context) {
            plane?.let { target ->
                {
                    val activity =
                        container.foregroundActivity()
                            ?: context.findActivity()
                            ?: throw AccountProblem(
                                null,
                                null,
                                "This account can't confirm it's you in the app. $elsewhere",
                            )
                    target.accountStore.signInWithOidc(activity, prompt = "login")
                }
            }
        }
    HostSignInScreen(
        store = plane?.accountStore,
        onBack = goBack,
        onDone = {
            plane?.accountStore?.hosts?.read()
            container.router.pop()
        },
        elsewhere = elsewhere,
        onReverifyOidc = reverifyOidc,
        unregisteredProblem = unregisteredProblem,
    )
}

private fun hostCoreOf(route: Route): String? =
    when (route) {
        is Route.Chat -> route.core
        is Route.Terminal -> route.core
        is Route.Call -> route.core
        is Route.Artifact -> route.core
        is Route.Pairing -> route.core
        else -> null
    }

internal fun resolveHostSignInPlane(
    serverRegistry: ServerRegistry,
    serverOrigin: String?,
): ServerPlane? = serverRegistry.planeForOrigin(serverOrigin)

internal fun unregisteredServerProblem(serverOrigin: String?): String {
    val label =
        serverOrigin
            ?.let { runCatching { java.net.URI(it) }.getOrNull() }
            ?.let { uri ->
                val host = uri.host?.takeIf { it.isNotBlank() } ?: return@let null
                if (uri.port > 0) "$host:${uri.port}" else host
            }
            ?: serverOrigin
            ?: "this server"
    return "Server $label is not added on this phone. Add it in Servers first."
}

private tailrec fun Context.findActivity(): Activity? =
    when (this) {
        is Activity -> this
        is ContextWrapper -> baseContext.findActivity()
        else -> null
    }

internal fun routeKey(route: Route): Any =
    when (route) {
        is Route.Chat -> "chat:${route.core}:${route.agentId}"
        is Route.Terminal -> "terminal:${route.core}:${route.session}"
        is Route.Call -> "call:${route.core}:${route.callId}"
        is Route.Artifact -> "artifact:${route.core}:${route.pageId}"
        is Route.Pairing -> "pairing:${route.core}"
        is Route.NewChat ->
            "new-chat:${route.core.orEmpty()}:${route.projectId.orEmpty()}:${route.launcherId.orEmpty()}"
        is Route.ShareChat -> "share:${route.shareId}"
        Route.Home, Route.Servers, is Route.SignIn, is Route.HostSignIn, Route.DeleteAccount -> route
    }

@Composable
internal fun resolveArtifactItem(
    container: AppContainer,
    route: Route.Artifact,
): ArtifactItem {
    val lists by container.artifactStore.lists.collectAsState()
    return remember(lists, route) {
        lists.values
            .asSequence()
            .flatMap { it.items.asSequence() }
            .firstOrNull { it.core == route.core && it.id == route.pageId }
            ?: ArtifactItem(
                core = route.core,
                id = route.pageId,
                title = route.title ?: "Artifact",
                project = null,
                agent = null,
                shownAtMs = System.currentTimeMillis(),
                versions = 0L,
                life = ArtifactLife.WithAsk,
                shared = null,
            )
    }
}

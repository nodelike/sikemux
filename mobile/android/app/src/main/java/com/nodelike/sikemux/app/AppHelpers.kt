package com.nodelike.sikemux.app

import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import android.widget.Toast
import androidx.activity.BackEventCompat
import androidx.activity.compose.PredictiveBackHandler
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import com.nodelike.sikemux.artifacts.ArtifactScreen
import com.nodelike.sikemux.asks.CallScreen
import com.nodelike.sikemux.auth.DeleteAccountScreen
import com.nodelike.sikemux.auth.HostSignInScreen
import com.nodelike.sikemux.auth.WireDevice
import com.nodelike.sikemux.core.MinimumVersionRequirement
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.home.PairingScreen
import com.nodelike.sikemux.updates.UpdateChannelSource
import com.nodelike.sikemux.updates.UpdateState
import kotlinx.coroutines.CancellationException
import java.io.File

internal fun openExternalUrl(
    context: Context,
    url: String,
) {
    val parsed = runCatching { Uri.parse(url) }.getOrNull() ?: return
    val launchedCustomTab =
        runCatching {
            CustomTabsIntent.Builder().build().launchUrl(context, parsed)
        }.isSuccess
    if (!launchedCustomTab) {
        runCatching {
            context.startActivity(Intent(Intent.ACTION_VIEW, parsed).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
    }
}

internal fun saveImageToGallery(
    context: Context,
    image: ImageBitmap,
    name: String,
) {
    val safeName = name.ifBlank { "sikemux-image.png" }.let { if (it.endsWith(".png")) it else "$it.png" }
    val values =
        ContentValues().apply {
            put(MediaStore.Images.Media.DISPLAY_NAME, safeName)
            put(MediaStore.Images.Media.MIME_TYPE, "image/png")
            put(MediaStore.Images.Media.RELATIVE_PATH, "${Environment.DIRECTORY_PICTURES}/Sikemux")
        }
    val saved =
        runCatching {
            val resolver = context.contentResolver
            val uri = resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values) ?: return@runCatching false
            resolver.openOutputStream(uri)?.use { stream ->
                image.asAndroidBitmap().compress(Bitmap.CompressFormat.PNG, 100, stream)
            } ?: false
        }.getOrDefault(false)
    Toast.makeText(context, if (saved) "Saved image" else "Could not save image", Toast.LENGTH_SHORT).show()
}

internal fun shareImageBitmap(
    context: Context,
    image: ImageBitmap,
    name: String,
) {
    runCatching {
        val dir = File(context.cacheDir, "share").apply { mkdirs() }
        val safeName = name.ifBlank { "sikemux-image.png" }.let { if (it.endsWith(".png")) it else "$it.png" }
        val file = File(dir, safeName)
        file.outputStream().use { stream ->
            image.asAndroidBitmap().compress(Bitmap.CompressFormat.PNG, 100, stream)
        }
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
        val shareIntent =
            Intent(Intent.ACTION_SEND)
                .setType("image/png")
                .putExtra(Intent.EXTRA_STREAM, uri)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        context.startActivity(Intent.createChooser(shareIntent, "Share image"))
    }
}

@Composable
internal fun UpdateRequiredScreen(
    requirement: MinimumVersionRequirement,
    updateState: UpdateState,
    onUpdate: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val busy =
        updateState is UpdateState.Checking ||
            updateState is UpdateState.Downloading ||
            updateState is UpdateState.Installing
    val buttonLabel =
        when (updateState) {
            is UpdateState.Checking -> "Checking for update…"
            is UpdateState.Downloading -> {
                val pct = (updateState.progress * 100f).toInt().coerceIn(0, 100)
                if (pct > 0) "Downloading… $pct%" else "Downloading…"
            }
            is UpdateState.ReadyToInstall ->
                if (updateState.source == UpdateChannelSource.PlayStore) "Restart to update" else "Install update"
            is UpdateState.Installing -> "Installing…"
            is UpdateState.NeedsInstallPermission -> "Allow installs in Settings"
            is UpdateState.Error -> "Try again"
            else -> "Update now"
        }
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier =
            Modifier
                .fillMaxSize()
                .background(palette.ground)
                .systemBarsPadding()
                .padding(horizontal = SikemuxSpace.s6, vertical = SikemuxSpace.s6),
    ) {
        Spacer(Modifier.weight(1f))
        BrandMark(vector = PhoneIcons.Refresh, size = 32.dp, tint = palette.accent)
        Text(
            text = "Update Sikemux to continue",
            style = typography.heading,
            color = palette.ink,
            textAlign = TextAlign.Center,
        )
        Text(
            text = "This build (${requirement.current}) is older than the minimum required (${requirement.minimum}).",
            style = typography.body,
            color = palette.secondary,
            textAlign = TextAlign.Center,
        )
        if (updateState is UpdateState.Error) {
            Text(
                text = updateState.message,
                style = typography.meta,
                color = palette.danger,
                textAlign = TextAlign.Center,
            )
        }
        Spacer(Modifier.weight(1f))
        ActionButton(
            title = buttonLabel,
            onClick = onUpdate,
            busy = busy,
            kind = ButtonKind.Primary,
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

@Composable
internal fun NewDeviceDialog(
    device: WireDevice,
    onKeep: () -> Unit,
    onRemove: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    AlertDialog(
        onDismissRequest = onKeep,
        containerColor = palette.overlay,
        titleContentColor = palette.ink,
        textContentColor = palette.secondary,
        title = { Text("New device added") },
        text = {
            Text(
                "${device.name} was added to your account. Keep it if you recognize it, " +
                    "or remove it immediately if it isn't yours.",
            )
        },
        confirmButton = {
            TextButton(onClick = onKeep) { Text("Keep", color = palette.ink) }
        },
        dismissButton = {
            TextButton(onClick = onRemove) { Text("Remove", color = palette.danger) }
        },
    )
}

@Composable
internal fun RemoveDeviceFailedDialog(
    problem: String,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = palette.overlay,
        titleContentColor = palette.ink,
        textContentColor = palette.secondary,
        title = { Text("Couldn't remove it") },
        text = { Text(problem) },
        confirmButton = {
            TextButton(onClick = onDismiss) { Text("OK", color = palette.ink) }
        },
    )
}

@Composable
internal fun HostScopedTheme(
    container: AppContainer,
    core: String?,
    content: @Composable () -> Unit,
) {
    if (core == null) {
        content()
        return
    }
    val snapshots by container.hub.snapshots.collectAsState()
    val device = container.hub.device(core)
    val published = snapshots[core]?.view?.workspace?.palette ?: device?.palette
    val palette = remember(published) { SikemuxPalette.fromPublished(published) }
    SikemuxTheme(palette = palette, content = content)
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

    val backProgress = remember { Animatable(0f) }
    var backEdge by remember { mutableIntStateOf(BackEventCompat.EDGE_LEFT) }

    LaunchedEffect(overlay) {
        if (!overlay) backProgress.snapTo(0f)
    }

    PredictiveBackHandler(enabled = predictiveBackEnabled) { progressFlow ->
        try {
            progressFlow.collect { event ->
                backEdge = event.swipeEdge
                backProgress.snapTo(event.progress.coerceIn(0f, 1f))
            }
            goBack()
        } catch (cancelled: CancellationException) {
            backProgress.animateTo(0f, SikemuxMotion.fluid(reduced))
            throw cancelled
        }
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
                        val p = backProgress.value
                        if (p > 0f && !reduced) {
                            val dir = if (backEdge == BackEventCompat.EDGE_RIGHT) -1f else 1f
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
    val hostCore =
        when (currentRoute) {
            is Route.Chat -> currentRoute.core
            is Route.NewChat -> currentRoute.core
            is Route.Call -> currentRoute.core
            is Route.Artifact -> currentRoute.core
            is Route.Pairing -> currentRoute.core
            else -> null
        }
    HostScopedTheme(container, hostCore) {
        when (currentRoute) {
            is Route.Chat -> ChatHostScreen(currentRoute, container, goBack)
            is Route.NewChat -> NewChatHostScreen(currentRoute, container, goBack)
            is Route.Call ->
                CallScreen(
                    store = container.callStore,
                    core = currentRoute.core,
                    callId = currentRoute.callId,
                    onBack = goBack,
                    onOpenCall = { core, id -> container.router.replaceTop(Route.Call(core, id)) },
                    onOpenChat = { core, agentId -> container.router.push(Route.Chat(core, agentId)) },
                    onSecure = onCallSecure,
                    hostFiles = container.hostFiles,
                )
            is Route.Artifact ->
                ArtifactScreen(
                    store = container.artifactStore,
                    item = resolveArtifactItem(container, currentRoute),
                    onBack = goBack,
                )
            is Route.Pairing ->
                PairingScreen(
                    core = currentRoute.core,
                    hub = container.hub,
                    identityStore = container.identityStore,
                    hostJoins = container.hostJoins,
                    onBack = goBack,
                    onHostSignInCode = { _ -> container.router.push(Route.HostSignIn()) },
                )
            is Route.HostSignIn ->
                HostSignInScreen(
                    store = container.accountStore,
                    onBack = goBack,
                    onDone = {
                        container.accountStore.hosts.read()
                        container.router.pop()
                    },
                )
            Route.DeleteAccount -> DeleteAccountScreen(container.accountStore, goBack)
            is Route.ShareChat -> ShareChatRoute(currentRoute, container)
            Route.Home, Route.SignIn -> Unit
        }
    }
}

package com.nodelike.sikemux.app

import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import android.widget.Toast
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import com.nodelike.sikemux.auth.WireDevice
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.MinimumVersionRequirement
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.updates.UpdateChannelSource
import com.nodelike.sikemux.updates.UpdateState
import com.nodelike.sikemux.voice.HostTheme
import java.io.File

internal fun agentNameIn(
    views: Collection<DeviceView>,
    agentId: String,
): String {
    views.forEach { view ->
        view.inbox.agents.firstOrNull { it.agentId == agentId }?.let { agent ->
            return agent.name?.let { "@$it" } ?: agent.title.ifBlank { agentId }
        }
        view.chats.firstOrNull { it.agentId == agentId }?.let { chat ->
            return chat.name?.let { "@$it" } ?: chat.title?.ifBlank { agentId } ?: agentId
        }
    }
    return agentId
}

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

/** Home wears the picked host's colours. */
@Composable
internal fun HomeTheme(
    container: AppContainer,
    content: @Composable () -> Unit,
) {
    val selection by container.hub.selection.collectAsState()
    HostScopedTheme(container, (selection as? ActiveHostSelection.Single)?.core, content)
}

internal fun hostThemes(container: AppContainer): HostTheme =
    { core, content -> HostScopedTheme(container, core, content) }

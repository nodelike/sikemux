package com.nodelike.sikemux.notify

import android.Manifest
import android.content.Intent
import android.os.Build
import android.provider.Settings
import android.text.format.DateUtils
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.nodelike.sikemux.core.NotifyPrefs
import com.nodelike.sikemux.core.NotifyWhen
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.SegmentedTrack
import com.nodelike.sikemux.design.SheetLabel
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.SwitchListRow
import com.nodelike.sikemux.design.TrackOption
import com.nodelike.sikemux.design.TrackOptions
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

private val WHEN =
    TrackOptions(
        listOf(
            TrackOption(NotifyWhen.AWAY, "When away"),
            TrackOption(NotifyWhen.ALWAYS, "Always"),
            TrackOption(NotifyWhen.OFF, "Never"),
        ),
    )

/** What reaches this phone: on or off, which kinds, when, and the agents the person muted. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun NotifySettingsSheet(
    prefs: NotifyPrefsStore,
    switch: NotifySwitch,
    agentName: (String) -> String,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val choice by prefs.choice.collectAsState()
    val current by prefs.prefs.collectAsState()
    var allowed by remember { mutableStateOf(Notifier.allowed(context)) }
    var promoted by remember { mutableStateOf(Notifier.canPostPromoted(context)) }
    var busy by remember { mutableStateOf(false) }

    RefreshOnResume {
        allowed = Notifier.allowed(context)
        promoted = Notifier.canPostPromoted(context)
        scope.launch { switch.syncWithSystem() }
    }

    fun turnOn() {
        busy = true
        scope.launch {
            allowed = switch.turnOn()
            busy = false
            if (allowed) haptics.askApprove() else haptics.errorReject()
        }
    }
    val asking =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { turnOn() }

    fun change(next: (NotifyPrefs) -> NotifyPrefs) {
        prefs.update(next)
        scope.launch { switch.shareAll() }
    }

    val on = choice == NotifyChoice.ON
    SikemuxSheet(
        onDismissRequest = onClose,
        header = {
            SwitchListRow(
                title = "Notifications",
                checked = on && allowed,
                enabled = !busy,
                onCheckedChange = { next ->
                    if (!next) {
                        haptics.select()
                        busy = true
                        scope.launch {
                            switch.turnOff()
                            busy = false
                        }
                    } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                        asking.launch(Manifest.permission.POST_NOTIFICATIONS)
                    } else {
                        turnOn()
                    }
                },
                detail = { Detail("Cards from your hosts when an agent needs you or finishes.") },
            )
            if (on && !allowed) Blocked { context.startActivity(systemSettings(context.packageName)) }
        },
    ) {
        if (!on || !allowed) return@SikemuxSheet

        Column(modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
            SheetLabel("Tell me when")
            SwitchListRow(
                title = "An agent needs you",
                checked = current.needsYou,
                onCheckedChange = { next ->
                    haptics.select()
                    change { it.copy(needsYou = next) }
                },
            )
            SwitchListRow(
                title = "An agent finishes",
                checked = current.finished,
                onCheckedChange = { next ->
                    haptics.select()
                    change { it.copy(finished = next) }
                },
            )
            SwitchListRow(
                title = "Something goes wrong",
                checked = current.problems,
                onCheckedChange = { next ->
                    haptics.select()
                    change { it.copy(problems = next) }
                },
            )

            SheetLabel("Only while")
            SegmentedTrack(
                options = WHEN,
                selectedValue = current.`when`,
                onSelect = { next ->
                    haptics.tabSwitch()
                    change { it.copy(`when` = next) }
                },
            )

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA && !promoted) {
                LiveUpdatesHint {
                    runCatching {
                        context.startActivity(Notifier.promotedSettingsIntent(context.packageName))
                    }.onFailure {
                        context.startActivity(systemSettings(context.packageName))
                    }
                }
            }

            val mutes = current.mutes
            if (mutes.isNotEmpty()) {
                SheetLabel("Muted agents")
                mutes.forEach { mute ->
                    ListRow(
                        title = agentName(mute.agentId),
                        detail =
                            mute.until?.let {
                                "Until ${DateUtils.formatDateTime(context, it, DateUtils.FORMAT_SHOW_TIME)}"
                            } ?: "Until it stops",
                        end = {
                            SikemuxChip(title = "Unmute", onClick = {
                                haptics.select()
                                prefs.unmute(mute.agentId)
                                scope.launch { switch.shareAll() }
                            })
                        },
                    )
                }
                Spacer(Modifier.height(SikemuxSpace.s4))
            }
        }
    }
}

private fun systemSettings(packageName: String) =
    Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
        .putExtra(Settings.EXTRA_APP_PACKAGE, packageName)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

@Composable
private fun Blocked(openSettings: () -> Unit) {
    Detail("Android has notifications for Sikemux turned off.")
    ActionButton(title = "Open settings", onClick = openSettings, kind = ButtonKind.Neutral)
}

@Composable
private fun RefreshOnResume(onResume: () -> Unit) {
    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner) {
        val observer =
            LifecycleEventObserver { _, event ->
                if (event == Lifecycle.Event.ON_RESUME) onResume()
            }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
}

@Composable
private fun LiveUpdatesHint(openSettings: () -> Unit) {
    SheetLabel("Live updates")
    Detail("Allow live updates in Android settings to keep running agents in your status bar and HyperIsland.")
    Spacer(Modifier.height(SikemuxSpace.s2))
    ActionButton(title = "Enable live updates", onClick = openSettings, kind = ButtonKind.Neutral)
}

@Composable
private fun Detail(text: String) {
    Text(text = text, style = SikemuxTheme.typography.meta, color = SikemuxTheme.palette.tertiary)
}

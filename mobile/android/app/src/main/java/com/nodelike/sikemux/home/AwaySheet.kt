package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostCalls
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.SettleParams
import com.nodelike.sikemux.core.SnoozeParams
import com.nodelike.sikemux.core.SnoozePreset
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SheetMenuItem
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import uniffi.sikemux_mobile.ConnectionInterface

private const val DEFAULT_SNOOZE_MS = 60L * 60_000L

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AwaySheet(
    core: String,
    shown: AgentShown,
    hub: Hub,
    toast: AwayToastController,
    onDismiss: () -> Unit,
    onDone: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val connection = hub.live(core).connection

    var presets by remember(core, shown.agentId) { mutableStateOf<List<SnoozePreset>>(emptyList()) }
    var typed by remember(shown.agentId) { mutableStateOf("") }
    var failed by remember(shown.agentId) { mutableStateOf<String?>(null) }

    LaunchedEffect(core, shown.agentId, connection) {
        if (connection == null) return@LaunchedEffect
        presets = runCatching { HostCalls.invoke(connection, PhoneCall.SnoozePresets) }.getOrDefault(emptyList())
    }

    val ids = listOf(shown.agentId)
    val snoozed = shown.snoozedUntil != null
    val settled = shown.settledAt != null

    fun performAction(
        optimistic: (AgentShown) -> AgentShown,
        said: AwayNoteState?,
        work: suspend (ConnectionInterface) -> Unit,
    ) {
        if (connection == null) {
            haptics.errorReject()
            failed = "Not connected to the host."
            return
        }
        haptics.tabSwitch()
        val overlay = hub.applyOverlay(core) { view -> patchAgents(view, ids, optimistic) }
        if (said != null) toast.show(said)
        onDismiss()
        onDone?.invoke()
        scope.launch {
            try {
                work(connection)
                overlay.settle()
            } catch (error: Throwable) {
                overlay.rollback()
                haptics.errorReject()
                toast.show(AwayNoteState(text = problemOf(error), failed = true))
            }
        }
    }

    fun snoozeUntil(
        until: Long?,
        words: String? = null,
    ) {
        val optimisticUntil = until ?: words?.let { System.currentTimeMillis() + DEFAULT_SNOOZE_MS }
        val said =
            if (until != null || words != null) {
                AwayNoteState(
                    text = if (until != null) "Snoozed until ${formatClockShort(until)}" else "Snoozed",
                    onUndo = {
                        launchAwayUndo(
                            scope,
                            hub,
                            core,
                            ids,
                            toast,
                            haptics::errorReject,
                            { it.copy(snoozedUntil = null) },
                        ) { conn ->
                            HostCalls.invoke(conn, PhoneCall.SnoozeAgents, SnoozeParams(agentIds = ids, until = null))
                        }
                    },
                )
            } else {
                null
            }
        performAction(optimistic = { it.copy(snoozedUntil = optimisticUntil) }, said = said) { conn ->
            HostCalls.invoke(conn, PhoneCall.SnoozeAgents, SnoozeParams(agentIds = ids, until = until, typed = words))
        }
    }

    SikemuxSheet(
        onDismissRequest = onDismiss,
        header = {
            Text(
                text = if (snoozed) "${shown.title} is snoozed" else "Snooze ${shown.title}",
                style = typography.ui(16f, FontWeight.SemiBold),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
            )
        },
    ) {
        Column(modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
            if (snoozed) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                    modifier = Modifier.padding(top = SikemuxSpace.s2),
                ) {
                    SheetMenuItem(
                        label = "Wake now",
                        leadingIcon = { BrandMark(vector = PhoneIcons.Clock, size = 18.dp, tint = palette.ink) },
                        onClick = { snoozeUntil(until = null) },
                    )
                }
            } else {
                SnoozePresetsBlock(
                    presets = presets,
                    typed = typed,
                    onTypedChange = {
                        typed = it
                        failed = null
                    },
                    onPickPreset = { snoozeUntil(it) },
                    onSubmitTyped = {
                        val trimmed = typed.trim()
                        if (trimmed.isNotEmpty()) snoozeUntil(until = null, words = trimmed)
                    },
                )
            }

            if (failed != null) {
                Text(
                    text = failed.orEmpty(),
                    style = typography.meta,
                    color = palette.danger,
                    modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s2),
                )
            }

            AwaySettleSection(
                settled = settled,
                onRestore = {
                    performAction(optimistic = { it.copy(settledAt = null) }, said = null) { conn ->
                        HostCalls.invoke(conn, PhoneCall.SettleAgents, SettleParams(agentIds = ids, settled = false))
                    }
                },
                onSettle = {
                    val now = System.currentTimeMillis()
                    performAction(
                        optimistic = { it.copy(settledAt = now) },
                        said =
                            AwayNoteState(
                                text = "Settled",
                                onUndo = {
                                    launchAwayUndo(
                                        scope,
                                        hub,
                                        core,
                                        ids,
                                        toast,
                                        haptics::errorReject,
                                        { it.copy(settledAt = null) },
                                    ) { conn ->
                                        HostCalls.invoke(
                                            conn,
                                            PhoneCall.SettleAgents,
                                            SettleParams(agentIds = ids, settled = false),
                                        )
                                    }
                                },
                            ),
                    ) { conn ->
                        HostCalls.invoke(conn, PhoneCall.SettleAgents, SettleParams(agentIds = ids, settled = true))
                    }
                },
            )
        }
    }
}

@Composable
private fun AwaySettleSection(
    settled: Boolean,
    onRestore: () -> Unit,
    onSettle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.padding(top = SikemuxSpace.s2h),
    ) {
        if (settled) {
            SheetMenuItem(
                label = "Restore",
                leadingIcon = { BrandMark(vector = PhoneIcons.Restore, size = 18.dp, tint = palette.ink) },
                onClick = onRestore,
            )
        } else {
            SheetMenuItem(
                label = "Settle",
                leadingIcon = { BrandMark(vector = PhoneIcons.Check, size = 18.dp, tint = palette.ink) },
                onClick = onSettle,
            )
        }
    }
}

@Composable
private fun SnoozePresetsBlock(
    presets: List<SnoozePreset>,
    typed: String,
    onTypedChange: (String) -> Unit,
    onPickPreset: (Long) -> Unit,
    onSubmitTyped: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(modifier = Modifier.padding(top = SikemuxSpace.s1)) {
        SnoozePresetRows(presets = presets, onPick = onPickPreset)
        val fieldShape = RoundedCornerShape(SikemuxRadius.row)
        Box(
            contentAlignment = Alignment.CenterStart,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(top = SikemuxSpace.s2)
                    .height(44.dp)
                    .clip(fieldShape)
                    .background(palette.sunken)
                    .border(1.dp, palette.border, fieldShape)
                    .padding(horizontal = SikemuxSpace.s3h),
        ) {
            if (typed.isEmpty()) {
                Text(
                    text = "Or type a time: fri 2pm, in 90m",
                    style = typography.ui(15f),
                    color = palette.tertiary,
                )
            }
            BasicTextField(
                value = typed,
                onValueChange = onTypedChange,
                singleLine = true,
                textStyle = typography.ui(15f).copy(color = palette.ink),
                cursorBrush = SolidColor(palette.accent),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { onSubmitTyped() }),
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

/** The host's snooze times, each a row with its label and the clock time it ends. */
@Composable
fun SnoozePresetRows(
    presets: List<SnoozePreset>,
    onPick: (Long) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    presets.forEach { preset ->
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .defaultMinSize(minHeight = 48.dp)
                    .clip(RoundedCornerShape(SikemuxRadius.rowPress))
                    .clickable(role = Role.Button, onClick = { onPick(preset.until) })
                    .padding(horizontal = SikemuxSpace.s2h),
        ) {
            Text(
                text = preset.label,
                style = typography.ui(15f),
                color = palette.inkDim,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = formatClockShort(preset.until),
                style = typography.meta.copy(fontFeatureSettings = "tnum"),
                color = palette.tertiary,
            )
        }
    }
}

private fun launchAwayUndo(
    scope: CoroutineScope,
    hub: Hub,
    core: String,
    ids: List<String>,
    toast: AwayToastController,
    onReject: () -> Unit,
    optimistic: (AgentShown) -> AgentShown,
    call: suspend (ConnectionInterface) -> Unit,
) {
    val liveConn = hub.live(core).connection ?: return
    val undoOverlay = hub.applyOverlay(core) { view -> patchAgents(view, ids, optimistic) }
    scope.launch {
        try {
            call(liveConn)
            undoOverlay.settle()
        } catch (error: Throwable) {
            undoOverlay.rollback()
            onReject()
            toast.show(AwayNoteState(text = problemOf(error), failed = true))
        }
    }
}

private fun patchAgents(
    view: DeviceView,
    ids: List<String>,
    update: (AgentShown) -> AgentShown,
): DeviceView {
    val idSet = ids.toHashSet()
    var changed = false
    val next =
        view.inbox.agents.map { agent ->
            if (agent.agentId !in idSet) {
                agent
            } else {
                changed = true
                update(agent)
            }
        }
    return if (changed) view.copy(inbox = view.inbox.copy(agents = next)) else view
}

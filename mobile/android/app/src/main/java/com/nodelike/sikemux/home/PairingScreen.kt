package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceChange
import com.nodelike.sikemux.core.DeviceIdentityStore
import com.nodelike.sikemux.core.DeviceInfo
import com.nodelike.sikemux.core.HostCalls
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PairingAnswer
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.RemotePairing
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

@Composable
fun PairingScreen(
    core: String,
    hub: Hub,
    identityStore: DeviceIdentityStore,
    hostJoins: HostJoins?,
    onBack: () -> Unit,
    onHostSignInCode: (code: String, serverOrigin: String?) -> Unit,
    modifier: Modifier = Modifier,
    onScanQr: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()

    DisposableEffect(hub, core) {
        val watch = hub.watch(core)
        onDispose { watch.close() }
    }

    val snapshots by hub.snapshots.collectAsState()
    val isOpen = snapshots[core]?.isOpen == true
    val hostName = hub.device(core)?.displayName ?: "Host"

    var pairing by remember(core) { mutableStateOf<RemotePairing?>(null) }
    var problem by remember(core) { mutableStateOf<String?>(null) }
    var busyId by remember(core) { mutableStateOf<String?>(null) }
    var editingDevice by remember(core) { mutableStateOf<DeviceInfo?>(null) }
    var refreshTick by remember(core) { mutableIntStateOf(0) }
    var phoneId by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(identityStore) {
        phoneId = runCatching { identityStore.deviceIdentity().id() }.getOrNull()
    }

    LaunchedEffect(core, isOpen, refreshTick) {
        val connection = hub.live(core).connection ?: return@LaunchedEffect
        try {
            pairing = HostCalls.invoke(connection, PhoneCall.Pairing)
            problem = null
        } catch (error: Throwable) {
            problem = problemOf(error)
        }
    }

    fun mutatePairing(
        id: String,
        action: suspend (uniffi.sikemux_mobile.ConnectionInterface) -> RemotePairing,
    ) {
        if (busyId != null) return
        val connection = hub.live(core).connection ?: return
        busyId = id
        scope.launch {
            try {
                pairing = action(connection)
                problem = null
                haptics.askApprove()
            } catch (error: Throwable) {
                haptics.errorReject()
                problem = problemOf(error)
                refreshTick += 1
            } finally {
                busyId = null
            }
        }
    }

    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding()
                .navigationBarsPadding(),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
        ) {
            IconActionButton(onClick = onBack, contentDescription = "Back", tint = palette.ink) {
                BrandMark(vector = PhoneIcons.Back, size = 20.dp, tint = palette.ink)
            }
            Text(
                text = "Paired devices",
                style = typography.heading,
                color = palette.ink,
                modifier = Modifier.weight(1f),
            )
            IconActionButton(
                onClick = {
                    haptics.tabSwitch()
                    refreshTick += 1
                },
                contentDescription = "Refresh",
                tint = palette.secondary,
            ) {
                BrandMark(vector = PhoneIcons.Refresh, size = 18.dp, tint = palette.secondary)
            }
        }

        Column(
            modifier =
                Modifier
                    .weight(1f)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = SikemuxSpace.s4)
                    .padding(bottom = SikemuxSpace.s6),
        ) {
            ApprovalSettingRow(core = core, hub = hub, isOpen = isOpen)

            val data = pairing
            if (data != null) {
                PairingSections(
                    data = data,
                    phoneId = phoneId,
                    busyId = busyId,
                    nowMs = System.currentTimeMillis(),
                    onAnswer = { id, access ->
                        mutatePairing(id) { conn ->
                            HostCalls.invoke(
                                conn,
                                PhoneCall.AnswerPairing,
                                PairingAnswer(id = id, allow = access != null, access = access ?: DeviceAccess.WATCH),
                            )
                        }
                    },
                    onEditDevice = { editingDevice = it },
                )
            } else if (problem == null) {
                Text(
                    text = "Asking $hostName…",
                    style = typography.meta,
                    color = palette.tertiary,
                    modifier = Modifier.padding(top = SikemuxSpace.s4),
                )
            }

            if (problem != null) {
                Text(
                    text = problem.orEmpty(),
                    style = typography.meta,
                    color = palette.danger,
                    modifier = Modifier.padding(top = SikemuxSpace.s3),
                )
            }

            PairByCodeSection(hostJoins = hostJoins, onHostSignInCode = onHostSignInCode, onScanQr = onScanQr)
        }
    }

    val editing = editingDevice
    if (editing != null) {
        DeviceAccessSheet(
            device = editing,
            onChangeAccess = { nextAccess ->
                if (nextAccess == null) editingDevice = null
                mutatePairing(editing.id) { conn ->
                    HostCalls.invoke(conn, PhoneCall.ChangeDevice, DeviceChange(id = editing.id, access = nextAccess))
                }
            },
            onDismiss = { editingDevice = null },
        )
    }
}

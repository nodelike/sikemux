package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import com.nodelike.sikemux.chat.dock.DockActs
import com.nodelike.sikemux.chat.dock.DockAgent
import com.nodelike.sikemux.chat.dock.DockWork
import com.nodelike.sikemux.chat.dock.teammatesOf
import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun rememberDockWork(
    agentId: String,
    view: DeviceView?,
    rows: ChatRows,
): DockWork {
    val teammates = remember(view?.inbox, agentId) { teammatesOf(view?.inbox, agentId) }
    val head = rows.head
    return remember(teammates, head) {
        DockWork(
            teammates = teammates,
            subagents = head.runningSubagents,
            tasks = head.tasks,
            queued = head.queued,
            mail = head.mail.orEmpty(),
            plan = head.plan.orEmpty(),
            handoff = head.handoff,
        )
    }
}

internal fun dockActs(
    hub: Hub,
    session: ChatSession,
    state: ChatSessionState,
    header: ChatScreenHeaderInfo,
    catalog: List<CatalogAgent>,
    navigation: ChatScreenNavigation,
    onOpenSubagent: (String) -> Unit,
): DockActs =
    DockActs(
        agent =
            DockAgent(
                provider = header.provider,
                label = catalog.firstOrNull { it.type == header.provider }?.label ?: header.provider,
            ),
        canAct = !header.watchOnly,
        stopping = state.stoppingTasks,
        makerOf = { cli -> catalog.firstOrNull { it.type == cli }?.let { it.maker ?: it.label } ?: cli },
        canOpen = { it.hostId == null || hub.device(it.hostId) != null },
        onOpenTeammate = {
            Haptics.tabSwitch()
            navigation.onOpenTeammate(it)
        },
        onOpenSubagent = {
            Haptics.tabSwitch()
            onOpenSubagent(it)
        },
        onStop = { ids ->
            Haptics.askDeny()
            ids.forEach(session::stopTask)
        },
        onSteer =
            session::steerQueued.takeIf {
                state.rows.head.capabilities.steering == true && state.rows.running && !header.watchOnly
            },
        onDropQueued = session::dropQueued,
        onDropHandoff = session::dropHandoff,
    )

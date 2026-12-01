package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import com.nodelike.sikemux.core.HostJoinState
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
internal fun HomeTopBar(
    singleHost: Boolean,
    activeEntry: UnifiedHostEntry?,
    searching: Boolean,
    showNewChatAll: Boolean,
    onSearch: () -> Unit,
    onNewChatSingle: (UnifiedHostEntry) -> Unit,
    onNewChatAll: () -> Unit,
    onOpenHosts: () -> Unit,
    accountButton: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current

    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(
                    start = SikemuxSpace.s4,
                    end = SikemuxSpace.s2,
                    top = SikemuxSpace.s1,
                    bottom = SikemuxSpace.s1,
                ),
    ) {
        if (singleHost && activeEntry != null) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.weight(1f),
            ) {
                Text(
                    text = activeEntry.name,
                    style = typography.title,
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                StatusDot(
                    color =
                        when {
                            activeEntry.showOnline -> palette.live
                            activeEntry.connecting -> palette.warn
                            else -> palette.danger
                        },
                    size = 7.dp,
                )
            }
        } else {
            Text(text = "Home", style = typography.title, color = palette.ink, modifier = Modifier.weight(1f))
        }

        if (activeEntry != null) {
            if (activeEntry.view != null && activeEntry.status.online && !searching) {
                IconActionButton(
                    onClick = {
                        haptics.tabSwitch()
                        onSearch()
                    },
                    contentDescription = "Search chats",
                    tint = palette.tertiary,
                ) {
                    BrandMark(vector = PhoneIcons.Search, size = 19.dp, tint = palette.tertiary)
                }
            }
            if (activeEntry.view != null && activeEntry.full && activeEntry.status.online) {
                IconActionButton(
                    onClick = {
                        haptics.tabSwitch()
                        onNewChatSingle(activeEntry)
                    },
                    contentDescription = "New chat",
                    tint = palette.ink,
                ) {
                    BrandMark(vector = PhoneIcons.Plus, size = 20.dp, tint = palette.ink)
                }
            }
            if (singleHost) {
                IconActionButton(
                    onClick = {
                        haptics.tabSwitch()
                        onOpenHosts()
                    },
                    contentDescription = "Manage hosts",
                    tint = palette.tertiary,
                ) {
                    BrandMark(vector = PhoneIcons.More, size = 19.dp, tint = palette.tertiary)
                }
            }
        } else if (showNewChatAll) {
            IconActionButton(
                onClick = {
                    haptics.tabSwitch()
                    onNewChatAll()
                },
                contentDescription = "New chat",
                tint = palette.ink,
            ) {
                BrandMark(vector = PhoneIcons.Plus, size = 20.dp, tint = palette.ink)
            }
        }

        accountButton()
    }
}

@Composable
internal fun HomePanesContainer(
    hostEntries: List<UnifiedHostEntry>,
    selectedCore: String?,
    selectedUnpaired: AccountHostInfo?,
    keptCores: List<String>,
    unpaired: List<AccountHostInfo>,
    joinStates: Map<String, HostJoinState>,
    searchingCore: String?,
    hub: Hub,
    hostJoins: HostJoins?,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    initialTab: HomeTab,
    backEnabled: Boolean,
    callbacks: HomeCallbacks,
    onCloseSearch: () -> Unit,
    asksTabContent: (@Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: ProjectInfo?) -> Unit)?,
    artifactsTabContent: (
        @Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: ProjectInfo?) -> Unit
    )?,
    modifier: Modifier = Modifier,
) {
    val singleAsksSlot: (@Composable (String, ProjectInfo?) -> Unit)? =
        asksTabContent?.let { slot -> { core, scope -> slot(hostEntries, core, scope) } }
    val singleArtifactsSlot: (@Composable (String, ProjectInfo?) -> Unit)? =
        artifactsTabContent?.let { slot -> { core, scope -> slot(hostEntries, core, scope) } }

    if (hostEntries.size == 1 && unpaired.isEmpty()) {
        val only = hostEntries.first()
        HostBody(
            entry = only,
            hub = hub,
            hostJoins = hostJoins,
            foldedStore = foldedStore,
            toast = toast,
            searching = searchingCore == only.core,
            onCloseSearch = onCloseSearch,
            callbacks = callbacks,
            initialTab = initialTab,
            backEnabled = backEnabled,
            asksTabContent = singleAsksSlot,
            artifactsTabContent = singleArtifactsSlot,
            modifier = modifier,
        )
        return
    }

    Box(modifier = modifier) {
        KeptPaneSlot(active = selectedCore == null) {
            UnifiedHome(
                hosts = hostEntries,
                unpaired = unpaired,
                joinStates = joinStates,
                hub = hub,
                hostJoins = hostJoins,
                foldedStore = foldedStore,
                toast = toast,
                callbacks = callbacks,
                initialTab = initialTab,
                backEnabled = backEnabled && selectedCore == null,
                asksTabContent = asksTabContent?.let { slot -> { list -> slot(list, null, null) } },
                artifactsTabContent = artifactsTabContent?.let { slot -> { list -> slot(list, null, null) } },
            )
        }

        keptCores.forEach { core ->
            val entry = hostEntries.firstOrNull { it.core == core } ?: return@forEach
            val active = selectedCore == core
            KeptPaneSlot(active = active) {
                HostBody(
                    entry = entry,
                    hub = hub,
                    hostJoins = hostJoins,
                    foldedStore = foldedStore,
                    toast = toast,
                    searching = active && searchingCore == core,
                    onCloseSearch = onCloseSearch,
                    callbacks = callbacks,
                    initialTab = initialTab,
                    backEnabled = backEnabled && active,
                    asksTabContent = singleAsksSlot,
                    artifactsTabContent = singleArtifactsSlot,
                )
            }
        }

        if (selectedUnpaired != null) {
            KeptPaneSlot(active = true) {
                UnpairedAccountHostBody(host = selectedUnpaired, hostJoins = hostJoins)
            }
        }
    }
}

@Composable
private fun KeptPaneSlot(
    active: Boolean,
    content: @Composable () -> Unit,
) {
    val slotModifier =
        Modifier
            .fillMaxSize()
            .zIndex(if (active) 1f else 0f)
            .alpha(if (active) 1f else 0f)
            .then(
                if (active) {
                    Modifier.pointerInput(Unit) {}
                } else {
                    Modifier.clearAndSetSemantics {}
                },
            )
    val parentActive = LocalAnimationsActive.current
    Box(modifier = slotModifier) {
        CompositionLocalProvider(LocalAnimationsActive provides (parentActive && active)) {
            content()
        }
    }
}

@Composable
internal fun HomePairedSheets(
    hostsSheetOpen: Boolean,
    newChatPickerOpen: Boolean,
    hostEntries: List<UnifiedHostEntry>,
    fullAccessHosts: List<UnifiedHostEntry>,
    accountState: AccountHostsState,
    selectedCore: String?,
    manageHostCore: String?,
    hub: Hub,
    hostJoins: HostJoins?,
    callbacks: HomeCallbacks,
    onSelectHost: (String?) -> Unit,
    onDismissHosts: () -> Unit,
    onDismissNewChat: () -> Unit,
) {
    if (hostsSheetOpen) {
        HostsSheet(
            hosts = hostEntries,
            accountState = accountState,
            selectedCore = selectedCore,
            initialManageCore = manageHostCore,
            hub = hub,
            hostJoins = hostJoins,
            onSelect = onSelectHost,
            onOpenPairing = callbacks.onOpenPairing,
            onOpenHostSignIn = callbacks.onOpenHostSignIn,
            onDismiss = onDismissHosts,
        )
    }

    if (newChatPickerOpen) {
        NewChatHostSheet(
            hosts = fullAccessHosts,
            onPick = { core -> callbacks.onOpenNewChat(core, null) },
            onDismiss = onDismissNewChat,
        )
    }
}

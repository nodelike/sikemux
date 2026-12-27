package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import com.nodelike.sikemux.core.HostJoinState
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.LimitsStore
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.orgOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot
import com.nodelike.sikemux.haptics.LocalHaptics

private val SCOPE_CHIP_SHAPE = RoundedCornerShape(10.dp)

@Composable
internal fun HomeTopBar(
    activeTab: HomeTab,
    singleHost: Boolean,
    activeEntry: UnifiedHostEntry?,
    searching: Boolean,
    onOpenSidebar: () -> Unit,
    onSearch: () -> Unit,
    limitsStore: LimitsStore? = null,
    onOpenLimits: () -> Unit = {},
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current

    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(
                    start = 6.dp,
                    end = SikemuxSpace.s2,
                    top = SikemuxSpace.s1,
                    bottom = SikemuxSpace.s1,
                ),
    ) {
        IconActionButton(
            onClick = {
                haptics.tabSwitch()
                onOpenSidebar()
            },
            contentDescription = "Open sidebar",
            tint = palette.secondary,
        ) {
            BrandMark(vector = PhoneIcons.Menu, size = 21.dp, tint = palette.secondary)
        }

        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.weight(1f).padding(start = 2.dp),
        ) {
            Text(
                text = activeTab.label,
                style = SikemuxTheme.typography.ui(24f, FontWeight.SemiBold).copy(letterSpacing = (-0.7).sp),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (singleHost && activeEntry != null && !activeEntry.showOnline) {
                StatusDot(
                    color = if (activeEntry.connecting) palette.warn else palette.danger,
                    size = 7.dp,
                )
            }
        }

        val showSearch = canShowTopBarSearch(activeEntry, searching, activeTab)
        if (showSearch) {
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

        if (limitsStore != null) {
            LimitsHeaderButton(
                store = limitsStore,
                coreFilter = activeEntry?.core,
                onClick = onOpenLimits,
            )
        }
    }
}

@Composable
internal fun ActiveProjectScopeBar(
    project: SidebarProject,
    onOpenSidebar: () -> Unit,
    onClear: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s4).padding(bottom = SikemuxSpace.s2),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier =
                Modifier
                    .height(30.dp)
                    .clip(SCOPE_CHIP_SHAPE)
                    .background(palette.raised)
                    .border(1.dp, palette.border, SCOPE_CHIP_SHAPE)
                    .clickable(
                        role = Role.Button,
                        onClick = {
                            haptics.tabSwitch()
                            onOpenSidebar()
                        },
                    )
                    .padding(start = 9.dp, end = 4.dp),
        ) {
            ProjectGlyph(org = project.org, size = 14.dp)
            Text(
                text = project.name,
                style = SikemuxTheme.typography.ui(13f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(24.dp)
                        .clip(SCOPE_CHIP_SHAPE)
                        .clickable(
                            role = Role.Button,
                            onClick = {
                                haptics.tabSwitch()
                                onClear()
                            },
                        )
                        .semantics { contentDescription = "Clear project filter" },
            ) {
                BrandMark(vector = PhoneIcons.Close, size = 12.dp, tint = palette.tertiary)
            }
        }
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
    activeTab: HomeTab,
    selectedUnifiedProject: SidebarProject?,
    backEnabled: Boolean,
    callbacks: HomeCallbacks,
    onCloseSearch: () -> Unit,
    asksTabContent: (@Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: SidebarProject?) -> Unit)?,
    artifactsTabContent: (
        @Composable (hosts: List<UnifiedHostEntry>, singleCore: String?, scope: SidebarProject?) -> Unit
    )?,
    modifier: Modifier = Modifier,
) {
    val singleAsksSlot: (@Composable (String, ProjectInfo?) -> Unit)? =
        asksTabContent?.let { slot ->
            { core, project ->
                val sidebarProject = project?.let { singleProjectScope(hostEntries, core, it) }
                slot(hostEntries, core, sidebarProject)
            }
        }
    val singleArtifactsSlot: (@Composable (String, ProjectInfo?) -> Unit)? =
        artifactsTabContent?.let { slot ->
            { core, project ->
                val sidebarProject = project?.let { singleProjectScope(hostEntries, core, it) }
                slot(hostEntries, core, sidebarProject)
            }
        }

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
            activeTab = activeTab,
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
                activeTab = activeTab,
                selectedProject = selectedUnifiedProject,
                asksTabContent = asksTabContent?.let { slot -> { list, project -> slot(list, null, project) } },
                artifactsTabContent =
                    artifactsTabContent?.let { slot ->
                        { list, project -> slot(list, null, project) }
                    },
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
                    activeTab = activeTab,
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

private fun canShowTopBarSearch(
    activeEntry: UnifiedHostEntry?,
    searching: Boolean,
    activeTab: HomeTab,
): Boolean {
    val onlineWithView = activeEntry?.view != null && activeEntry.status.online
    return onlineWithView && !searching && activeTab != HomeTab.Artifacts
}

private fun singleProjectScope(
    hosts: List<UnifiedHostEntry>,
    core: String,
    project: ProjectInfo,
): SidebarProject =
    SidebarProject(
        key = project.id,
        name = project.name,
        org = hosts.firstOrNull { it.core == core }?.view?.workspace?.orgOf(project),
        pathsByCore = mapOf(core to setOf(project.path)),
        projectIdsByCore = mapOf(core to setOf(project.id)),
        primaryProject = project,
    )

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
    limitsSheetOpen: Boolean,
    hostEntries: List<UnifiedHostEntry>,
    accountState: AccountHostsState,
    selectedCore: String?,
    manageHostCore: String?,
    hub: Hub,
    hostJoins: HostJoins?,
    limitsStore: LimitsStore?,
    callbacks: HomeCallbacks,
    onSelectHost: (String?) -> Unit,
    onDismissHosts: () -> Unit,
    onDismissLimits: () -> Unit,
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
    if (limitsSheetOpen && limitsStore != null) {
        LimitsSheet(
            store = limitsStore,
            hosts = hostEntries,
            initialCoreFilter = selectedCore,
            onDismiss = onDismissLimits,
        )
    }
}

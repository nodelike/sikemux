package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.browser.BrowserPreviewCard
import com.nodelike.sikemux.core.CallFront
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

/** Whether [call] has anything to show between its question and its context. */
internal fun heroShows(call: PersonCall): Boolean {
    val front = call.front?.takeUnless { it is CallFront.Tab && CallWords.isInternalPageUrl(it.url) }
    return call.tab != null || front != null || call.link != null || CallWords.pages(call).isNotEmpty() ||
        call.options.any { !it.picture.isNullOrBlank() } || StoryDeckRules.leadEvidence(call) != null
}

@Composable
internal fun StoryDeckHero(
    hub: Hub,
    core: String,
    call: PersonCall,
    crew: AskCrew,
    explicitChoice: List<String>,
    canAnswer: Boolean,
    hostFiles: HostFiles?,
    onOpenArtifact: (pageId: String, title: String) -> Unit,
    onTakeOverTab: () -> Unit,
    onOpenFrontTab: (CallFront.Tab) -> Unit,
    onOpenLink: (String) -> Unit,
    onSelectOption: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val tab = call.tab
    val front = call.front?.takeUnless { it is CallFront.Tab && CallWords.isInternalPageUrl(it.url) }
    val picturedOptions = remember(call.options) { call.options.filter { !it.picture.isNullOrBlank() } }
    val leadEvidence = remember(call) { StoryDeckRules.leadEvidence(call) }
    val pages = remember(call.page, call.morePages) { CallWords.pages(call) }

    if (tab != null) {
        BrowserPreviewCard(
            hub = hub,
            core = core,
            tab = tab,
            canInteract = canAnswer,
            onTakeOver = onTakeOverTab,
            onOpenUrlFallback = onOpenLink,
            modifier = modifier,
        )
        return
    }
    Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2), modifier = modifier) {
        if (front != null) {
            CallFrontTile(
                hub = hub,
                core = core,
                call = call,
                crew = crew,
                front = front,
                onOpenTab = onOpenFrontTab,
            )
        }
        when {
            picturedOptions.isNotEmpty() -> {
                VisualOptionsHero(
                    core = core,
                    call = call,
                    picturedOptions = picturedOptions,
                    explicitChoice = explicitChoice,
                    hostFiles = hostFiles,
                    onSelectOption = onSelectOption,
                    onOpenArtifact = onOpenArtifact,
                )
            }
            pages.isNotEmpty() -> {
                CallPagesTile(
                    core = core,
                    call = call,
                    hostFiles = hostFiles,
                    onOpenArtifact = onOpenArtifact,
                )
            }
            leadEvidence != null -> {
                val first = leadEvidence
                first.picture?.let { path ->
                    Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1)) {
                        CallHostPicture(core = core, path = path, description = first.what, hostFiles = hostFiles)
                        if (first.what.isNotBlank()) {
                            Text(
                                text = first.what,
                                style = SikemuxTheme.typography.meta,
                                color = SikemuxTheme.palette.tertiary,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }
            call.link != null -> {
                CallLinkTile(link = call.link!!, onOpen = { onOpenLink(call.link!!.url) })
            }
        }
    }
}

@Composable
private fun CallFrontTile(
    hub: Hub,
    core: String,
    call: PersonCall,
    crew: AskCrew,
    front: CallFront,
    onOpenTab: (CallFront.Tab) -> Unit,
) {
    when (front) {
        is CallFront.Tab -> CallFrontTabRow(call, crew, front, onOpenTab)
        is CallFront.Simulator -> CallFrontSimulatorRow(hub, core, call, crew, front)
        is CallFront.Unknown -> Unit
    }
}

@Composable
private fun CallFrontTabRow(
    call: PersonCall,
    crew: AskCrew,
    tab: CallFront.Tab,
    onOpenTab: (CallFront.Tab) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val host = remember(tab.url) { CallWords.tabHostLabel(tab.url) }
    val title = tab.title.trim().ifEmpty { host.ifEmpty { tab.url } }
    val owner = remember(call, tab.agentId, crew) { CallWords.frontOwnerName(call, tab.agentId, crew) }
    val meta = if (host.isEmpty()) "@$owner's browser tab" else "@$owner's browser tab · $host"
    val icon = remember(tab.url) { CallWords.serviceMarkIcon(tab.url)?.let(PhoneIcons::named) ?: PhoneIcons.Globe }
    val shape = RoundedCornerShape(SikemuxRadius.control)

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .clickable(role = Role.Button) {
                    Haptics.tabSwitch()
                    onOpenTab(tab)
                }.semantics(mergeDescendants = true) { contentDescription = "$title, $meta" }
                .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s2),
    ) {
        FrontThumb(icon = icon)
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s0)) {
            Text(
                text = title,
                style = typography.ui(14f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = meta,
                style = typography.ui(12f),
                color = palette.inkFaint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        BrandMark(vector = PhoneIcons.Chevron, size = 12.dp, tint = palette.rest)
    }
}

@Composable
private fun CallFrontSimulatorRow(
    hub: Hub,
    core: String,
    call: PersonCall,
    crew: AskCrew,
    sim: CallFront.Simulator,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val owner = remember(call, sim.agentId, crew) { CallWords.frontOwnerName(call, sim.agentId, crew) }
    val meta = "@$owner's simulator"
    val device = hub.device(core)
    val hostName = device?.displayName ?: "Host"
    val viewKind = hub.snapshots.value[core]?.view?.hostKind?.takeIf { it != HostKind.UNKNOWN }
    val hostKind = viewKind ?: device?.kind ?: HostKind.LAPTOP
    val hostIcon = if (hostKind == HostKind.SERVER) PhoneIcons.Server else PhoneIcons.Laptop
    val shape = RoundedCornerShape(SikemuxRadius.control)

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .semantics(mergeDescendants = true) { contentDescription = "${sim.device}, $meta, On $hostName" }
                .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s2),
    ) {
        FrontThumb(icon = PhoneIcons.Phone)
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s0)) {
            Text(
                text = sim.device,
                style = typography.ui(14f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = meta,
                style = typography.ui(12f),
                color = palette.inkFaint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (sim.named == true) {
                Box(modifier = Modifier.size(6.dp).clip(CircleShape).background(palette.warn))
            }
            BrandMark(vector = hostIcon, size = 11.dp, tint = palette.tertiary)
            Text(
                text = "On $hostName",
                style = typography.ui(12f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun FrontThumb(icon: ImageVector) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(7.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(width = 40.dp, height = 38.dp)
                .clip(shape)
                .background(palette.sunken)
                .border(1.dp, palette.border, shape),
    ) {
        BrandMark(vector = icon, size = 17.dp, tint = palette.tertiary)
    }
}

@Composable
private fun VisualOptionsHero(
    core: String,
    call: PersonCall,
    picturedOptions: List<com.nodelike.sikemux.core.CallOption>,
    explicitChoice: List<String>,
    hostFiles: HostFiles?,
    onSelectOption: (String) -> Unit,
    onOpenArtifact: (pageId: String, title: String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val chosenId = explicitChoice.firstOrNull() ?: call.pick
    val initialIndex =
        remember(call.id, chosenId) {
            picturedOptions.indexOfFirst { it.id == chosenId }.coerceAtLeast(0)
        }
    var activeIndex by remember(call.id) { mutableIntStateOf(initialIndex) }
    val current = picturedOptions.getOrElse(activeIndex) { picturedOptions.first() }
    val primaryPage = remember(call.page, call.morePages) { CallWords.pages(call).firstOrNull() }
    val shape = RoundedCornerShape(SikemuxRadius.card)

    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.sunken)
                .border(1.dp, palette.border, shape)
                .padding(SikemuxSpace.s2h),
    ) {
        current.picture?.let { path ->
            Box(
                modifier =
                    Modifier.clickable(enabled = primaryPage != null, role = Role.Button) {
                        primaryPage?.let { page ->
                            Haptics.tabSwitch()
                            onOpenArtifact(page.id, CallWords.artifactTitle(page))
                        }
                    },
            ) {
                CallHostPicture(core = core, path = path, description = current.label, hostFiles = hostFiles)
            }
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
        ) {
            picturedOptions.forEachIndexed { index, option ->
                val selected = index == activeIndex
                Text(
                    text = StoryDeckRules.shortLabel(option),
                    style = typography.ui(12f, if (selected) FontWeight.SemiBold else FontWeight.Medium),
                    color = if (selected) palette.accent else palette.secondary,
                    modifier =
                        Modifier
                            .clip(RoundedCornerShape(SikemuxRadius.chip))
                            .background(if (selected) palette.accentSoft else palette.raised)
                            .border(
                                1.dp,
                                if (selected) palette.accent else palette.border,
                                RoundedCornerShape(SikemuxRadius.chip),
                            )
                            .clickable(role = Role.Button) {
                                Haptics.select()
                                activeIndex = index
                                onSelectOption(option.id)
                            }.padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1),
                )
            }
            if (primaryPage != null) {
                Spacer(modifier = Modifier.weight(1f))
                Text(
                    text = "Inspect",
                    style = typography.ui(12f, FontWeight.Medium),
                    color = palette.accent,
                    modifier =
                        Modifier
                            .clip(RoundedCornerShape(SikemuxRadius.chip))
                            .clickable(role = Role.Button) {
                                Haptics.tabSwitch()
                                onOpenArtifact(primaryPage.id, CallWords.artifactTitle(primaryPage))
                            }.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
                )
            }
        }
    }
}

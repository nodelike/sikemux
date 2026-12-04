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
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.browser.BrowserPreviewCard
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun StoryDeckHero(
    hub: Hub,
    core: String,
    call: PersonCall,
    explicitChoice: List<String>,
    canAnswer: Boolean,
    hostFiles: HostFiles?,
    onOpenArtifact: (pageId: String, title: String) -> Unit,
    onTakeOverTab: () -> Unit,
    onOpenLink: (String) -> Unit,
    onSelectOption: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val tab = call.tab
    val picturedOptions = remember(call.options) { call.options.filter { !it.picture.isNullOrBlank() } }
    val evidencePictures = remember(call.evidence) { call.evidence.orEmpty().filter { !it.picture.isNullOrBlank() } }
    val pages = remember(call.page, call.morePages) { CallWords.pages(call) }

    when {
        tab != null -> {
            BrowserPreviewCard(
                hub = hub,
                core = core,
                tab = tab,
                canInteract = canAnswer,
                onTakeOver = onTakeOverTab,
                onOpenUrlFallback = onOpenLink,
                modifier = modifier,
            )
        }
        call.secret != true && picturedOptions.isNotEmpty() -> {
            VisualOptionsHero(
                core = core,
                call = call,
                picturedOptions = picturedOptions,
                explicitChoice = explicitChoice,
                hostFiles = hostFiles,
                onSelectOption = onSelectOption,
                onOpenArtifact = onOpenArtifact,
                modifier = modifier,
            )
        }
        pages.isNotEmpty() -> {
            CallPagesTile(
                core = core,
                call = call,
                hostFiles = hostFiles,
                onOpenArtifact = onOpenArtifact,
                modifier = modifier,
            )
        }
        StoryDeckRules.isHighStakes(call) -> {
            HighStakesHeroCard(call = call, modifier = modifier)
        }
        evidencePictures.isNotEmpty() -> {
            val first = evidencePictures.first()
            first.picture?.let { path ->
                Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1), modifier = modifier) {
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

@Composable
private fun HighStakesHeroCard(
    call: PersonCall,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.card)
    val tint = if (call.place != null || call.kind == CallKind.MONEY) palette.warn else palette.accent
    val icon =
        when {
            call.kind == CallKind.MONEY -> PhoneIcons.CreditCard
            call.kind == CallKind.ACCESS -> PhoneIcons.Key
            else -> PhoneIcons.Shield
        }
    val heading =
        when {
            call.place != null -> call.place.name
            call.kind == CallKind.MONEY -> "Spend approval required"
            else -> "Access approval required"
        }
    val summary =
        call.brief?.cannotUndo?.takeIf { it.isNotBlank() }
            ?: call.brief?.shows?.takeIf { it.isNotBlank() }
            ?: call.action?.takeIf { it.isNotBlank() }
            ?: "Hold to confirm. Swipe right never approves this ask."

    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.sunken)
                .border(1.dp, tint.copy(alpha = 0.45f), shape)
                .padding(SikemuxSpace.s3),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            BrandMark(vector = icon, size = 16.dp, tint = tint)
            Text(
                text = heading,
                style = typography.ui(14f, FontWeight.SemiBold),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = "Hold to confirm",
                style = typography.mono(10.5f),
                color = tint,
            )
        }
        Text(
            text = summary,
            style = typography.ui(13f),
            color = palette.secondary,
            maxLines = 3,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

package com.nodelike.sikemux.asks

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CallLink
import com.nodelike.sikemux.core.CallOption
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.ArtifactPageItem
import com.nodelike.sikemux.design.ArtifactPagesCard
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMark
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope

@Composable
fun CallOptionTile(
    core: String,
    option: CallOption,
    chosen: Boolean,
    picked: Boolean,
    multi: Boolean,
    enabled: Boolean,
    onChoose: () -> Unit,
    crew: AskCrew = AskCrew.Empty,
    onOpenLink: (String) -> Unit = {},
    onOpenAgent: (String) -> Unit = {},
    hostFiles: HostFiles? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.row)
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.Top,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(if (chosen) palette.selected else palette.overlay)
                .border(1.dp, if (chosen) palette.borderSelected else palette.border, shape)
                .clickable(enabled = enabled, role = if (multi) Role.Checkbox else Role.RadioButton, onClick = onChoose)
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s3),
    ) {
        CallChoiceMark(chosen = chosen, multi = multi, modifier = Modifier.padding(top = 2.dp))
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1)) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = option.label,
                    style = typography.ui(15.5f, FontWeight.Medium),
                    color = palette.ink,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (picked) PickTag()
            }
            option.detail?.takeIf { it.isNotBlank() }?.let {
                CallMarkdownText(
                    raw = it,
                    strong = palette.secondary,
                    style = typography.ui(13.5f),
                    color = palette.tertiary,
                    crew = crew,
                    onOpenUrl = onOpenLink,
                    onOpenAgent = onOpenAgent,
                )
            }
            option.picture?.takeIf { it.isNotBlank() }?.let { path ->
                CallHostPicture(core = core, path = path, description = option.label, hostFiles = hostFiles)
            }
        }
    }
}

@Composable
fun CallHostPicture(
    core: String,
    path: String,
    description: String,
    hostFiles: HostFiles?,
    modifier: Modifier = Modifier,
) {
    var image by remember(core, path) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(core, path, hostFiles) {
        image = hostFiles?.readImage(core, path, maxDimensionPx = 1_200)
    }
    val loaded = image ?: return
    Image(
        bitmap = loaded,
        contentDescription = description,
        contentScale = ContentScale.Fit,
        modifier =
            modifier
                .fillMaxWidth()
                .heightIn(max = 220.dp)
                .clip(RoundedCornerShape(SikemuxRadius.control))
                .background(SikemuxTheme.palette.sunken),
    )
}

@Composable
private fun PickTag() {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .clip(RoundedCornerShape(SikemuxRadius.chip))
                .background(palette.accentSoft)
                .padding(horizontal = SikemuxSpace.s1h, vertical = SikemuxSpace.s0),
    ) {
        SikemuxMark(size = 10.dp, tint = palette.accent)
        Text(text = CallWords.PICK, style = SikemuxTheme.typography.chip, color = palette.accent)
    }
}

@Composable
fun CallChoiceMark(
    chosen: Boolean,
    multi: Boolean,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val shape = if (multi) RoundedCornerShape(5.dp) else CircleShape
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(18.dp)
                .clip(shape)
                .background(if (chosen) palette.accent else Color.Transparent)
                .border(1.5.dp, if (chosen) palette.accent else palette.borderStrong, shape),
    ) {
        if (chosen && multi) {
            Icon(PhoneIcons.Check, contentDescription = null, tint = palette.ground, modifier = Modifier.size(12.dp))
        } else if (chosen) {
            Box(modifier = Modifier.size(7.dp).clip(CircleShape).background(palette.ground))
        }
    }
}

@Composable
fun CallLinkTile(
    link: CallLink,
    onOpen: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.row)
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .clickable(role = Role.Button, onClick = onOpen)
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s3),
    ) {
        Icon(PhoneIcons.External, contentDescription = null, tint = palette.accent, modifier = Modifier.size(18.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(text = link.label, style = typography.ui(15f, FontWeight.Medium), color = palette.ink, maxLines = 1)
            Text(
                text = link.url,
                style = typography.ui(12.5f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
fun CallPagesTile(
    core: String,
    call: PersonCall,
    hostFiles: HostFiles?,
    onOpenArtifact: (pageId: String, title: String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val pages = remember(call.page, call.morePages) { CallWords.pages(call) }
    if (pages.isEmpty()) return
    val subtitle = remember(call.about, call.asker) { CallWords.artifactSubtitle(call) }
    val pageIds = remember(pages) { pages.map { it.id } }
    var previews by remember(core, pageIds, hostFiles) {
        mutableStateOf(
            pageIds.mapNotNull { id -> hostFiles?.cachedPagePicture(core, id)?.let { id to it } }.toMap(),
        )
    }
    LaunchedEffect(core, pageIds, hostFiles) {
        if (hostFiles == null) return@LaunchedEffect
        val missing = pageIds.filter { it !in previews }
        if (missing.isEmpty()) return@LaunchedEffect
        val fetched =
            coroutineScope {
                missing.map { id -> async { id to hostFiles.readPagePicture(core, id) } }.awaitAll()
            }
        val additions = fetched.mapNotNull { (id, bmp) -> bmp?.let { id to it } }
        if (additions.isNotEmpty()) previews = previews + additions
    }
    val items =
        remember(pages, subtitle, previews) {
            pages.map { page ->
                ArtifactPageItem(
                    id = page.id,
                    title = CallWords.artifactTitle(page),
                    subtitle = subtitle,
                    preview = previews[page.id],
                )
            }
        }
    ArtifactPagesCard(
        pages = items,
        onOpen = { pageId, title ->
            Haptics.tabSwitch()
            onOpenArtifact(pageId, title)
        },
        modifier = modifier,
    )
}

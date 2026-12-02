package com.nodelike.sikemux.artifacts

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.LocalBottomBarClearance
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Immutable
data class ArtifactHosts(
    val names: Map<String, String>,
    val project: String? = null,
    val projectName: String? = null,
    val projectByCore: Map<String, String> = emptyMap(),
) {
    val keys: List<ArtifactListKey>
        get() =
            if (projectByCore.isNotEmpty()) {
                names.keys.sorted().mapNotNull { core -> projectByCore[core]?.let { ArtifactListKey(core, it) } }
            } else {
                names.keys.sorted().map { ArtifactListKey(it, project) }
            }
}

@Immutable
data class ArtifactShelf(
    val sections: List<Pair<ArtifactSection, List<ArtifactItem>>>,
    val loaded: Boolean,
    val problem: String?,
)

fun artifactShelf(
    lists: Map<ArtifactListKey, ArtifactList>,
    keys: List<ArtifactListKey>,
    query: String,
): ArtifactShelf {
    val held = keys.mapNotNull(lists::get)
    val words = query.trim()
    val items =
        held
            .flatMap { it.items }
            .filter { words.isEmpty() || it.matches(words) }
            .sortedWith(
                compareByDescending<ArtifactItem> { it.pinned }
                    .thenByDescending { it.shownAtMs }
                    .thenBy { it.key },
            )
    val sections =
        ArtifactSection.entries.mapNotNull { section ->
            items.filter { it.section == section }.takeIf { it.isNotEmpty() }?.let { section to it }
        }
    return ArtifactShelf(
        sections = sections,
        loaded = keys.isEmpty() || held.any { it.hasLoaded },
        problem = held.firstNotNullOfOrNull { it.problem }.takeIf { items.isEmpty() },
    )
}

private fun ArtifactItem.matches(words: String): Boolean =
    listOfNotNull(title, agent, project, id).any { it.contains(words, ignoreCase = true) }

@Composable
fun ArtifactsTab(
    store: ArtifactStore,
    hosts: ArtifactHosts,
    onOpen: (ArtifactItem) -> Unit,
    modifier: Modifier = Modifier,
) {
    val lists by store.lists.collectAsStateWithLifecycle()
    val refreshing by store.refreshing.collectAsStateWithLifecycle()
    var typed by rememberSaveable { mutableStateOf("") }
    var query by remember { mutableStateOf(typed) }
    LaunchedEffect(typed) {
        delay(SEARCH_DEBOUNCE_MS)
        query = typed
    }
    LaunchedEffect(hosts.keys) { hosts.keys.forEach { key -> launch { store.load(key) } } }
    val active = LocalAnimationsActive.current
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(active) {
        if (!active) return@LaunchedEffect
        nowMs = System.currentTimeMillis()
        while (true) {
            delay(AGE_TICK_MS)
            nowMs = System.currentTimeMillis()
        }
    }
    val shelf = remember(lists, hosts, query) { artifactShelf(lists, hosts.keys, query) }
    val busy = hosts.keys.any { it in refreshing }
    val bottomClearance = LocalBottomBarClearance.current
    Column(modifier = modifier.fillMaxSize().imePadding()) {
        SearchField(typed) { typed = it }
        Box(modifier = Modifier.fillMaxWidth().height(2.dp)) {
            if (busy) {
                LinearProgressIndicator(
                    modifier = Modifier.fillMaxSize(),
                    color = SikemuxTheme.palette.accent,
                    trackColor = SikemuxTheme.palette.ground,
                )
            }
        }
        val empty = shelf.sections.isEmpty()
        val emptyModifier = Modifier.weight(1f).padding(bottom = bottomClearance)
        when {
            empty && !shelf.loaded -> Notice(ArtifactWords.LOADING_LIST, emptyModifier)
            empty -> Notice(emptyWords(shelf, hosts, query), emptyModifier)
            else -> Shelf(shelf, nowMs, onOpen, Modifier.weight(1f))
        }
    }
}

private fun emptyWords(
    shelf: ArtifactShelf,
    hosts: ArtifactHosts,
    query: String,
): String =
    when {
        shelf.problem != null -> shelf.problem
        query.isNotBlank() -> ArtifactWords.NONE_MATCH
        hosts.projectName != null -> ArtifactWords.noneIn(hosts.projectName)
        else -> ArtifactWords.NONE_YET
    }

@Composable
private fun Shelf(
    shelf: ArtifactShelf,
    nowMs: Long,
    onOpen: (ArtifactItem) -> Unit,
    modifier: Modifier,
) {
    val bottomClearance = LocalBottomBarClearance.current
    LazyColumn(
        contentPadding =
            PaddingValues(
                start = SikemuxSpace.s4,
                end = SikemuxSpace.s4,
                bottom = SikemuxSpace.s6 + bottomClearance,
            ),
        modifier = modifier.fillMaxWidth(),
    ) {
        shelf.sections.forEach { (section, items) ->
            item(key = "section:${section.name}", contentType = "section") {
                SectionLabel(text = section.title, count = items.size)
            }
            items(items, key = { it.key }, contentType = { "artifact" }) { item ->
                ArtifactRow(item, nowMs) {
                    Haptics.tabSwitch()
                    onOpen(item)
                }
            }
        }
    }
}

@Composable
private fun ArtifactRow(
    item: ArtifactItem,
    nowMs: Long,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val shared = item.shared != null

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 44.dp)
                .clip(RowShape)
                .background(if (pressed) palette.active else Color.Transparent)
                .clickable(
                    interactionSource = interaction,
                    indication = null,
                    onClick = onClick,
                )
                .padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s2),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(20.dp)) {
            Icon(
                imageVector = if (item.pinned) PhoneIcons.Pin else PhoneIcons.Presentation,
                contentDescription = null,
                tint = if (item.pinned || shared) palette.accent else palette.tertiary,
                modifier = Modifier.size(16.dp),
            )
        }
        Text(
            text = item.title,
            style = typography.rowCompact,
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = ArtifactWords.lifeCompact(item, nowMs),
                style = typography.mono(11.5f),
                color = palette.tertiary,
                maxLines = 1,
                softWrap = false,
            )
            if (shared) {
                Icon(
                    imageVector = PhoneIcons.Link,
                    contentDescription = ArtifactWords.SHARED,
                    tint = palette.accent,
                    modifier = Modifier.size(13.dp),
                )
            }
        }
    }
}

@Composable
private fun SearchField(
    text: String,
    onText: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            Modifier
                .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2)
                .fillMaxWidth()
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2h),
    ) {
        Icon(PhoneIcons.Search, null, tint = palette.tertiary, modifier = Modifier.size(16.dp))
        Box(modifier = Modifier.weight(1f)) {
            if (text.isEmpty()) Text(ArtifactWords.SEARCH, style = typography.body, color = palette.tertiary)
            BasicTextField(
                value = text,
                onValueChange = onText,
                singleLine = true,
                textStyle = typography.body.copy(color = palette.ink),
                cursorBrush = SolidColor(palette.accent),
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
private fun Notice(
    words: String,
    modifier: Modifier,
) {
    Box(contentAlignment = Alignment.Center, modifier = modifier.fillMaxWidth().padding(SikemuxSpace.s6)) {
        Text(text = words, style = SikemuxTheme.typography.body, color = SikemuxTheme.palette.secondary)
    }
}

private val RowShape = RoundedCornerShape(SikemuxRadius.rowPress)
private const val SEARCH_DEBOUNCE_MS = 180L
private const val AGE_TICK_MS = 60_000L

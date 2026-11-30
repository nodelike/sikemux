package com.nodelike.sikemux.artifacts

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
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
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.InlinePill
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.LocalAnimationsActive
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
) {
    val keys: List<ArtifactListKey> get() = names.keys.sorted().map { ArtifactListKey(it, project) }
    val showsHost: Boolean get() = names.size > 1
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
            .sortedWith(compareByDescending<ArtifactItem> { it.shownAtMs }.thenBy { it.key })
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
    listOfNotNull(title, agent, project).any { it.contains(words, ignoreCase = true) }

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
    Column(modifier = modifier.fillMaxSize()) {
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
        when {
            empty && !shelf.loaded -> Notice(ArtifactWords.LOADING_LIST, Modifier.weight(1f))
            empty -> Notice(emptyWords(shelf, hosts, query), Modifier.weight(1f))
            else -> Shelf(shelf, hosts, nowMs, onOpen, Modifier.weight(1f))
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
    hosts: ArtifactHosts,
    nowMs: Long,
    onOpen: (ArtifactItem) -> Unit,
    modifier: Modifier,
) {
    LazyColumn(
        contentPadding =
            PaddingValues(
                start = SikemuxSpace.s4,
                end = SikemuxSpace.s4,
                bottom = SikemuxSpace.s6,
            ),
        modifier = modifier.fillMaxWidth(),
    ) {
        shelf.sections.forEach { (section, items) ->
            item(key = "section:${section.name}", contentType = "section") {
                SectionLabel(text = section.title, count = items.size)
            }
            items(items, key = { it.key }, contentType = { "artifact" }) { item ->
                ArtifactRow(item, hosts.names[item.core].takeIf { hosts.showsHost }, nowMs) {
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
    hostName: String?,
    nowMs: Long,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    ListRow(
        title = item.title,
        name = item.agent,
        aside = formatAgeShort(item.shownAtMs, nowMs),
        place = item.project,
        under = ArtifactWords.lifeLine(item, nowMs),
        onClick = onClick,
        mark = {
            Icon(
                imageVector = PhoneIcons.Presentation,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(18.dp),
            )
        },
        end = {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                hostName?.let { InlinePill(label = it, textSizeSp = HOST_TAG_SP) }
                if (item.shared != null) {
                    Icon(PhoneIcons.Link, null, tint = palette.accent, modifier = Modifier.size(14.dp))
                } else if (item.life == ArtifactLife.Kept) {
                    Icon(PhoneIcons.Pin, null, tint = palette.secondary, modifier = Modifier.size(14.dp))
                }
            }
        },
    )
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

private const val SEARCH_DEBOUNCE_MS = 180L
private const val AGE_TICK_MS = 60_000L
private const val HOST_TAG_SP = 11.5f

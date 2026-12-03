package com.nodelike.sikemux.home

import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.FoundBy
import com.nodelike.sikemux.core.FoundChat
import com.nodelike.sikemux.core.FoundLine
import com.nodelike.sikemux.core.PhoneCallable
import com.nodelike.sikemux.core.RecentChats
import com.nodelike.sikemux.core.RecentChatsParams
import com.nodelike.sikemux.core.RecentInfo
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.serialization.KSerializer
import kotlinx.serialization.serializer

internal object RecentChatsWireCall : PhoneCallable<RecentChatsParams, RecentChats> {
    override val method: String = "recentChats"
    override val paramsSerializer: KSerializer<RecentChatsParams> = serializer()
    override val answerSerializer: KSerializer<RecentChats> = serializer()
}

@Immutable
internal data class SearchResultState(
    val words: String,
    val found: List<FoundChat>,
    val chats: Map<String, RecentInfo>,
    val said: Map<String, FoundLine>,
    val complete: Boolean,
)

@Immutable
internal data class SearchHit(
    val found: FoundChat,
    val agent: AgentShown? = null,
    val chat: RecentInfo? = null,
)

internal fun foundKey(found: FoundChat): String = found.agentId ?: found.chat.orEmpty()

internal fun SearchResultState.mergeWith(answer: RecentChats): SearchResultState {
    val existingKeys = found.mapTo(HashSet(), ::foundKey)
    val addedFound = answer.found.orEmpty().filter { foundKey(it) !in existingKeys }
    val mergedChats = HashMap(chats)
    answer.chats.forEach { if (it.id !in mergedChats) mergedChats[it.id] = it }
    val mergedSaid = HashMap(said)
    answer.said?.forEach { (k, v) -> mergedSaid[k] = v }
    return SearchResultState(
        words = words,
        found = found + addedFound,
        chats = mergedChats,
        said = mergedSaid,
        complete = true,
    )
}

internal fun searchResultFrom(
    words: String,
    answer: RecentChats,
    complete: Boolean,
): SearchResultState =
    SearchResultState(
        words = words,
        found = answer.found.orEmpty(),
        chats = answer.chats.associateBy { it.id },
        said = answer.said.orEmpty(),
        complete = complete,
    )

internal fun buildSearchGroups(
    result: SearchResultState?,
    view: DeviceView,
): List<List<SearchHit>> {
    if (result == null) return emptyList()
    val agentById = (view.inbox.agents + view.inbox.kept.orEmpty()).associateBy { it.agentId }
    val hits =
        result.found.mapNotNull { hit ->
            if (hit.agentId != null) {
                val agent = agentById[hit.agentId]
                if (agent != null && agent.session == null) SearchHit(found = hit, agent = agent) else null
            } else {
                hit.chat?.let(result.chats::get)?.let { SearchHit(found = hit, chat = it) }
            }
        }
    val firstSaidIdx = hits.indexOfFirst { it.found.by == FoundBy.SAID }
    val split =
        if (firstSaidIdx < 0) {
            listOf(hits)
        } else {
            listOf(hits.subList(0, firstSaidIdx), hits.subList(firstSaidIdx, hits.size))
        }
    return split.filter { it.isNotEmpty() }
}

@Composable
fun FoundLineText(
    line: FoundLine,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Text(
        text =
            buildAnnotatedString {
                for (run in line.runs) {
                    if (run.found == true) {
                        withStyle(SpanStyle(color = palette.ink, fontWeight = FontWeight.Medium)) {
                            append(run.text)
                        }
                    } else {
                        append(run.text)
                    }
                }
            },
        style = typography.ui(12f),
        color = palette.tertiary,
        maxLines = 2,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier,
    )
}

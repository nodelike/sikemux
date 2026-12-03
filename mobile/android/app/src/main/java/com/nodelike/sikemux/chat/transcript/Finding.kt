package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.FindAnswer
import com.nodelike.sikemux.core.FindAt
import com.nodelike.sikemux.core.FindDirection
import com.nodelike.sikemux.core.FindHit
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

@Immutable
data class FindRange(
    val start: Int,
    val end: Int,
)

@Immutable
data class FindMarks(
    val ranges: List<FindRange>,
    val currentStart: Int? = null,
    val base: Int = 0,
) {
    fun from(start: Int): FindMarks = copy(base = start)
}

class FindCursor(var at: Int)

@Immutable
data class Finding(
    val byPart: Map<String, List<FindRange>> = emptyMap(),
    val currentPart: String? = null,
    val currentRange: FindRange? = null,
) {
    fun marks(partId: String): FindMarks? {
        val ranges = byPart[partId] ?: return null
        if (ranges.isEmpty()) return null
        val cur = if (currentPart == partId) currentRange?.start else null
        return FindMarks(ranges = ranges, currentStart = cur)
    }

    fun typedRanges(part: ChatPart.Text): List<Pair<FindRange, Boolean>> {
        val marks = marks(part.id) ?: return emptyList()
        val typed = part.text
        val shown = part.md?.let { FindText.shown(it.blocks) } ?: typed
        val map = IntArray(shown.length)
        var cursor = 0
        for (i in shown.indices) {
            var at = cursor
            val target = shown[i]
            while (at < typed.length && typed[at] != target) at += 1
            if (at < typed.length) {
                map[i] = at
                cursor = at + 1
            } else {
                map[i] = cursor
            }
        }
        val out = ArrayList<Pair<FindRange, Boolean>>(marks.ranges.size)
        var last = 0
        for (range in marks.ranges) {
            val from = if (range.start < map.size) map[range.start] else typed.length
            val to = if (range.end - 1 in map.indices) map[range.end - 1] + 1 else typed.length
            if (from < last || to <= from || to > typed.length) continue
            out.add(FindRange(from, to) to (marks.currentStart == range.start))
            last = to
        }
        return out
    }
}

object FindText {
    fun length(node: MdNode): Int =
        when (node) {
            is MdNode.Text -> node.value.length
            is MdNode.Element -> length(node.value)
        }

    fun length(element: MdElement): Int =
        when (element) {
            is MdElement.Code -> element.v.length
            is MdElement.Pre -> element.v.length
            MdElement.Br -> 1
            is MdElement.Img, MdElement.Hr, is MdElement.Fnref -> 0
            is MdElement.Table -> {
                val headSum = element.head.orEmpty().sumOf { cell -> cell.sumOf(::length) }
                val rowsSum = element.rows.sumOf { row -> row.sumOf { cell -> cell.sumOf(::length) } }
                headSum + rowsSum
            }
            else -> {
                val inner = element.childrenOrNull().orEmpty()
                val sep = if (separates(element)) maxOf(inner.size - 1, 0) else 0
                inner.sumOf(::length) + sep
            }
        }

    fun separates(element: MdElement): Boolean =
        element is MdElement.Ul ||
            element is MdElement.Ol ||
            element is MdElement.Quote ||
            element is MdElement.Details

    fun starts(
        nodes: List<MdNode>,
        separated: Boolean,
        top: Boolean,
        at: Int = 0,
    ): List<Int> {
        var cursor = at
        return nodes.mapIndexed { index, node ->
            val pastFirst = separated && index > 0
            if (pastFirst && (!top || cursor > at)) cursor += 1
            val start = cursor
            cursor += length(node)
            start
        }
    }

    fun words(
        node: MdNode,
        separated: Boolean = true,
    ): String =
        when (node) {
            is MdNode.Text -> node.value
            is MdNode.Element -> words(node.value, separated)
        }

    fun words(
        element: MdElement,
        separated: Boolean = true,
    ): String =
        when (element) {
            is MdElement.Code -> element.v
            is MdElement.Pre -> element.v
            MdElement.Br -> "\n"
            is MdElement.Img, MdElement.Hr, is MdElement.Fnref -> ""
            is MdElement.Table ->
                (element.head.orEmpty() + element.rows.flatten())
                    .flatten()
                    .joinToString("") { words(it, separated) }
            else -> {
                val sep = if (separated && separates(element)) "\n" else ""
                element.childrenOrNull().orEmpty().joinToString(sep) { words(it, separated) }
            }
        }

    fun shown(blocks: List<MdElement>): String {
        val out = StringBuilder()
        for (block in blocks) {
            val text = words(block, separated = true)
            if (text.isEmpty()) continue
            if (out.isNotEmpty()) out.append('\n')
            out.append(text)
        }
        return out.toString()
    }

    fun partLength(part: ChatPart): Int =
        when (part) {
            is ChatPart.Text -> part.md?.let { shown(it.blocks).length } ?: part.text.length
            is ChatPart.Thought -> part.md?.let { shown(it.blocks).length } ?: part.text.length
            else -> 0
        }
}

@Immutable
data class FindUiState(
    val query: String = "",
    val matchCase: Boolean = false,
    val wholeWord: Boolean = false,
    val label: String = "",
    val failed: Boolean = false,
    val finding: Finding? = null,
)

class ChatFindController(
    private val scope: CoroutineScope,
    private val searchRemote: suspend (String, Boolean, Boolean, FindAt?, FindDirection?, Int?, Boolean) -> FindAnswer,
    private val reachRow: suspend (String) -> Boolean,
    private val onShowHit: (FindHit) -> Unit,
) {
    private val _state = MutableStateFlow(FindUiState())
    val state: StateFlow<FindUiState> = _state.asStateFlow()

    private var asked = 0
    private val found = ArrayList<FindHit>()
    private var nextCursor: FindAt? = null
    private var currentIndex: Int? = null
    private var stepping = false
    private var counting = false
    private var counted = 0
    private var complete = false
    private var failed = false
    private var typingJob: Job? = null

    fun setQuery(text: String) {
        if (text == _state.value.query) return
        _state.value = _state.value.copy(query = text)
        typingJob?.cancel()
        typingJob =
            scope.launch {
                delay(TYPING_REST_MS)
                runSearch()
            }
    }

    fun flipCase() {
        _state.value = _state.value.copy(matchCase = !_state.value.matchCase)
        runSearch()
    }

    fun flipWord() {
        _state.value = _state.value.copy(wholeWord = !_state.value.wholeWord)
        runSearch()
    }

    fun step(older: Boolean) {
        if (found.isEmpty()) {
            if (older && nextCursor != null) stepping = true
            return
        }
        val last = found.lastIndex
        val at = currentIndex
        val target =
            when {
                at == null -> 0
                older && at < last -> at + 1
                older && nextCursor == null -> 0
                !older && at > 0 -> at - 1
                !older && nextCursor == null -> last
                else -> null
            }
        if (target == null) {
            if (older) {
                stepping = true
                ask(from = nextCursor, countOnly = false)
            }
            return
        }
        currentIndex = target
        goTo(target)
        publish()
    }

    fun close() {
        typingJob?.cancel()
        asked += 1
        found.clear()
        _state.value = FindUiState()
    }

    private fun runSearch() {
        typingJob?.cancel()
        found.clear()
        nextCursor = null
        currentIndex = null
        stepping = false
        counted = 0
        complete = false
        failed = false
        asked += 1
        if (_state.value.query.isNotEmpty()) {
            ask(from = null, countOnly = false)
        }
        publish()
    }

    private fun ask(
        from: FindAt?,
        countOnly: Boolean,
    ) {
        asked += 1
        val token = asked
        counting = countOnly
        val snap = _state.value
        scope.launch {
            try {
                val answer =
                    searchRemote(
                        snap.query,
                        snap.matchCase,
                        snap.wholeWord,
                        from,
                        FindDirection.OLDER,
                        HITS_PER_PAGE,
                        if (from == null) false else countOnly,
                    )
                takeAnswer(token, answer)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                if (token != asked) return@launch
                complete = true
                failed = true
                Haptics.errorReject()
                publish()
            }
        }
    }

    private fun takeAnswer(
        token: Int,
        answer: FindAnswer,
    ) {
        if (token != asked) return
        failed = false
        if (!counting) {
            found.addAll(answer.hits)
            nextCursor = answer.next
        }
        counting = false
        counted = maxOf(counted, answer.counted.matches.toInt())
        complete = answer.counted.complete
        if (found.isEmpty() && nextCursor != null) {
            ask(from = nextCursor, countOnly = false)
            publish()
            return
        }
        val wasStepping = stepping
        stepping = false
        if (currentIndex == null && found.isNotEmpty()) {
            currentIndex = 0
            goTo(0)
        } else if (wasStepping) {
            step(older = true)
        }
        val more = answer.next
        val needCount = !complete && counted < MOST_COUNTED
        if (needCount && more != null && token == asked) {
            ask(from = more, countOnly = true)
        }
        publish()
    }

    private fun goTo(index: Int) {
        val hit = found.getOrNull(index) ?: return
        scope.launch {
            if (!reachRow(hit.row)) return@launch
            val at = currentIndex ?: return@launch
            if (found.getOrNull(at) == hit) onShowHit(hit)
        }
    }

    private fun publish() {
        val query = _state.value.query
        val label =
            when {
                query.isEmpty() -> ""
                failed -> "Could not search"
                counted == 0 -> if (complete && found.isEmpty()) "No results" else "…"
                counted >= MOST_COUNTED -> "${(currentIndex ?: 0) + 1}/999+"
                else -> {
                    val place = currentIndex?.let { counted - it } ?: counted
                    "$place/$counted${if (complete) "" else "…"}"
                }
            }
        val finding =
            if (found.isEmpty()) {
                null
            } else {
                val byPart = LinkedHashMap<String, MutableList<FindRange>>()
                for (hit in found) {
                    val range = FindRange(hit.range.first.toInt(), hit.range.second.toInt())
                    byPart.getOrPut(hit.part) { ArrayList() }.add(range)
                }
                byPart.values.forEach { it.sortBy { r -> r.start } }
                val cur = currentIndex?.let { found.getOrNull(it) }
                Finding(
                    byPart = byPart,
                    currentPart = cur?.part,
                    currentRange = cur?.let { FindRange(it.range.first.toInt(), it.range.second.toInt()) },
                )
            }
        _state.value = _state.value.copy(label = label, failed = failed, finding = finding)
    }

    companion object {
        private const val HITS_PER_PAGE = 200
        private const val MOST_COUNTED = 1_000
        private const val TYPING_REST_MS = 200L
    }
}

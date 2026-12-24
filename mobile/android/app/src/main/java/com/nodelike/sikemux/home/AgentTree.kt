package com.nodelike.sikemux.home

import android.content.Context
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

const val MAX_TREE_DEPTH = 3

@Immutable
enum class TreeLineKind {
    Blank,
    Through,
    Tick,
    Corner,
}

@Immutable
data class TreeLeaf(
    val id: String,
    val lead: String? = null,
)

@Immutable
data class PlacedRow<T>(
    val item: T,
    val depth: Int,
    val lines: List<TreeLineKind>,
    val leadApart: String?,
    val open: Boolean,
    val below: Int,
)

fun <T> layoutTree(
    items: List<T>,
    leafOf: (T) -> TreeLeaf,
    rootDepth: Int,
    folded: Set<String>,
): List<PlacedRow<T>> = layoutTree(items, leafOf, rootDepth) { it in folded }

fun <T> layoutTree(
    items: List<T>,
    leafOf: (T) -> TreeLeaf,
    rootDepth: Int,
    isFolded: (String) -> Boolean = { false },
): List<PlacedRow<T>> {
    if (items.isEmpty()) return emptyList()
    val leaves = items.map(leafOf)
    val parent = buildParentIndices(leaves)
    val children = Array(leaves.size) { mutableListOf<Int>() }
    parent.forEachIndexed { index, leadIndex ->
        if (leadIndex >= 0) children[leadIndex].add(index)
    }
    val walkResult = walkTreeOrder(leaves.size, parent, children)
    val shown = filterFoldedRows(walkResult.order, walkResult.below, leaves, isFolded)
    val depths = shown.map { (_, depth) -> minOf(rootDepth + depth, MAX_TREE_DEPTH) }
    val lines = linesOf(depths)
    return shown.mapIndexed { row, (index, depth) ->
        val drawn = depths[row]
        val hasDrawnParent = parent[index] >= 0 && rootDepth + depth <= drawn
        PlacedRow(
            item = items[index],
            depth = drawn,
            lines = lines[row],
            leadApart = if (hasDrawnParent) null else leaves[index].lead,
            open = (depths.getOrNull(row + 1) ?: 0) > drawn,
            below = walkResult.below[index],
        )
    }
}

private data class TreeWalkResult(
    val order: List<Pair<Int, Int>>,
    val below: IntArray,
)

private fun buildParentIndices(leaves: List<TreeLeaf>): IntArray {
    val indexById = HashMap<String, Int>(leaves.size * 2)
    leaves.forEachIndexed { index, leaf -> indexById[leaf.id] = index }
    return IntArray(leaves.size) { index ->
        val leadIndex = leaves[index].lead?.let(indexById::get) ?: -1
        if (leadIndex == index) -1 else leadIndex
    }
}

private fun walkTreeOrder(
    size: Int,
    parent: IntArray,
    children: Array<MutableList<Int>>,
): TreeWalkResult {
    val below = IntArray(size)
    val placed = BooleanArray(size)
    val order = ArrayList<Pair<Int, Int>>(size)

    fun walk(
        index: Int,
        depth: Int,
    ): Int {
        placed[index] = true
        order.add(index to depth)
        var count = 0
        for (child in children[index]) {
            if (!placed[child]) count += 1 + walk(child, depth + 1)
        }
        below[index] = count
        return count
    }

    for (index in 0 until size) if (parent[index] < 0) walk(index, 0)
    for (index in 0 until size) if (!placed[index]) walk(index, 0)
    return TreeWalkResult(order = order, below = below)
}

private fun filterFoldedRows(
    order: List<Pair<Int, Int>>,
    below: IntArray,
    leaves: List<TreeLeaf>,
    isFolded: (String) -> Boolean,
): List<Pair<Int, Int>> {
    val shown = ArrayList<Pair<Int, Int>>(order.size)
    var hiddenBelow: Int? = null
    for ((index, depth) in order) {
        if (hiddenBelow != null && depth > hiddenBelow) continue
        hiddenBelow = null
        if (below[index] > 0 && isFolded(leaves[index].id)) hiddenBelow = depth
        shown.add(index to depth)
    }
    return shown
}

fun linesOf(depths: List<Int>): List<List<TreeLineKind>> {
    if (depths.isEmpty()) return emptyList()
    val later = mutableListOf<Boolean>()
    val result = Array<List<TreeLineKind>>(depths.size) { emptyList() }
    for (index in depths.lastIndex downTo 0) {
        val depth = depths[index]
        result[index] =
            List(depth) { level ->
                val last = level + 1 == depth
                val hasLater = level < later.size && later[level]
                when {
                    hasLater && last -> TreeLineKind.Tick
                    hasLater -> TreeLineKind.Through
                    last -> TreeLineKind.Corner
                    else -> TreeLineKind.Blank
                }
            }
        while (later.size > depth) {
            later.removeAt(later.lastIndex)
        }
        if (depth > 0) {
            while (later.size < depth) {
                later.add(false)
            }
            later[depth - 1] = true
        }
    }
    return result.toList()
}

fun ancestorsAbove(
    leaves: List<TreeLeaf>,
    from: Collection<String>,
): Set<String> {
    if (leaves.isEmpty() || from.isEmpty()) return emptySet()
    val leadOf = HashMap<String, String>(leaves.size)
    for (leaf in leaves) {
        val lead = leaf.lead
        if (lead != null) leadOf[leaf.id] = lead
    }
    val ancestors = HashSet<String>()
    for (start in from) {
        var current = leadOf[start]
        while (current != null && ancestors.add(current)) {
            current = leadOf[current]
        }
    }
    return ancestors
}

fun topOfTree(leaves: List<TreeLeaf>): Map<String, String> {
    if (leaves.isEmpty()) return emptyMap()
    val byId = HashMap<String, TreeLeaf>(leaves.size * 2)
    for (leaf in leaves) byId[leaf.id] = leaf
    val tops = HashMap<String, String>(leaves.size * 2)
    for (leaf in leaves) {
        var top = leaf
        repeat(leaves.size) {
            val lead = top.lead?.let(byId::get) ?: return@repeat
            top = lead
        }
        tops[leaf.id] = top.id
    }
    return tops
}

@Stable
class FoldedGroupsStore(
    private val loadInitial: () -> Set<String> = { emptySet() },
    private val persist: (Set<String>) -> Unit = {},
    private val loadInitialOpenTeams: () -> Set<String> = { emptySet() },
    private val persistOpenTeams: (Set<String>) -> Unit = {},
) {
    private val _folded = MutableStateFlow(loadInitial())
    val folded: StateFlow<Set<String>> = _folded.asStateFlow()

    private val _openTeams = MutableStateFlow(loadInitialOpenTeams())
    val openTeams: StateFlow<Set<String>> = _openTeams.asStateFlow()

    fun isFolded(key: String): Boolean = key in _folded.value

    fun toggle(key: String): Boolean {
        val current = _folded.value
        val nowFolded = key !in current
        val next = if (nowFolded) current + key else current - key
        _folded.value = next
        persist(next)
        return !nowFolded
    }

    fun unfold(key: String) {
        val current = _folded.value
        if (key !in current) return
        val next = current - key
        _folded.value = next
        persist(next)
    }

    fun isTeamOpen(agentId: String): Boolean = agentId in _openTeams.value

    fun toggleTeam(agentId: String): Boolean {
        val current = _openTeams.value
        val nowOpen = agentId !in current
        val next = if (nowOpen) current + agentId else current - agentId
        _openTeams.value = next
        persistOpenTeams(next)
        return nowOpen
    }

    fun unfoldTeam(agentId: String) {
        val current = _openTeams.value
        if (agentId in current) return
        val next = current + agentId
        _openTeams.value = next
        persistOpenTeams(next)
    }

    companion object {
        private const val PREFS_NAME = "sikemux_home_folds"
        private const val KEY_FOLDED = "folded_agent_groups"
        private const val KEY_OPEN_TEAMS = "open_agent_teams"

        fun create(context: Context): FoldedGroupsStore {
            val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            return FoldedGroupsStore(
                loadInitial = { prefs.getStringSet(KEY_FOLDED, emptySet()).orEmpty().toSet() },
                persist = { next -> prefs.edit().putStringSet(KEY_FOLDED, next.toSet()).apply() },
                loadInitialOpenTeams = { prefs.getStringSet(KEY_OPEN_TEAMS, emptySet()).orEmpty().toSet() },
                persistOpenTeams = { next -> prefs.edit().putStringSet(KEY_OPEN_TEAMS, next.toSet()).apply() },
            )
        }
    }
}

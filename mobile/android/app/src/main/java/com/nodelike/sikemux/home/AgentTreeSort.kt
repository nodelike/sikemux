package com.nodelike.sikemux.home

import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.RemoteAgent
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.TurnState

internal data class TreeRollup(
    val urgency: Int,
    val activity: Long,
)

internal data class RankedSubtree(
    val rootId: String,
    val rollup: TreeRollup,
    val items: List<UnifiedItem>,
)

internal data class ChiefTreeInput(
    val id: String,
    val host: UnifiedHostEntry,
    val project: ProjectInfo,
    val chief: AgentShown?,
    val projectKey: String,
)

private data class TreeAdjacency(
    val parent: IntArray,
    val children: Array<MutableList<Int>>,
)

private data class RankedTeamEntry(
    val urgency: Int,
    val activity: Long,
    val emptyChief: Boolean,
    val seq: Int,
    val team: UnifiedTeam,
)

private const val URGENCY_NEEDS_YOU = 0
private const val URGENCY_WORKING = 1
private const val URGENCY_DONE = 2
private const val URGENCY_IDLE = 3

internal fun agentUrgencyRank(
    group: AgentGroup,
    turn: TurnState?,
    unread: Boolean,
    failed: Boolean,
): Int =
    when {
        group == AgentGroup.BLOCKED || turn?.state == TurnPhase.NEEDS_YOU -> URGENCY_NEEDS_YOU
        group == AgentGroup.WORKING ||
            turn?.state == TurnPhase.WORKING ||
            turn?.state == TurnPhase.WAITING -> URGENCY_WORKING
        group == AgentGroup.DONE ||
            unread ||
            failed ||
            (turn?.state == TurnPhase.DONE && turn.seen != true) ||
            turn?.state == TurnPhase.FAILED -> URGENCY_DONE
        else -> URGENCY_IDLE
    }

internal fun agentActivityAt(
    activeAt: Long?,
    turn: TurnState?,
    startedAt: Long?,
): Long = maxOf(activeAt ?: 0L, turn?.since ?: 0L, startedAt ?: 0L)

internal fun AgentShown.urgencyRank(): Int =
    agentUrgencyRank(group = group, turn = turn, unread = unread, failed = failed)

internal fun AgentShown.activityAt(): Long = agentActivityAt(activeAt = activeAt, turn = turn, startedAt = startedAt)

internal fun RemoteAgent.urgencyRank(): Int =
    agentUrgencyRank(group = group, turn = turn, unread = unread, failed = failed)

internal fun RemoteAgent.activityAt(): Long = agentActivityAt(activeAt = activeAt, turn = turn, startedAt = startedAt)

internal fun UnifiedItem.urgencyRank(): Int =
    when {
        agent != null -> agent.urgencyRank()
        worker != null -> worker.urgencyRank()
        else -> URGENCY_IDLE
    }

internal fun UnifiedItem.activityAt(): Long =
    when {
        agent != null -> agent.activityAt()
        worker != null -> worker.activityAt()
        else -> startedAt ?: 0L
    }

internal fun UnifiedItem.spawnedAt(): Long = agent?.startedAt ?: worker?.startedAt ?: startedAt ?: 0L

internal fun splitRankedSubtrees(items: List<UnifiedItem>): List<RankedSubtree> = orderSubtrees(items, rankRoots = true)

internal fun sortTreeItems(items: List<UnifiedItem>): List<UnifiedItem> =
    splitRankedSubtrees(items).flatMap { it.items }

internal fun sortChildTreeItems(items: List<UnifiedItem>): List<UnifiedItem> =
    orderSubtrees(items, rankRoots = false).flatMap { it.items }

private fun orderSubtrees(
    items: List<UnifiedItem>,
    rankRoots: Boolean,
): List<RankedSubtree> {
    if (items.isEmpty()) return emptyList()
    val graph = buildTreeAdjacency(items)
    val rollups = computeSubtreeRollups(items, graph.children)
    val childOrder = childIndexComparator(items)
    graph.children.forEach { it.sortWith(childOrder) }
    val rootOrder = if (rankRoots) subtreeIndexComparator(items, rollups) else childOrder
    val roots = items.indices.filter { graph.parent[it] < 0 }.sortedWith(rootOrder)
    return collectRankedSubtrees(items, graph.children, rollups, roots)
}

internal fun buildGlobalTeams(
    chiefs: List<ChiefTreeInput>,
    allMain: List<UnifiedItem>,
): List<UnifiedTeam> {
    val (chiefLedByKey, ownItems) = partitionChiefAndOwn(chiefs, allMain)
    val entries = mutableListOf<RankedTeamEntry>()
    var seq = 0
    for (entry in chiefs) {
        entries.add(buildChiefEntry(entry, chiefLedByKey[entry.projectKey].orEmpty(), seq++))
    }
    for (subtree in splitRankedSubtrees(ownItems)) {
        entries.add(buildOwnEntry(subtree, seq++))
    }
    return entries
        .sortedWith(
            compareByDescending<RankedTeamEntry> { it.activity }
                .thenBy { it.emptyChief }
                .thenBy { it.urgency }
                .thenBy { it.seq },
        )
        .map { it.team }
}

private fun buildTreeAdjacency(items: List<UnifiedItem>): TreeAdjacency {
    val indexById = HashMap<String, Int>(items.size)
    items.forEachIndexed { ix, item -> indexById.putIfAbsent(item.id, ix) }
    val parent =
        IntArray(items.size) { ix ->
            val lead = items[ix].lead
            val parentIx = if (lead != null) indexById[lead] else null
            if (parentIx != null && parentIx != ix) parentIx else -1
        }
    val children = Array(items.size) { mutableListOf<Int>() }
    for (ix in items.indices) {
        val lead = parent[ix]
        if (lead >= 0) children[lead].add(ix)
    }
    return TreeAdjacency(parent = parent, children = children)
}

private fun computeSubtreeRollups(
    items: List<UnifiedItem>,
    children: Array<MutableList<Int>>,
): Array<TreeRollup> {
    val cache = arrayOfNulls<TreeRollup>(items.size)
    val visiting = BooleanArray(items.size)

    fun visit(ix: Int): TreeRollup {
        cache[ix]?.let { return it }
        val own = TreeRollup(items[ix].urgencyRank(), items[ix].activityAt())
        if (visiting[ix]) return own
        visiting[ix] = true
        var urgency = own.urgency
        var activity = own.activity
        for (child in children[ix]) {
            val sub = visit(child)
            urgency = minOf(urgency, sub.urgency)
            activity = maxOf(activity, sub.activity)
        }
        visiting[ix] = false
        return TreeRollup(urgency, activity).also { cache[ix] = it }
    }
    return Array(items.size) { visit(it) }
}

private fun subtreeIndexComparator(
    items: List<UnifiedItem>,
    rollups: Array<TreeRollup>,
): Comparator<Int> =
    compareByDescending<Int> { rollups[it].activity }
        .thenBy { rollups[it].urgency }
        .thenByDescending { items[it].activityAt() }
        .thenBy { items[it].id }

private fun childIndexComparator(items: List<UnifiedItem>): Comparator<Int> =
    compareByDescending<Int> { items[it].spawnedAt() }
        .thenBy { items[it].id }

private fun collectRankedSubtrees(
    items: List<UnifiedItem>,
    children: Array<MutableList<Int>>,
    rollups: Array<TreeRollup>,
    roots: List<Int>,
): List<RankedSubtree> {
    val placed = BooleanArray(items.size)

    fun gather(
        ix: Int,
        out: MutableList<UnifiedItem>,
    ) {
        if (placed[ix]) return
        placed[ix] = true
        out.add(items[ix])
        for (child in children[ix]) gather(child, out)
    }
    val result = mutableListOf<RankedSubtree>()
    for (start in roots + items.indices) {
        if (placed[start]) continue
        val bucket = mutableListOf<UnifiedItem>()
        gather(start, bucket)
        result.add(RankedSubtree(rootId = items[start].id, rollup = rollups[start], items = bucket))
    }
    return result
}

private fun partitionChiefAndOwn(
    chiefs: List<ChiefTreeInput>,
    allMain: List<UnifiedItem>,
): Pair<Map<String, List<UnifiedItem>>, List<UnifiedItem>> {
    val byId = allMain.associateBy { it.id }
    val tops = topOfTree(allMain.map { it.asLeaf() })
    val chiefKeys = chiefs.mapTo(HashSet()) { it.projectKey }
    val chiefLedByKey = HashMap<String, MutableList<UnifiedItem>>()
    val ownItems = mutableListOf<UnifiedItem>()
    for (item in allMain) {
        val top = byId[tops[item.id]]
        val projectKey = top?.project
        if (top?.chiefLed == true && projectKey != null && projectKey in chiefKeys) {
            chiefLedByKey.getOrPut(projectKey) { mutableListOf() }.add(item)
        } else {
            ownItems.add(item)
        }
    }
    return chiefLedByKey to ownItems
}

private fun buildChiefEntry(
    entry: ChiefTreeInput,
    rawLed: List<UnifiedItem>,
    seq: Int,
): RankedTeamEntry {
    val sortedLed = sortChildTreeItems(rawLed)
    var urgency = entry.chief?.urgencyRank() ?: URGENCY_IDLE
    var activity = entry.chief?.activityAt() ?: 0L
    for (item in sortedLed) {
        urgency = minOf(urgency, item.urgencyRank())
        activity = maxOf(activity, item.activityAt())
    }
    val team =
        UnifiedTeam(
            id = entry.id,
            host = entry.host,
            project = entry.project,
            chief = entry.chief,
            items = sortedLed,
        )
    return RankedTeamEntry(
        urgency = urgency,
        activity = activity,
        emptyChief = entry.chief == null && sortedLed.isEmpty(),
        seq = seq,
        team = team,
    )
}

private fun buildOwnEntry(
    subtree: RankedSubtree,
    seq: Int,
): RankedTeamEntry {
    val root = subtree.items.first()
    val team =
        UnifiedTeam(
            id = "own:${root.host.core}:${subtree.rootId}",
            host = null,
            project = null,
            chief = null,
            items = subtree.items,
        )
    return RankedTeamEntry(
        urgency = subtree.rollup.urgency,
        activity = subtree.rollup.activity,
        emptyChief = false,
        seq = seq,
        team = team,
    )
}

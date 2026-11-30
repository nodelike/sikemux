package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.MdChange
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.MdOp
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.KSerializer
import kotlinx.serialization.builtins.ListSerializer

object MdPatch {
    private val elementSerializer = MdElement.serializer()
    private val nodeSerializer = MdNode.serializer()
    private val cellSerializer = ListSerializer(nodeSerializer)
    private val rowSerializer = ListSerializer(cellSerializer)

    fun apply(
        op: MdOp,
        blocks: List<MdElement>,
    ): List<MdElement> = patchElements(blocks, opPath(op), 0, op)

    fun applyChange(
        tree: PartTree?,
        change: MdChange?,
        fromText: String,
        nextText: String,
    ): PartTree? {
        if (change == null) return tree
        val first = change.o.firstOrNull()
        val whole = first is MdOp.List && first.p.isEmpty() && first.at == 0L
        if (!whole && tree?.n != fromText.length.toLong()) return null
        var blocks = if (whole) emptyList() else tree?.blocks.orEmpty()
        for (op in change.o) {
            blocks = apply(op, blocks)
        }
        return if (change.n == nextText.length.toLong()) PartTree(blocks = blocks, n = change.n) else null
    }

    private fun opPath(op: MdOp): List<Long> =
        when (op) {
            is MdOp.List -> op.p
            is MdOp.Text -> op.p
        }

    private fun growText(
        text: String,
        op: MdOp.Text,
    ): String {
        val cut = op.at.toInt().coerceIn(0, text.length)
        return text.substring(0, cut) + op.s
    }

    private fun <T> patchList(
        list: List<T>,
        op: MdOp,
        serializer: KSerializer<T>,
    ): List<T> {
        val change = op as? MdOp.List ?: return list
        val keepCount = change.at.toInt().coerceIn(0, list.size)
        val added =
            change.c.mapNotNull { item ->
                runCatching { WireJson.decodeFromJsonElement(serializer, item) }.getOrNull()
            }
        val out = ArrayList<T>(keepCount + added.size)
        for (index in 0 until keepCount) {
            out.add(list[index])
        }
        out.addAll(added)
        return out
    }

    private fun patchElements(
        list: List<MdElement>,
        path: List<Long>,
        depth: Int,
        op: MdOp,
    ): List<MdElement> {
        if (depth >= path.size) return patchList(list, op, elementSerializer)
        val index = path[depth].toInt()
        if (index !in list.indices) return list
        val updated = patchElement(list[index], path, depth + 1, op)
        if (updated === list[index]) return list
        return list.toMutableList().apply { this[index] = updated }
    }

    private fun patchNodes(
        list: List<MdNode>,
        path: List<Long>,
        depth: Int,
        op: MdOp,
    ): List<MdNode> {
        if (depth >= path.size) return patchList(list, op, nodeSerializer)
        val index = path[depth].toInt()
        if (index !in list.indices) return list
        val target = list[index]
        val updated =
            when (target) {
                is MdNode.Text ->
                    if (depth + 1 >= path.size && op is MdOp.Text) {
                        MdNode.Text(growText(target.value, op))
                    } else {
                        target
                    }
                is MdNode.Element -> {
                    val inner = patchElement(target.value, path, depth + 1, op)
                    if (inner === target.value) target else MdNode.Element(inner)
                }
            }
        if (updated === target) return list
        return list.toMutableList().apply { this[index] = updated }
    }

    private fun patchElement(
        node: MdElement,
        path: List<Long>,
        depth: Int,
        op: MdOp,
    ): MdElement {
        if (depth >= path.size && op is MdOp.Text) {
            return when (node) {
                is MdElement.Pre -> node.copy(v = growText(node.v, op))
                is MdElement.Code -> node.copy(v = growText(node.v, op))
                else -> node
            }
        }
        if (node is MdElement.Table) {
            return node.copy(rows = patchTableRows(node.rows, path, depth, op))
        }
        val children = node.childrenOrNull() ?: return node
        val updated = patchNodes(children, path, depth, op)
        return if (updated === children) node else node.withChildren(updated)
    }

    private fun patchTableRows(
        rows: List<List<List<MdNode>>>,
        path: List<Long>,
        depth: Int,
        op: MdOp,
    ): List<List<List<MdNode>>> {
        if (depth >= path.size) return patchList(rows, op, rowSerializer)
        val rowIndex = path[depth].toInt()
        if (rowIndex !in rows.indices) return rows
        val row = rows[rowIndex]
        val updatedRow =
            if (depth + 1 >= path.size) {
                patchList(row, op, cellSerializer)
            } else {
                patchTableCell(row, path, depth + 1, op)
            }
        if (updatedRow === row) return rows
        return rows.toMutableList().apply { this[rowIndex] = updatedRow }
    }

    private fun patchTableCell(
        row: List<List<MdNode>>,
        path: List<Long>,
        depth: Int,
        op: MdOp,
    ): List<List<MdNode>> {
        val cellIndex = path[depth].toInt()
        if (cellIndex !in row.indices) return row
        val updatedCell = patchNodes(row[cellIndex], path, depth + 1, op)
        if (updatedCell === row[cellIndex]) return row
        return row.toMutableList().apply { this[cellIndex] = updatedCell }
    }
}

fun MdElement.childrenOrNull(): List<MdNode>? =
    when (this) {
        is MdElement.P -> c
        is MdElement.H -> c
        is MdElement.Quote -> c
        is MdElement.Ul -> c
        is MdElement.Ol -> c
        is MdElement.Li -> c
        is MdElement.Fndef -> c
        is MdElement.Em -> c
        is MdElement.Strong -> c
        is MdElement.Del -> c
        is MdElement.Faint -> c
        is MdElement.A -> c
        is MdElement.Path -> c
        is MdElement.Div -> c
        is MdElement.Details -> c
        else -> null
    }

fun MdElement.withChildren(c: List<MdNode>): MdElement =
    when (this) {
        is MdElement.P -> copy(c = c)
        is MdElement.H -> copy(c = c)
        is MdElement.Quote -> copy(c = c)
        is MdElement.Ul -> copy(c = c)
        is MdElement.Ol -> copy(c = c)
        is MdElement.Li -> copy(c = c)
        is MdElement.Fndef -> copy(c = c)
        is MdElement.Em -> copy(c = c)
        is MdElement.Strong -> copy(c = c)
        is MdElement.Del -> copy(c = c)
        is MdElement.Faint -> copy(c = c)
        is MdElement.A -> copy(c = c)
        is MdElement.Path -> copy(c = c)
        is MdElement.Div -> copy(c = c)
        is MdElement.Details -> copy(c = c)
        else -> this
    }

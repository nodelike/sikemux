package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.MdAlign
import com.nodelike.sikemux.core.MdChange
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.MdOp
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonElement
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class MdPatchTest {
    private fun encodeElement(el: MdElement): JsonElement = WireJson.encodeToJsonElement(MdElement.serializer(), el)

    private fun encodeNode(node: MdNode): JsonElement = WireJson.encodeToJsonElement(MdNode.serializer(), node)

    @Test
    fun `applies whole-tree replacement and incremental text growth`() {
        val initialBlock = MdElement.P(listOf(MdNode.Text("Hello")))
        val replace =
            MdChange(
                o = listOf(MdOp.List(p = emptyList(), at = 0L, c = listOf(encodeElement(initialBlock)))),
                n = 5L,
            )
        val tree1 = MdPatch.applyChange(tree = null, change = replace, fromText = "", nextText = "Hello")
        assertNotNull(tree1)
        assertEquals(listOf(initialBlock), tree1!!.blocks)
        assertEquals(5L, tree1.n)

        val grow =
            MdChange(
                o = listOf(MdOp.Text(p = listOf(0L, 0L), at = 5L, s = " world")),
                n = 11L,
            )
        val tree2 = MdPatch.applyChange(tree = tree1, change = grow, fromText = "Hello", nextText = "Hello world")
        assertNotNull(tree2)
        assertEquals(listOf(MdElement.P(listOf(MdNode.Text("Hello world")))), tree2!!.blocks)
    }

    @Test
    fun `rejects incremental patch when character count mismatches`() {
        val tree = PartTree(blocks = listOf(MdElement.P(listOf(MdNode.Text("abc")))), n = 3L)
        val stalePatch = MdChange(o = listOf(MdOp.Text(p = listOf(0L, 0L), at = 3L, s = "d")), n = 4L)
        assertNull(MdPatch.applyChange(tree, stalePatch, fromText = "ab", nextText = "abcd"))
        assertNull(MdPatch.applyChange(tree, stalePatch, fromText = "abc", nextText = "abcde"))
    }

    @Test
    fun `grows text with UTF-16 surrogate pairs accurately`() {
        val emoji = "\uD83D\uDE80"
        val start = "Go $emoji"
        val tree = PartTree(blocks = listOf(MdElement.P(listOf(MdNode.Text(start)))), n = start.length.toLong())
        val next = "$start fast"
        val op = MdOp.Text(p = listOf(0L, 0L), at = start.length.toLong(), s = " fast")
        val updated = MdPatch.applyChange(tree, MdChange(o = listOf(op), n = next.length.toLong()), start, next)
        assertNotNull(updated)
        assertEquals(next, FindText.shown(updated!!.blocks))
    }

    @Test
    fun `patches nested code blocks, strong text, list items, and table cells`() {
        val pre = MdElement.Pre(lang = "kotlin", v = "val x = 1")
        val prePatched = MdPatch.apply(MdOp.Text(p = listOf(0L), at = 9L, s = "\nval y = 2"), listOf(pre))
        assertEquals("val x = 1\nval y = 2", (prePatched[0] as MdElement.Pre).v)

        val table =
            MdElement.Table(
                align = listOf(MdAlign.LEFT, MdAlign.RIGHT),
                head = listOf(listOf(MdNode.Text("Col")), listOf(MdNode.Text("Val"))),
                rows = listOf(listOf(listOf(MdNode.Text("a")), listOf(MdNode.Text("1")))),
            )
        val patchedCell =
            MdPatch.apply(MdOp.Text(p = listOf(0L, 0L, 1L, 0L), at = 1L, s = "00"), listOf(table))
        val patchedTable = patchedCell[0] as MdElement.Table
        assertEquals("100", (patchedTable.rows[0][1][0] as MdNode.Text).value)

        val newRowJson =
            WireJson.encodeToJsonElement(
                ListSerializer(ListSerializer(MdNode.serializer())),
                listOf(listOf(MdNode.Text("b")), listOf(MdNode.Text("2"))),
            )
        val addedRow = MdPatch.apply(MdOp.List(p = listOf(0L), at = 1L, c = listOf(newRowJson)), patchedCell)
        assertEquals(2, (addedRow[0] as MdElement.Table).rows.size)

        val ul = MdElement.Ul(listOf(MdNode.Element(MdElement.Li(c = listOf(MdNode.Text("first"))))))
        val li2 = encodeNode(MdNode.Element(MdElement.Li(c = listOf(MdNode.Text("second")))))
        val patchedUl = MdPatch.apply(MdOp.List(p = listOf(0L), at = 1L, c = listOf(li2)), listOf(ul))
        assertEquals(2, (patchedUl[0] as MdElement.Ul).c.size)
    }

    @Test
    fun `formats markdown tables back to pipe-delimited markdown`() {
        val table =
            MdElement.Table(
                align = listOf(MdAlign.LEFT, MdAlign.CENTER, MdAlign.RIGHT),
                head =
                    listOf(
                        listOf(MdNode.Text("Name")),
                        listOf(MdNode.Text("Mode")),
                        listOf(MdNode.Text("Count")),
                    ),
                rows =
                    listOf(
                        listOf(
                            listOf(MdNode.Element(MdElement.Code("a|b"))),
                            listOf(MdNode.Element(MdElement.Strong(listOf(MdNode.Text("ok"))))),
                            listOf(MdNode.Text("42")),
                        ),
                    ),
            )
        val expected =
            """
            | Name | Mode | Count |
            | :--- | :---: | ---: |
            | `a\|b` | **ok** | 42 |
            """.trimIndent()
        assertEquals(expected, tableToMarkdown(table))
    }
}

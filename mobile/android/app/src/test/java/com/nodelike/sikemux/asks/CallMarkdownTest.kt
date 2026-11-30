package com.nodelike.sikemux.asks

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class CallMarkdownTest {
    @Test
    fun parsesBoldCodeLinksAndBullets() {
        val line =
            "- **Pick:** **A · Quiet Inline Ribbon** (`Handed over by @Gabi · Done`) — see [spec](https://sikemux.com)"
        assertEquals(
            listOf(
                CallMdSpan.Text("• "),
                CallMdSpan.Strong(listOf(CallMdSpan.Text("Pick:"))),
                CallMdSpan.Text(" "),
                CallMdSpan.Strong(listOf(CallMdSpan.Text("A · Quiet Inline Ribbon"))),
                CallMdSpan.Text(" ("),
                CallMdSpan.Code("Handed over by @Gabi · Done"),
                CallMdSpan.Text(") — see "),
                CallMdSpan.Link(listOf(CallMdSpan.Text("spec")), "https://sikemux.com"),
            ),
            parseCallMarkdown(line),
        )
    }

    @Test
    fun stripsMarkdownForFallbackHeadline() {
        val raw =
            "Which UI from `@Mahado`'s [mockups](https://sikemux.com) should we pick?\n\n**Pick:** **A**"
        assertEquals(
            "Which UI from @Mahado's mockups should we pick?",
            stripCallMarkdown(raw),
        )
    }
}

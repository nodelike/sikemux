package com.nodelike.sikemux.asks

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntSize
import com.nodelike.sikemux.design.InlinePillSizer
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTypography
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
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

    @Test
    fun sizesInlineAgentPillsWithMeasuredTextPlusChrome() {
        val density = Density(density = 1f, fontScale = 1f)
        val sizer =
            InlinePillSizer(density, SikemuxTypography.Default) { text, _ ->
                IntSize(text.length * 9 + 4, 16)
            }
        val crew =
            AskCrew(
                listOf(
                    AskAgent(id = "a1", written = "@Hatchan", chief = false, provider = "antigravity"),
                    AskAgent(id = "a2", written = "@Zeno", chief = false, provider = "antigravity"),
                ),
            )

        val (_, inlines) =
            CallMdBuilder(
                strong = Color.White,
                palette = SikemuxPalette.Standard,
                crew = crew,
                onOpenUrl = {},
                onOpenAgent = {},
                pillSizer = sizer,
            ).build(parseCallMarkdown("Spawned @Zeno and @Hatchan"))

        assertEquals(2, inlines.size)
        val widths = inlines.values.map { it.placeholder.width.value }
        assertTrue(widths[0] >= (5 * 9 + 4) + 30f, "Expected @Zeno placeholder (${widths[0]}) to fit text + chrome")
        assertTrue(widths[1] >= (8 * 9 + 4) + 30f, "Expected @Hatchan placeholder (${widths[1]}) to fit text + chrome")
    }

    @Test
    fun drawsAnArtifactLinkWithItsMarkAndOpensThatArtifact() {
        val url = "sikemux://artifact/7003c4fda33247dd88a1124787c5c458?ask=q1"
        val opened = ArrayList<String>()
        val (text, inlines) =
            CallMdBuilder(
                strong = Color.White,
                palette = SikemuxPalette.Standard,
                crew = AskCrew.Empty,
                onOpenUrl = { openAskLink(it, NoWeb) { page -> opened.add(page) } },
                onOpenAgent = {},
            ).build(parseCallMarkdown("Compare the [mockups]($url) first"))

        assertEquals(1, inlines.size)
        val link = text.getLinkAnnotations(0, text.length).single()
        assertEquals("mockups", text.text.substring(link.start, link.end))
        val clickable = link.item as LinkAnnotation.Clickable
        assertEquals(TextDecoration.Underline, clickable.styles?.style?.textDecoration)
        clickable.linkInteractionListener?.onClick(clickable)
        assertEquals(listOf("7003c4fda33247dd88a1124787c5c458"), opened)
        assertEquals("Compare the mockups first", stripCallMarkdown("Compare the [mockups]($url) first"))
    }

    @Test
    fun leavesOtherAppAddressesAsWords() {
        val line = "[why](sikemux://why/7003c4fda33247dd88a1124787c5c458)"
        assertEquals(listOf(CallMdSpan.Text(line)), parseCallMarkdown(line))
    }

    private object NoWeb : UriHandler {
        override fun openUri(uri: String) = error("$uri went to the phone")
    }
}

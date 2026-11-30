package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.SentChip
import com.nodelike.sikemux.core.SentChipKind
import com.nodelike.sikemux.core.SentSpan
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.core.WhyKind
import com.nodelike.sikemux.core.WhyOpen
import com.nodelike.sikemux.design.SikemuxPalette
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class MarkdownInlineTest {
    private val chief =
        NamedAgentInfo(
            id = "agent-chief",
            written = "@Chief",
            chief = true,
            provider = "antigravity",
        )

    private fun buildInline(
        nodes: List<MdNode>,
        crew: TranscriptCrew = TranscriptCrew(listOf(chief)),
        whyChips: List<WhyChip> = emptyList(),
    ): BuiltInline =
        InlineMarkdownBuilder(
            crew = crew,
            whyChips = whyChips,
            marks = null,
            palette = SikemuxPalette.Standard,
            callbacks = MarkdownCallbacks(),
        ).build(nodes)

    @Test
    fun buildsServiceLinkFilePathAndHostImageIconsWithoutEmptyAlternateTextCrash() {
        val nodes =
            listOf(
                MdNode.Text("Check "),
                MdNode.Element(
                    MdElement.A(
                        href = "https://github.com/nodelike/sikemux/pull/123",
                        c = listOf(MdNode.Text("PR #123")),
                    ),
                ),
                MdNode.Text(", "),
                MdNode.Element(
                    MdElement.Path(
                        href = "mobile/android/app/build.gradle.kts",
                        c = listOf(MdNode.Text("build.gradle.kts")),
                    ),
                ),
                MdNode.Text(", and "),
                MdNode.Element(
                    MdElement.A(
                        href = "/tmp/crash-shot.png",
                        file = true,
                        c = listOf(MdNode.Text("crash-shot.png")),
                    ),
                ),
            )

        val built = buildInline(nodes)

        assertEquals(3, built.inlines.size)
        assertEquals(3, built.annotated.text.count { it == '\uFFFC' })
        assertTrue(built.annotated.text.contains("PR #123"))
        assertTrue(built.annotated.text.contains("build.gradle.kts"))
        assertTrue(built.annotated.text.contains("crash-shot.png"))
    }

    @Test
    fun buildsAgentMentionsAndWhyChipsCleanly() {
        val chip =
            WhyChip(
                href = "${WhyLink.PREFIX}1",
                kind = WhyKind.DECISION,
                open = WhyOpen.Chat("agent-chief"),
            )
        val nodes =
            listOf(
                MdNode.Text("Ping @Chief "),
                MdNode.Element(MdElement.A(href = chip.href, c = listOf(MdNode.Text("decided")))),
            )

        val built = buildInline(nodes, whyChips = listOf(chip))

        assertEquals(2, built.inlines.size)
        assertTrue(built.annotated.text.contains("@Chief"))
        assertTrue(built.annotated.text.contains("decided"))
    }

    @Test
    fun buildsSentChipWithEmptyLabelWithoutCrashing() {
        val spans =
            listOf(
                SentSpan(text = "See "),
                SentSpan(text = "@", chip = SentChip(kind = SentChipKind.FILE, label = "+")),
            )

        val (annotated, inlines) =
            buildSentText(
                text = "See @",
                spans = spans,
                typed = emptyList(),
                finding = null,
                crew = TranscriptCrew.Empty,
                thumbs = emptyMap(),
                palette = SikemuxPalette.Standard,
                callbacks = MessageRowCallbacks(),
            )

        assertEquals(1, inlines.size)
        assertTrue(annotated.text.contains('\uFFFC'))
    }
}

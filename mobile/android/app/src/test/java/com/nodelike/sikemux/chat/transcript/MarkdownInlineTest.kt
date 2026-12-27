package com.nodelike.sikemux.chat.transcript

import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntSize
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.SentChip
import com.nodelike.sikemux.core.SentChipKind
import com.nodelike.sikemux.core.SentSpan
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.core.WhyKind
import com.nodelike.sikemux.core.WhyOpen
import com.nodelike.sikemux.design.InlinePillSizer
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTypography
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
        callbacks: MarkdownCallbacks = MarkdownCallbacks(),
    ): BuiltInline =
        InlineMarkdownBuilder(
            crew = crew,
            whyChips = whyChips,
            marks = null,
            palette = SikemuxPalette.Standard,
            callbacks = callbacks,
        ).build(nodes)

    private fun artifactLink(suffix: String = "") =
        listOf(
            MdNode.Text("I rewrote "),
            MdNode.Element(
                MdElement.A(
                    href = "sikemux://artifact/7003c4fda33247dd88a1124787c5c458$suffix",
                    title = "Full-App UI/UX Cleanup & Reorganization Plan",
                    c = listOf(MdNode.Text("Full-App UI/UX Cleanup & Reorganization…")),
                ),
            ),
        )

    @Test
    fun artifactLinkIsMarkedAndATapOpensItsArtifact() {
        for (suffix in listOf("", "?ask=q1", "#plan")) {
            val opened = mutableListOf<Pair<String, String>>()
            val callbacks = MarkdownCallbacks(onOpenArtifact = { page, title -> opened += page to title })
            val built = buildInline(artifactLink(suffix), callbacks = callbacks)

            val link = built.annotated.getLinkAnnotations(0, built.annotated.length).single()
            assertEquals(1, built.inlines.size)
            assertEquals(
                "Full-App UI/UX Cleanup & Reorganization…",
                built.annotated.text.substring(link.start, link.end),
            )
            val clickable = link.item as LinkAnnotation.Clickable
            assertEquals(TextDecoration.Underline, clickable.styles?.style?.textDecoration)
            clickable.linkInteractionListener?.onClick(clickable)
            assertEquals(
                listOf("7003c4fda33247dd88a1124787c5c458" to "Full-App UI/UX Cleanup & Reorganization Plan"),
                opened,
            )
        }
    }

    @Test
    fun artifactLinkIsPlainWordsWhereNothingCanOpenIt() {
        val built = buildInline(artifactLink())

        assertEquals("I rewrote Full-App UI/UX Cleanup & Reorganization…", built.annotated.text)
        assertTrue(built.annotated.getLinkAnnotations(0, built.annotated.length).isEmpty())
        assertTrue(built.inlines.isEmpty())
    }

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
        assertEquals(2, built.annotated.text.count { it == '\uFFFC' })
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

    @Test
    fun agentMentionPlaceholdersFitShortAndNormalNamesWithoutTruncation() {
        val density = Density(density = 1f, fontScale = 1f)
        val measuredWidths =
            mapOf(
                "@Zeno" to 44,
                "@Chief" to 47,
                "@Hanami" to 58,
                "@Hatchan" to 65,
                "@Matsukaze" to 84,
            )
        val sizer =
            InlinePillSizer(density, SikemuxTypography.Default) { text, _ ->
                IntSize(measuredWidths.getValue(text), 16)
            }
        val agents =
            measuredWidths.keys
                .sortedByDescending { it.length }
                .mapIndexed { idx, handle ->
                    NamedAgentInfo(
                        id = "a-$idx",
                        written = handle,
                        chief = handle == "@Chief",
                        provider = "antigravity",
                    )
                }
        val ordered = listOf("@Zeno", "@Chief", "@Hanami", "@Hatchan", "@Matsukaze")
        val built =
            InlineMarkdownBuilder(
                crew = TranscriptCrew(agents),
                whyChips = emptyList(),
                marks = null,
                palette = SikemuxPalette.Standard,
                callbacks = MarkdownCallbacks(),
                pillSizer = sizer,
            ).build(listOf(MdNode.Text(ordered.joinToString(" "))))

        assertEquals(ordered.size, built.inlines.size)
        val placeholders = built.inlines.values.map { it.placeholder }
        ordered.forEachIndexed { idx, name ->
            val minNeeded = measuredWidths.getValue(name) + 30f
            val actual = placeholders[idx].width.value
            assertTrue(actual >= minNeeded, "Expected $name placeholder ($actual sp) >= $minNeeded sp")
        }
    }

    @Test
    fun sentAgentAndImageChipPlaceholdersMeasureDisplayedLabels() {
        val density = Density(density = 1f, fontScale = 1f)
        val sizer =
            InlinePillSizer(density, SikemuxTypography.Default) { text, _ ->
                IntSize(text.length * 9 + 4, 16)
            }
        val zeno = NamedAgentInfo(id = "agent-zeno", written = "@Zeno", chief = false, provider = "antigravity")
        val spans =
            listOf(
                SentSpan(
                    text = "@Zeno",
                    chip = SentChip(kind = SentChipKind.AGENT, label = "Zeno", carried = "agent-zeno"),
                ),
                SentSpan(text = " "),
                SentSpan(text = "[Image #1]", chip = SentChip(kind = SentChipKind.IMAGE, label = "Image #1")),
            )

        val (_, inlines) =
            buildSentText(
                text = "@Zeno [Image #1]",
                spans = spans,
                typed = emptyList(),
                finding = null,
                crew = TranscriptCrew(listOf(zeno)),
                thumbs = emptyMap(),
                palette = SikemuxPalette.Standard,
                callbacks = MessageRowCallbacks(),
                pillSizer = sizer,
            )

        assertEquals(2, inlines.size)
        val widths = inlines.values.map { it.placeholder.width.value }
        assertTrue(widths[0] >= ("@Zeno".length * 9 + 4) + 30f)
        assertTrue(widths[1] >= ("Image #1".length * 9 + 4) + 30f)
    }
}

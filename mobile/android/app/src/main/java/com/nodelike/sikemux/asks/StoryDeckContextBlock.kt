package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

// What led to an ask and the case against it, read before its choices.
@Composable
internal fun StoryDeckContextBlock(
    context: StoryDeckContext,
    action: String?,
    crew: AskCrew,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val style = typography.ui(13.5f).copy(lineHeight = 20.sp)
    Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h), modifier = Modifier.fillMaxWidth()) {
        context.lines.forEach { line ->
            CallMarkdownText(
                raw = line,
                strong = palette.ink,
                style = style,
                color = palette.secondary,
                crew = crew,
                onOpenUrl = onOpenLink,
                onOpenAgent = onOpenAgent,
            )
        }
        context.against.forEach { against ->
            CallMarkdownText(
                raw = "**${CallWords.AGAINST_IT}** $against",
                strong = palette.tertiary,
                style = style,
                color = palette.secondary,
                crew = crew,
                onOpenUrl = onOpenLink,
                onOpenAgent = onOpenAgent,
            )
        }
        if (action != null) {
            SectionLabel(text = CallWords.WHAT_RUNS)
            SelectionContainer {
                Text(
                    text = action,
                    style = typography.mono(12.5f),
                    color = palette.ink,
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(SikemuxRadius.control))
                            .background(palette.sunken)
                            .padding(SikemuxSpace.s3),
                )
            }
        }
    }
}

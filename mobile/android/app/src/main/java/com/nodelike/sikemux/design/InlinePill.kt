package com.nodelike.sikemux.design

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.text.appendInlineContent as composeAppendInlineContent

@Composable
fun InlinePill(
    label: String,
    modifier: Modifier = Modifier,
    title: String? = null,
    textSizeSp: Float = 13f,
    onClick: (() -> Unit)? = null,
    mark: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val pillShape = RoundedCornerShape(SikemuxRadius.inlinePill)
    val accessibleLabel = if (title != null) "$label $title" else label

    Row(
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .height((textSizeSp + 8f).dp)
                .widthIn(max = 260.dp)
                .clip(pillShape)
                .background(if (pressed && onClick != null) palette.borderStrong else palette.active)
                .then(
                    if (onClick != null) {
                        Modifier.clickable(
                            role = Role.Button,
                            interactionSource = interaction,
                            indication = null,
                            onClick = onClick,
                        )
                    } else {
                        Modifier
                    },
                )
                .semantics(mergeDescendants = true) { contentDescription = accessibleLabel }
                .padding(start = 4.dp, end = 6.dp),
    ) {
        if (mark != null) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.size(15.dp)) {
                mark()
            }
        }
        Text(
            text = label,
            style = typography.ui(textSizeSp, FontWeight.Medium),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (title != null) {
            Text(
                text = title,
                style = typography.ui(textSizeSp),
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
fun ImageInlinePill(
    index: Int,
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null,
    thumbnail: (@Composable () -> Unit)? = null,
) {
    InlinePill(
        label = "Image #$index",
        textSizeSp = 12.5f,
        onClick = onClick,
        mark = thumbnail,
        modifier = modifier,
    )
}

@Composable
fun AgentInlinePill(
    agentName: String,
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null,
    mark: (@Composable () -> Unit)? = null,
) {
    val formatted = if (agentName.startsWith("@")) agentName else "@$agentName"
    InlinePill(
        label = formatted,
        textSizeSp = 12.5f,
        onClick = onClick,
        mark = mark,
        modifier = modifier,
    )
}

// Compose throws on an empty alternate text, which icon-only inlines would otherwise pass.
fun AnnotatedString.Builder.appendInline(
    id: String,
    alternateText: String,
) = composeAppendInlineContent(id, alternateText.ifEmpty { "\uFFFC" })

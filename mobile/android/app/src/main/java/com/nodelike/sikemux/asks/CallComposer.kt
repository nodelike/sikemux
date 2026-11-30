package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
fun CallComposer(
    text: String,
    hint: String,
    secret: Boolean,
    canSend: Boolean,
    onText: (String) -> Unit,
    onSend: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1)) {
        Row(
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .clip(shape)
                    .background(palette.composer)
                    .border(1.dp, if (focused) palette.borderSelected else palette.border, shape)
                    .padding(
                        start = SikemuxSpace.s3,
                        end = SikemuxSpace.s1h,
                        top = SikemuxSpace.s1h,
                        bottom = SikemuxSpace.s1h,
                    ),
        ) {
            Box(modifier = Modifier.weight(1f).heightIn(min = 32.dp), contentAlignment = Alignment.CenterStart) {
                if (text.isEmpty()) Text(text = hint, style = SikemuxTheme.typography.body, color = palette.tertiary)
                if (secret) {
                    SecretField(text, canSend, onText, onSend, interaction)
                } else {
                    BasicTextField(
                        value = text,
                        onValueChange = onText,
                        textStyle = SikemuxTheme.typography.body.copy(color = palette.ink),
                        cursorBrush = SolidColor(palette.accent),
                        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                        maxLines = MAX_LINES,
                        interactionSource = interaction,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
            SendCircle(enabled = canSend, onSend = onSend)
        }
        if (secret && text.isNotEmpty()) {
            Text(text = CallWords.hidden(text), style = SikemuxTheme.typography.meta, color = palette.tertiary)
        }
    }
}

@Composable
private fun SecretField(
    text: String,
    canSend: Boolean,
    onText: (String) -> Unit,
    onSend: () -> Unit,
    interaction: MutableInteractionSource,
) {
    val palette = SikemuxTheme.palette
    BasicTextField(
        value = text,
        onValueChange = onText,
        textStyle = SikemuxTheme.typography.body.copy(color = palette.ink),
        cursorBrush = SolidColor(palette.accent),
        visualTransformation = PasswordVisualTransformation(),
        keyboardOptions =
            KeyboardOptions(
                autoCorrectEnabled = false,
                keyboardType = KeyboardType.Password,
                imeAction = ImeAction.Send,
            ),
        keyboardActions = KeyboardActions(onSend = { if (canSend) onSend() }),
        singleLine = true,
        interactionSource = interaction,
        modifier = Modifier.fillMaxWidth(),
    )
}

@Composable
private fun SendCircle(
    enabled: Boolean,
    onSend: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(32.dp)
                .clip(CircleShape)
                .background(if (enabled) palette.accent else palette.active)
                .clickable(enabled = enabled, onClick = onSend)
                .semantics { contentDescription = CallWords.SEND },
    ) {
        Icon(
            imageVector = PhoneIcons.ArrowUp,
            contentDescription = null,
            tint = if (enabled) palette.ground else palette.tertiary,
            modifier = Modifier.size(16.dp),
        )
    }
}

private const val MAX_LINES = 6

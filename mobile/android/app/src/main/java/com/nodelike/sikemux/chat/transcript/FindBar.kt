package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
fun FindBar(
    state: FindUiState,
    onQueryChange: (String) -> Unit,
    onFlipCase: () -> Unit,
    onFlipWord: () -> Unit,
    onStepOlder: () -> Unit,
    onStepNewer: () -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val focusRequester = remember { FocusRequester() }
    val shape = RoundedCornerShape(16.dp)

    LaunchedEffect(Unit) {
        runCatching { focusRequester.requestFocus() }
    }

    Row(
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .fillMaxWidth()
                .padding(horizontal = 10.dp, vertical = 8.dp)
                .clip(shape)
                .background(palette.composer)
                .border(1.dp, palette.border, shape)
                .padding(5.dp),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(7.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.weight(1f).height(34.dp).padding(horizontal = 8.dp),
        ) {
            BrandMark(vector = PhoneIcons.Search, size = 14.dp, tint = palette.inkFaint)
            Box(modifier = Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
                if (state.query.isEmpty()) {
                    Text(text = "Find in chat", style = typography.ui(14.5f), color = palette.inkFaint)
                }
                BasicTextField(
                    value = state.query,
                    onValueChange = onQueryChange,
                    singleLine = true,
                    textStyle = typography.ui(14.5f).copy(color = palette.ink),
                    cursorBrush = SolidColor(palette.accent),
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                    keyboardActions = KeyboardActions(onSearch = { onStepOlder() }),
                    modifier = Modifier.fillMaxWidth().focusRequester(focusRequester),
                )
            }
            if (state.label.isNotEmpty()) {
                Text(
                    text = state.label,
                    style = typography.mono(10.5f),
                    color = if (state.failed) palette.danger else palette.inkDim,
                    maxLines = 1,
                )
            }
        }
        FindToggleChip(label = "Aa", active = state.matchCase) {
            Haptics.tabSwitch()
            onFlipCase()
        }
        FindToggleChip(label = "W", active = state.wholeWord) {
            Haptics.tabSwitch()
            onFlipWord()
        }
        FindStepIcon(icon = PhoneIcons.ArrowUp, description = "Previous match") {
            Haptics.tabSwitch()
            onStepOlder()
        }
        FindStepIcon(icon = PhoneIcons.ArrowDown, description = "Next match") {
            Haptics.tabSwitch()
            onStepNewer()
        }
        FindStepIcon(icon = PhoneIcons.Close, description = "Close find", onClick = onClose)
    }
}

@Composable
private fun FindToggleChip(
    label: String,
    active: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(32.dp)
                .clip(RoundedCornerShape(9.dp))
                .background(if (active) palette.selected else Color.Transparent)
                .clickable(onClick = onClick),
    ) {
        Text(
            text = label,
            style = SikemuxTheme.typography.ui(12.5f, FontWeight.SemiBold),
            color = if (active) palette.ink else palette.inkDim,
        )
    }
}

@Composable
private fun FindStepIcon(
    icon: ImageVector,
    description: String,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(32.dp)
                .clip(RoundedCornerShape(9.dp))
                .clickable(onClick = onClick),
    ) {
        BrandMark(vector = icon, size = 15.dp, tint = palette.inkDim, contentDescription = description)
    }
}

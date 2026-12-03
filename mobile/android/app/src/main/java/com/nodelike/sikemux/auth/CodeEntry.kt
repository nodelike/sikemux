package com.nodelike.sikemux.auth

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

const val CODE_LENGTH = 6

// Six tiles drawn over one number field, so the keyboard, a paste or the SMS autofill fills them at once.
// The field stays editable while a code is checked, so the keyboard never drops; typing then is ignored.
@Composable
fun CodeEntry(
    code: String,
    onCodeChange: (String) -> Unit,
    failed: Boolean,
    disabled: Boolean,
    modifier: Modifier = Modifier,
) {
    val focus = remember { FocusRequester() }
    val haptics = LocalHaptics.current
    LaunchedEffect(Unit) { focus.requestFocus() }
    LaunchedEffect(failed) {
        if (failed) {
            haptics.errorReject()
            focus.requestFocus()
        }
    }
    BasicTextField(
        value = code,
        onValueChange = { typed ->
            if (!disabled) onCodeChange(typed.filter(Char::isDigit).take(CODE_LENGTH))
        },
        singleLine = true,
        cursorBrush = SolidColor(Color.Transparent),
        textStyle = SikemuxTheme.typography.mono(1f).copy(color = Color.Transparent),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
        modifier =
            modifier
                .focusRequester(focus)
                .semantics {
                    contentType = ContentType.SmsOtpCode
                    contentDescription = if (failed) "Code, wrong" else "Code"
                    stateDescription = if (code.isEmpty()) "Empty" else "${code.length} of $CODE_LENGTH digits"
                },
        decorationBox = { field ->
            Box(contentAlignment = Alignment.Center) {
                Box(Modifier.size(1.dp)) { field() }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    repeat(CODE_LENGTH) { index ->
                        CodeTile(
                            digit = code.getOrNull(index),
                            current = !failed && !disabled && index == code.length,
                            failed = failed,
                            disabled = disabled,
                            modifier = Modifier.padding(start = if (index == CODE_LENGTH / 2) 6.dp else 0.dp),
                        )
                    }
                }
            }
        },
    )
}

@Composable
private fun CodeTile(
    digit: Char?,
    current: Boolean,
    failed: Boolean,
    disabled: Boolean,
    modifier: Modifier,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    val fill =
        when {
            failed -> palette.danger.copy(alpha = 0.08f)
            disabled -> palette.raised
            else -> palette.sunken
        }
    val edge =
        when {
            failed -> palette.danger.copy(alpha = 0.55f)
            disabled -> palette.borderStrong
            current -> palette.borderSelected
            else -> palette.border
        }
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(width = 46.dp, height = 58.dp)
                .background(fill, shape)
                .border(1.dp, edge, shape),
    ) {
        Text(
            digit?.toString().orEmpty(),
            style = SikemuxTheme.typography.mono(26f),
            color = if (failed) palette.danger else palette.ink,
        )
    }
}

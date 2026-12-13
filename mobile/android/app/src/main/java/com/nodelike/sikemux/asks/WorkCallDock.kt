package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AnswerCallParams
import com.nodelike.sikemux.core.CallOption
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
internal fun WorkCallBottomDock(
    store: CallStore,
    core: String,
    call: PersonCall,
    draft: CallDraft,
    canAnswer: Boolean,
    bottomClearance: Dp,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val insets = WindowInsets.navigationBars.union(WindowInsets.ime).only(WindowInsetsSides.Bottom)
    val enabled = canAnswer && !draft.sending

    fun commit(option: CallOption?) {
        if (!enabled) return
        val note = draft.typed.trim()
        val params =
            if (option != null) {
                AnswerCallParams(id = call.id, option = option.id, note = note.ifEmpty { null })
            } else {
                AnswerCallParams(id = call.id, words = "Got it")
            }
        store.edit(call.id) { it.copy(typed = "") }
        store.deck.commitWithUndo(core, call, params, WorkCallRules.actionToast(call, option?.id))
    }

    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            Modifier
                .fillMaxWidth()
                .windowInsetsPadding(insets)
                .padding(
                    start = SikemuxSpace.s3,
                    end = SikemuxSpace.s3,
                    top = SikemuxSpace.s1h,
                    bottom = SikemuxSpace.s2 + bottomClearance,
                ),
    ) {
        if (WorkCallRules.isWorkRequest(call)) {
            WorkRequestNoteField(
                call = call,
                typed = draft.typed,
                enabled = enabled,
                onChange = { next -> store.edit(call.id) { it.copy(typed = next) } },
            )
            WorkRequestButtons(
                call = call,
                armedId = draft.explicitChosen.firstOrNull() ?: call.pick ?: call.options.firstOrNull()?.id,
                enabled = enabled,
                onPick = ::commit,
            )
        } else {
            StoryPrimaryActionButton(
                label = "Got it",
                enabled = enabled,
                onCommit = { commit(call.options.firstOrNull()) },
            )
        }
    }
}

@Composable
private fun WorkRequestNoteField(
    call: PersonCall,
    typed: String,
    enabled: Boolean,
    onChange: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val who = WorkCallRules.firstName(call)
    val placeholder = if (who.isBlank()) "Add a note (optional)…" else "Add a note for $who (optional)…"
    val shape = RoundedCornerShape(12.dp)
    Box(
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.composer)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 12.dp, vertical = 10.dp),
    ) {
        if (typed.isEmpty()) {
            Text(text = placeholder, style = typography.ui(14.5f), color = palette.tertiary, maxLines = 1)
        }
        BasicTextField(
            value = typed,
            onValueChange = onChange,
            enabled = enabled,
            maxLines = 3,
            textStyle = typography.ui(14.5f).copy(color = palette.ink),
            cursorBrush = SolidColor(palette.accent),
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

@Composable
private fun WorkRequestButtons(
    call: PersonCall,
    armedId: String?,
    enabled: Boolean,
    onPick: (CallOption) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
        call.options.forEach { option ->
            val armed = option.id == armedId
            val shape = RoundedCornerShape(12.dp)
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
                verticalAlignment = Alignment.CenterVertically,
                modifier =
                    Modifier
                        .weight(1f)
                        .heightIn(min = 44.dp)
                        .alpha(if (enabled) 1f else 0.45f)
                        .clip(shape)
                        .background(if (armed) palette.accent else palette.composer)
                        .border(1.dp, if (armed) palette.accent else palette.borderStrong, shape)
                        .clickable(enabled = enabled, role = Role.Button) { onPick(option) }
                        .padding(horizontal = 10.dp, vertical = 8.dp),
            ) {
                BrandMark(
                    vector = WorkCallRules.optionIcon(option),
                    size = 13.dp,
                    tint = if (armed) palette.ground else palette.secondary,
                )
                Text(
                    text = option.label,
                    style = typography.ui(14f, if (armed) FontWeight.SemiBold else FontWeight.Medium),
                    color = if (armed) palette.ground else palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

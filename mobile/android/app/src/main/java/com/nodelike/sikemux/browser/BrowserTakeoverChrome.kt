package com.nodelike.sikemux.browser

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun TakeoverTopBar(
    url: String,
    title: String,
    isLive: Boolean,
    canGoBack: Boolean,
    canGoForward: Boolean,
    onBack: () -> Unit,
    onForward: () -> Unit,
    onReload: () -> Unit,
    onClose: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1h),
    ) {
        IconActionButton(
            onClick = onBack,
            enabled = canGoBack,
            contentDescription = "Back",
            tint = palette.ink,
            modifier = Modifier.alpha(if (canGoBack) 1f else 0.35f),
        ) { BrandMark(PhoneIcons.Back, size = 16.dp) }
        IconActionButton(
            onClick = onReload,
            enabled = isLive,
            contentDescription = "Reload",
            tint = palette.secondary,
            modifier = Modifier.alpha(if (isLive) 1f else 0.35f),
        ) { BrandMark(PhoneIcons.Refresh, size = 16.dp) }
        Column(
            modifier =
                Modifier
                    .weight(1f)
                    .clip(RoundedCornerShape(SikemuxRadius.control))
                    .background(palette.sunken)
                    .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.control))
                    .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Box(
                    modifier =
                        Modifier
                            .size(6.dp)
                            .clip(CircleShape)
                            .background(if (isLive) palette.live else palette.warn),
                )
                Text(
                    text = title.ifBlank { url },
                    style = typography.ui(12.5f, FontWeight.Medium),
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Text(
                text = url,
                style = typography.mono(10.5f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (canGoForward) {
            IconActionButton(onClick = onForward, contentDescription = "Forward", tint = palette.secondary) {
                BrandMark(PhoneIcons.Chevron, size = 16.dp)
            }
        }
        IconActionButton(onClick = onClose, contentDescription = "Close", tint = palette.ink) {
            BrandMark(PhoneIcons.Close, size = 18.dp)
        }
    }
}

@Composable
internal fun BrowserKeyboardBar(
    onSendText: (String) -> Unit,
    onSendKey: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var draft by remember { mutableStateOf("") }
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        modifier =
            Modifier
                .fillMaxWidth()
                .background(palette.raised)
                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            listOf("Enter" to "Enter", "Backspace" to "Delete", "Tab" to "Tab", "Escape" to "Esc").forEach {
                    (key, label) ->
                Text(
                    text = label,
                    style = typography.ui(12f, FontWeight.Medium),
                    color = palette.ink,
                    modifier =
                        Modifier
                            .clip(RoundedCornerShape(SikemuxRadius.chip))
                            .background(palette.overlay)
                            .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.chip))
                            .clickable(role = Role.Button) {
                                Haptics.select()
                                onSendKey(key)
                            }.padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1),
                )
            }
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Box(
                modifier =
                    Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(SikemuxRadius.control))
                        .background(palette.composer)
                        .border(1.dp, palette.borderStrong, RoundedCornerShape(SikemuxRadius.control))
                        .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s2),
            ) {
                if (draft.isEmpty()) {
                    Text(text = "Type into focused page field…", style = typography.ui(14f), color = palette.inkFaint)
                }
                BasicTextField(
                    value = draft,
                    onValueChange = { draft = it },
                    textStyle = typography.ui(14f).copy(color = palette.ink),
                    cursorBrush = SolidColor(palette.accent),
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                    keyboardActions =
                        KeyboardActions(
                            onSend = {
                                if (draft.isNotEmpty()) {
                                    onSendText(draft)
                                    draft = ""
                                }
                            },
                        ),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            Text(
                text = "Type",
                style = typography.ui(13.5f, FontWeight.SemiBold),
                color = palette.ground,
                modifier =
                    Modifier
                        .clip(RoundedCornerShape(SikemuxRadius.control))
                        .background(if (draft.isNotEmpty()) palette.accent else palette.overlay)
                        .clickable(enabled = draft.isNotEmpty(), role = Role.Button) {
                            Haptics.select()
                            onSendText(draft)
                            draft = ""
                        }.padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2),
            )
        }
    }
}

@Composable
internal fun TakeoverBottomBar(
    askerName: String,
    scrollMode: Boolean,
    keyboardOpen: Boolean,
    zoomed: Boolean,
    onToggleScroll: () -> Unit,
    onToggleKeyboard: () -> Unit,
    onResetZoom: () -> Unit,
    onHandBackDone: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val handle = askerName.trim().removePrefix("@").ifEmpty { "agent" }
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            Modifier
                .fillMaxWidth()
                .background(palette.ground)
                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2h),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            TakeoverToolPill(
                label = if (scrollMode) "Scroll mode" else "Tap mode",
                active = scrollMode,
                onClick = onToggleScroll,
            )
            TakeoverToolPill(label = "Keyboard", active = keyboardOpen, onClick = onToggleKeyboard)
            if (zoomed) {
                TakeoverToolPill(label = "Reset zoom", active = false, onClick = onResetZoom)
            }
            Spacer(modifier = Modifier.weight(1f))
            BrandMark(PhoneIcons.Shield, size = 12.dp, tint = palette.tertiary)
            Text(text = "E2EE", style = typography.mono(10.5f), color = palette.tertiary)
        }
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(SikemuxRadius.control))
                    .background(palette.accent)
                    .clickable(role = Role.Button, onClick = onHandBackDone)
                    .padding(vertical = SikemuxSpace.s3),
        ) {
            Text(
                text = "Done, hand back to @$handle",
                style = typography.ui(15f, FontWeight.SemiBold),
                color = palette.ground,
            )
        }
    }
}

@Composable
private fun TakeoverToolPill(
    label: String,
    active: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    Text(
        text = label,
        style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium),
        color = if (active) palette.accent else palette.secondary,
        modifier =
            Modifier
                .clip(shape)
                .background(if (active) palette.accentSoft else palette.raised)
                .border(1.dp, if (active) palette.accent else palette.border, shape)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1),
    )
}

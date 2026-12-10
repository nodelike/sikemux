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
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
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
    canGoBack: Boolean,
    isLive: Boolean,
    tabCount: Int?,
    onBack: () -> Unit,
    onNavigate: (String) -> Unit,
    onReload: () -> Unit,
    onShowTabs: () -> Unit,
    onClose: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var draft by remember(url) { mutableStateOf(url) }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s0),
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s1h, vertical = SikemuxSpace.s1),
    ) {
        IconActionButton(
            onClick = onBack,
            enabled = canGoBack,
            contentDescription = "Back",
            tint = palette.ink,
            modifier = Modifier.alpha(if (canGoBack) 1f else 0.35f),
        ) { BrandMark(PhoneIcons.Back, size = 16.dp) }
        Box(
            contentAlignment = Alignment.CenterStart,
            modifier =
                Modifier
                    .weight(1f)
                    .clip(RoundedCornerShape(SikemuxRadius.control))
                    .background(palette.sunken)
                    .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.control))
                    .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1h),
        ) {
            BasicTextField(
                value = draft,
                onValueChange = { draft = it },
                textStyle = typography.mono(12f).copy(color = palette.ink),
                cursorBrush = SolidColor(palette.accent),
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
                keyboardActions = KeyboardActions(onGo = { if (draft.isNotBlank()) onNavigate(draft.trim()) }),
                modifier = Modifier.fillMaxWidth(),
            )
        }
        IconActionButton(
            onClick = onReload,
            enabled = isLive,
            contentDescription = "Reload",
            tint = palette.secondary,
            modifier = Modifier.alpha(if (isLive) 1f else 0.35f),
        ) { BrandMark(PhoneIcons.Refresh, size = 16.dp) }
        if (tabCount != null) {
            TabCounter(count = tabCount, onClick = onShowTabs)
        }
        IconActionButton(onClick = onClose, contentDescription = "Close", tint = palette.ink) {
            BrandMark(PhoneIcons.Close, size = 18.dp)
        }
    }
}

@Composable
private fun TabCounter(
    count: Int,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(5.dp)
    IconActionButton(onClick = onClick, contentDescription = "$count tabs", tint = palette.ink) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier.size(21.dp).border(1.6.dp, palette.ink, shape),
        ) {
            Text(
                text = count.toString(),
                style = SikemuxTheme.typography.ui(11f, FontWeight.Bold),
                color = palette.ink,
            )
        }
    }
}

@Composable
internal fun KeyboardFab(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(44.dp)
                .clip(CircleShape)
                .background(palette.raised.copy(alpha = 0.92f))
                .border(1.dp, palette.borderStrong, CircleShape)
                .clickable(role = Role.Button) {
                    Haptics.select()
                    onClick()
                }.semantics { contentDescription = "Keyboard" },
    ) { BrandMark(PhoneIcons.Keyboard, size = 18.dp, tint = palette.ink) }
}

@Composable
internal fun NoTabsOpen(
    onNewTab: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3, Alignment.CenterVertically),
        modifier = modifier.background(palette.sunken),
    ) {
        BrandMark(PhoneIcons.Monitor, size = 30.dp, tint = palette.tertiary)
        Text(text = "No tabs open", style = typography.ui(15f, FontWeight.SemiBold), color = palette.secondary)
        Text(
            text = "New tab",
            style = typography.ui(14f, FontWeight.SemiBold),
            color = palette.ground,
            modifier =
                Modifier
                    .clip(CircleShape)
                    .background(palette.accent)
                    .clickable(role = Role.Button, onClick = onNewTab)
                    .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2),
        )
    }
}

@Composable
internal fun BrowserKeyboardBar(
    onSendText: (String) -> Unit,
    onSendKey: (String) -> Unit,
    onHide: () -> Unit,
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
            Spacer(modifier = Modifier.weight(1f))
            IconActionButton(onClick = onHide, contentDescription = "Hide keyboard", tint = palette.secondary) {
                BrandMark(PhoneIcons.Close, size = 14.dp)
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
                    Text(text = "Type into the page", style = typography.ui(14f), color = palette.inkFaint)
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
internal fun HandBackBar(
    askerName: String,
    onDone: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val handle = askerName.trim().removePrefix("@").ifEmpty { "agent" }
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .fillMaxWidth()
                .background(palette.ground)
                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2h)
                .clip(RoundedCornerShape(SikemuxRadius.control))
                .background(palette.accent)
                .clickable(role = Role.Button, onClick = onDone)
                .padding(vertical = SikemuxSpace.s3),
    ) {
        Text(
            text = "Done, hand back to @$handle",
            style = SikemuxTheme.typography.ui(15f, FontWeight.SemiBold),
            color = palette.ground,
        )
    }
}

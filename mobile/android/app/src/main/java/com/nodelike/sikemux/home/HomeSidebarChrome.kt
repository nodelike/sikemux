package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitHorizontalTouchSlopOrCancellation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

private val SEARCH_FIELD_SHAPE = RoundedCornerShape(12.dp)
private val FOOTER_ACTION_SHAPE = RoundedCornerShape(12.dp)
private const val MAX_BADGE_COUNT = 99
private const val SEARCH_SURFACE_BLEND = 0.72f
private const val DISABLED_ALPHA = 0.45f
private const val DRAWER_SCRIM_ALPHA = 0.62f
private const val DRAWER_SNAP_THRESHOLD = 0.35f
private const val DRAWER_FLING_VELOCITY_PX = 750f
private const val VELOCITY_SCALE = 60f

@Composable
internal fun SidebarHeader(
    searchOpen: Boolean,
    searchQuery: String,
    surface: Color,
    onOpenSearch: () -> Unit,
    onQueryChange: (String) -> Unit,
    onCloseSearch: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    if (searchOpen) {
        SidebarSearchBar(
            query = searchQuery,
            surface = surface,
            onQueryChange = onQueryChange,
            onClose = onCloseSearch,
        )
    } else {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(54.dp)
                    .padding(start = 18.dp, end = 6.dp),
        ) {
            BrandMark(vector = PhoneIcons.Brand, size = 22.dp, tint = palette.accent)
            Text(
                text = "Sikemux",
                style = SikemuxTheme.typography.ui(17f, FontWeight.SemiBold).copy(letterSpacing = (-0.3).sp),
                color = palette.ink,
                modifier = Modifier.weight(1f),
            )
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(44.dp)
                        .clip(FOOTER_ACTION_SHAPE)
                        .clickable(role = Role.Button, onClick = onOpenSearch)
                        .semantics { contentDescription = "Search projects, agents, and chats" },
            ) {
                BrandMark(vector = PhoneIcons.Search, size = 19.dp, tint = palette.secondary)
            }
        }
    }
}

@Composable
private fun SidebarSearchBar(
    query: String,
    surface: Color,
    onQueryChange: (String) -> Unit,
    onClose: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val focusRequester = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) { runCatching { focusRequester.requestFocus() } }

    val fieldFill = remember(surface, palette.raised) { lerp(surface, palette.raised, SEARCH_SURFACE_BLEND) }
    val borderColor = if (focused) palette.borderSelected else palette.borderStrong.copy(alpha = 0.6f)

    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier.fillMaxWidth().height(54.dp).padding(horizontal = 12.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(44.dp)
                    .clip(SEARCH_FIELD_SHAPE)
                    .background(fieldFill)
                    .border(1.dp, borderColor, SEARCH_FIELD_SHAPE)
                    .padding(start = 12.dp, end = 4.dp),
        ) {
            BrandMark(vector = PhoneIcons.Search, size = 17.dp, tint = palette.tertiary)
            Box(modifier = Modifier.weight(1f)) {
                if (query.isEmpty()) {
                    Text(
                        text = "Projects, agents, chats",
                        style = SikemuxTheme.typography.ui(15f),
                        color = palette.inkFaint,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                BasicTextField(
                    value = query,
                    onValueChange = onQueryChange,
                    singleLine = true,
                    textStyle = SikemuxTheme.typography.ui(15f).copy(color = palette.ink),
                    cursorBrush = SolidColor(palette.accent),
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .focusRequester(focusRequester)
                            .onFocusChanged { focused = it.isFocused },
                )
            }
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(36.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .clickable(role = Role.Button, onClick = onClose)
                        .semantics { contentDescription = "Close search" },
            ) {
                BrandMark(vector = PhoneIcons.Close, size = 17.dp, tint = palette.tertiary)
            }
        }
    }
}

@Composable
internal fun SidebarFooter(
    surface: Color,
    totalAsksCount: Int,
    canNewChat: Boolean,
    onNewChat: () -> Unit,
    onOpenAsks: () -> Unit,
    onOpenSettings: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Column(modifier = Modifier.fillMaxWidth().background(surface).navigationBarsPadding()) {
        Hairline()
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(start = 12.dp, end = 8.dp, top = 10.dp, bottom = 6.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.Center,
                modifier =
                    Modifier
                        .weight(1f)
                        .padding(end = 4.dp)
                        .height(48.dp)
                        .alpha(if (canNewChat) 1f else DISABLED_ALPHA)
                        .clip(FOOTER_ACTION_SHAPE)
                        .background(palette.raised)
                        .border(1.dp, palette.borderStrong.copy(alpha = 0.65f), FOOTER_ACTION_SHAPE)
                        .clickable(enabled = canNewChat, role = Role.Button, onClick = onNewChat),
            ) {
                BrandMark(vector = PhoneIcons.Plus, size = 18.dp, tint = palette.accent)
                Spacer(Modifier.width(8.dp))
                Text(
                    text = "New chat",
                    style = SikemuxTheme.typography.ui(15f, FontWeight.SemiBold).copy(letterSpacing = (-0.15).sp),
                    color = palette.ink,
                )
            }

            SidebarFooterBell(
                surface = surface,
                totalAsksCount = totalAsksCount,
                onClick = onOpenAsks,
            )

            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(48.dp)
                        .clip(FOOTER_ACTION_SHAPE)
                        .clickable(role = Role.Button, onClick = onOpenSettings)
                        .semantics { contentDescription = "Settings" },
            ) {
                BrandMark(vector = PhoneIcons.Settings, size = 20.dp, tint = palette.secondary)
            }
        }
    }
}

@Composable
private fun SidebarFooterBell(
    surface: Color,
    totalAsksCount: Int,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(48.dp)
                .clip(FOOTER_ACTION_SHAPE)
                .clickable(role = Role.Button, onClick = onClick)
                .semantics {
                    contentDescription =
                        if (totalAsksCount > 0) "Asks, $totalAsksCount waiting" else "Asks"
                },
    ) {
        BrandMark(
            vector = PhoneIcons.Bell,
            size = 20.dp,
            tint = if (totalAsksCount > 0) palette.warn else palette.secondary,
        )
        if (totalAsksCount > 0) {
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .align(Alignment.TopEnd)
                        .offset(x = (-4).dp, y = 5.dp)
                        .defaultMinSize(minWidth = 17.dp, minHeight = 17.dp)
                        .clip(CircleShape)
                        .background(palette.warn)
                        .border(2.5.dp, surface, CircleShape)
                        .padding(horizontal = 4.5.dp),
            ) {
                Text(
                    text = if (totalAsksCount > MAX_BADGE_COUNT) "99+" else totalAsksCount.toString(),
                    style =
                        SikemuxTheme.typography.ui(10.5f, FontWeight.SemiBold)
                            .copy(fontFeatureSettings = "tnum"),
                    color = palette.ground,
                )
            }
        }
    }
}

internal fun shouldOpenAfterDrag(
    velocityPx: Float,
    progress: Float,
): Boolean =
    when {
        velocityPx > DRAWER_FLING_VELOCITY_PX -> true
        velocityPx < -DRAWER_FLING_VELOCITY_PX -> false
        else -> progress > DRAWER_SNAP_THRESHOLD
    }

internal fun Modifier.sidebarEdgeDrag(
    enabled: Boolean,
    edgeHitPx: Float,
    drawerWidthPx: Float,
    onDragDelta: (Float) -> Unit,
    onDragEnd: (Float) -> Unit,
): Modifier =
    if (!enabled) {
        this
    } else {
        pointerInput(edgeHitPx, drawerWidthPx) {
            awaitEachGesture {
                val down = awaitFirstDown(requireUnconsumed = false)
                if (down.position.x > edgeHitPx) return@awaitEachGesture
                var lastVelocity = 0f
                var opened = false
                val drag =
                    awaitHorizontalTouchSlopOrCancellation(down.id) { change, over ->
                        if (over > 0f) {
                            opened = true
                            change.consume()
                            lastVelocity = over * VELOCITY_SCALE
                            onDragDelta(over)
                        }
                    }
                if (drag != null && opened) {
                    horizontalDrag(drag.id) { change ->
                        val delta = change.positionChange().x
                        change.consume()
                        lastVelocity = delta * VELOCITY_SCALE
                        onDragDelta(delta)
                    }
                    onDragEnd(lastVelocity)
                }
            }
        }
    }

@Composable
internal fun SidebarScrim(
    progress: Float,
    onDismiss: () -> Unit,
    onDragDelta: (Float) -> Unit,
    onDragEnd: (Float) -> Unit,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier =
            modifier
                .fillMaxSize()
                .background(Color.Black.copy(alpha = DRAWER_SCRIM_ALPHA * progress))
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = onDismiss,
                )
                .draggable(
                    orientation = Orientation.Horizontal,
                    state = rememberDraggableState(onDragDelta),
                    onDragStopped = { velocity -> onDragEnd(velocity) },
                ),
    )
}

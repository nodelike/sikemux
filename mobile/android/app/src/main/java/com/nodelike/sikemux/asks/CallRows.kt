package com.nodelike.sikemux.asks

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

private val CARD_SHAPE = RoundedCornerShape(SikemuxRadius.card)
private val ROW_MIN_HEIGHT = 40.dp

@Composable
fun CallRows(
    calls: List<PersonCall>,
    onOpen: (PersonCall) -> Unit,
    modifier: Modifier = Modifier,
    faceOf: (String) -> AgentFace? = { null },
) {
    if (calls.isEmpty()) return
    val palette = SikemuxTheme.palette
    val ordered = remember(calls) { calls.sortedByDescending { it.raisedAt } }
    var expanded by remember { mutableStateOf(false) }

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(CARD_SHAPE)
                .background(palette.raised)
                .border(1.dp, palette.border, CARD_SHAPE),
    ) {
        if (ordered.size == 1) {
            CallRowItem(
                call = ordered.first(),
                lead = {
                    Box(contentAlignment = Alignment.Center, modifier = Modifier.size(14.dp)) {
                        BrandMark(PhoneIcons.Bell, size = 13.dp, tint = palette.warn)
                    }
                },
                onClick = {
                    Haptics.tabSwitch()
                    onOpen(ordered.first())
                },
            )
        } else {
            val newest = ordered.first()
            CallFoldHeader(
                count = ordered.size,
                newest = newest,
                expanded = expanded,
                onToggle = {
                    Haptics.tabSwitch()
                    expanded = !expanded
                },
            )
            AnimatedVisibility(
                visible = expanded,
                enter = expandVertically() + fadeIn(),
                exit = shrinkVertically() + fadeOut(),
            ) {
                Column(modifier = Modifier.fillMaxWidth()) {
                    ordered.forEach { call ->
                        Hairline(color = palette.border)
                        CallRowItem(
                            call = call,
                            lead = {
                                Box(contentAlignment = Alignment.Center, modifier = Modifier.size(14.dp)) {
                                    AskerMark(
                                        asker = call.asker,
                                        face = faceOf(call.asker.agentId),
                                        asking = true,
                                        size = 14.dp,
                                    )
                                }
                            },
                            onClick = {
                                Haptics.tabSwitch()
                                onOpen(call)
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun CallFoldHeader(
    count: Int,
    newest: PersonCall,
    expanded: Boolean,
    onToggle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = ROW_MIN_HEIGHT)
                .clickable(role = Role.Button, onClick = onToggle)
                .padding(
                    start = SikemuxSpace.s3,
                    end = SikemuxSpace.s2h,
                    top = SikemuxSpace.s2,
                    bottom = SikemuxSpace.s2,
                ),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(14.dp)) {
            BrandMark(PhoneIcons.Bell, size = 13.dp, tint = palette.warn)
        }
        if (expanded) {
            Text(
                text = CallWords.waiting(count),
                style = typography.ui(13.5f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
            )
            Spacer(modifier = Modifier.weight(1f))
        } else {
            val summary =
                buildAnnotatedString {
                    withStyle(SpanStyle(color = palette.ink, fontWeight = FontWeight.Medium)) {
                        append(CallWords.waiting(count))
                    }
                    withStyle(SpanStyle(color = palette.inkFaint)) { append(" · ") }
                    withStyle(SpanStyle(color = palette.secondary)) {
                        append(CallWords.newest(CallWords.title(newest)))
                    }
                }
            Text(
                text = summary,
                style = typography.ui(13.5f),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = formatAgeShort(newest.raisedAt),
                style = typography.ui(12f).copy(fontFeatureSettings = "tnum"),
                color = palette.tertiary,
                maxLines = 1,
            )
        }
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 10.dp,
            tint = palette.tertiary,
            modifier = Modifier.rotate(if (expanded) -90f else 90f),
        )
    }
}

@Composable
private fun CallRowItem(
    call: PersonCall,
    lead: @Composable () -> Unit,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = ROW_MIN_HEIGHT)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(
                    start = SikemuxSpace.s3,
                    end = SikemuxSpace.s2h,
                    top = SikemuxSpace.s2,
                    bottom = SikemuxSpace.s2,
                ),
    ) {
        lead()
        Text(
            text = CallWords.title(call),
            style = typography.ui(13.5f),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        call.work?.let { WorkCallTag(call = call, brief = true) }
        call.proof?.let { ProofBadgeChip(it) }
        Text(
            text = formatAgeShort(call.raisedAt),
            style = typography.ui(12f).copy(fontFeatureSettings = "tnum"),
            color = palette.tertiary,
            maxLines = 1,
        )
        BrandMark(vector = PhoneIcons.Chevron, size = 10.dp, tint = palette.tertiary)
    }
}

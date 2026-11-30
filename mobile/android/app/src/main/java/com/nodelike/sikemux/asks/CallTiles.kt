package com.nodelike.sikemux.asks

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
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
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CallLink
import com.nodelike.sikemux.core.CallOption
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMark
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
fun CallOptionTile(
    core: String,
    option: CallOption,
    chosen: Boolean,
    picked: Boolean,
    multi: Boolean,
    enabled: Boolean,
    onChoose: () -> Unit,
    hostFiles: HostFiles? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.row)
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.Top,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(if (chosen) palette.selected else palette.overlay)
                .border(1.dp, if (chosen) palette.borderSelected else palette.border, shape)
                .clickable(enabled = enabled, role = if (multi) Role.Checkbox else Role.RadioButton, onClick = onChoose)
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s3),
    ) {
        CallChoiceMark(chosen = chosen, multi = multi, modifier = Modifier.padding(top = 2.dp))
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1)) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = option.label,
                    style = typography.ui(15.5f, FontWeight.Medium),
                    color = palette.ink,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (picked) PickTag()
            }
            option.detail?.takeIf { it.isNotBlank() }?.let {
                Text(text = markdownLine(it, palette.secondary), style = typography.ui(13.5f), color = palette.tertiary)
            }
            option.picture?.takeIf { it.isNotBlank() }?.let { path ->
                CallHostPicture(core = core, path = path, description = option.label, hostFiles = hostFiles)
            }
        }
    }
}

@Composable
fun CallHostPicture(
    core: String,
    path: String,
    description: String,
    hostFiles: HostFiles?,
    modifier: Modifier = Modifier,
) {
    var image by remember(core, path) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(core, path, hostFiles) {
        image = hostFiles?.readImage(core, path, maxDimensionPx = 1_200)
    }
    val loaded = image ?: return
    Image(
        bitmap = loaded,
        contentDescription = description,
        contentScale = ContentScale.Fit,
        modifier =
            modifier
                .fillMaxWidth()
                .heightIn(max = 220.dp)
                .clip(RoundedCornerShape(SikemuxRadius.control))
                .background(SikemuxTheme.palette.sunken),
    )
}

@Composable
private fun PickTag() {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .clip(RoundedCornerShape(SikemuxRadius.chip))
                .background(palette.accentSoft)
                .padding(horizontal = SikemuxSpace.s1h, vertical = SikemuxSpace.s0),
    ) {
        SikemuxMark(size = 10.dp, tint = palette.accent)
        Text(text = CallWords.PICK, style = SikemuxTheme.typography.chip, color = palette.accent)
    }
}

@Composable
fun CallChoiceMark(
    chosen: Boolean,
    multi: Boolean,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val shape = if (multi) RoundedCornerShape(5.dp) else CircleShape
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(18.dp)
                .clip(shape)
                .background(if (chosen) palette.accent else Color.Transparent)
                .border(1.5.dp, if (chosen) palette.accent else palette.borderStrong, shape),
    ) {
        if (chosen && multi) {
            Icon(PhoneIcons.Check, contentDescription = null, tint = palette.ground, modifier = Modifier.size(12.dp))
        } else if (chosen) {
            Box(modifier = Modifier.size(7.dp).clip(CircleShape).background(palette.ground))
        }
    }
}

@Composable
fun CallLinkTile(
    link: CallLink,
    onOpen: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.row)
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .clickable(role = Role.Button, onClick = onOpen)
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s3),
    ) {
        Icon(PhoneIcons.External, contentDescription = null, tint = palette.accent, modifier = Modifier.size(18.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(text = link.label, style = typography.ui(15f, FontWeight.Medium), color = palette.ink, maxLines = 1)
            Text(
                text = link.url,
                style = typography.ui(12.5f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

fun markdownLine(
    raw: String,
    strong: Color,
): AnnotatedString {
    val listed = LIST_MARK.find(raw)
    val text = if (listed != null) "• " + raw.substring(listed.range.last + 1) else raw
    return buildAnnotatedString {
        var at = 0
        for (match in BOLD.findAll(text)) {
            append(text.substring(at, match.range.first))
            withStyle(SpanStyle(fontWeight = FontWeight.SemiBold, color = strong)) { append(match.groupValues[1]) }
            at = match.range.last + 1
        }
        append(text.substring(at))
    }
}

private val LIST_MARK = Regex("^\\s*[-*]\\s+")
private val BOLD = Regex("\\*\\*(.+?)\\*\\*")

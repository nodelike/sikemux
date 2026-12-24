package com.nodelike.sikemux.auth

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.LogoTile
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.SikemuxTile

/** A logo over the title of a whole screen. */
@Composable
internal fun FormHeading(
    title: String,
    detail: String? = null,
    logo: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.fillMaxWidth()) {
        logo()
        Text(
            title,
            style = SikemuxTheme.typography.ui(22f, FontWeight.SemiBold).copy(letterSpacing = (-0.7).sp),
            color = palette.ink,
            textAlign = TextAlign.Center,
            modifier = Modifier.padding(top = 18.dp).semantics { heading() },
        )
        detail?.let {
            Text(
                it,
                style = SikemuxTheme.typography.body,
                color = palette.secondary,
                textAlign = TextAlign.Center,
                modifier = Modifier.padding(top = SikemuxSpace.s2),
            )
        }
    }
}

/** A logo beside the title of a sheet. */
@Composable
fun SheetHeading(
    title: String,
    detail: String?,
    mono: Boolean = false,
    logo: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3h),
        modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1),
    ) {
        logo()
        Column(Modifier.weight(1f)) {
            Text(
                title,
                style = typography.ui(18f, FontWeight.SemiBold),
                color = palette.ink,
                modifier = Modifier.semantics { heading() },
            )
            detail?.let {
                Text(
                    it,
                    style = if (mono) typography.mono(12f) else typography.ui(14f),
                    color = if (mono) palette.tertiary else palette.secondary,
                    maxLines = if (mono) 1 else Int.MAX_VALUE,
                    overflow = if (mono) TextOverflow.MiddleEllipsis else TextOverflow.Clip,
                    modifier = Modifier.padding(top = SikemuxSpace.s0),
                )
            }
        }
    }
}

/** An icon where a logo would be, for a sheet about no server in particular. */
@Composable
internal fun IconTile(icon: ImageVector) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(13.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier.size(48.dp).background(palette.raised, shape).border(1.dp, palette.border, shape),
    ) {
        Icon(icon, contentDescription = null, tint = palette.ink, modifier = Modifier.size(22.dp))
    }
}

@Composable
fun ServerLogo(
    server: ServerSummary,
    size: Dp,
) {
    if (server.isCloud) SikemuxTile(size) else LogoTile(server.displayName, server.iconUrl, size)
}

/** One thing a server says about itself, in its own small card. */
@Composable
internal fun ServerFact(content: @Composable RowScope.() -> Unit) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.row)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 46.dp)
                .background(palette.raised, shape)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = SikemuxSpace.s3h)
                .semantics(mergeDescendants = true) {},
        content = content,
    )
}

/** The address a server answered from, so the person can see it is their company's. */
@Composable
internal fun VerifiedHost(host: String) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    ServerFact {
        Icon(PhoneIcons.Lock, contentDescription = null, tint = palette.live, modifier = Modifier.size(15.dp))
        Text(
            host,
            style = typography.mono(13f),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.MiddleEllipsis,
            modifier = Modifier.weight(1f),
        )
        Icon(PhoneIcons.Check, contentDescription = null, tint = palette.live, modifier = Modifier.size(13.dp))
        Text("Verified", style = typography.ui(13f, FontWeight.Medium), color = palette.live)
    }
}

/** The provider's own logo, or a key for one Sikemux has no logo for. */
@Composable
fun ProviderMark(
    provider: ServerProvider,
    size: Dp,
) {
    provider.mark?.let { BrandMark(it, size = size) }
        ?: Icon(PhoneIcons.Key, contentDescription = null, modifier = Modifier.size(size))
}

@Composable
internal fun NoSignInLine() {
    Text(
        "This server's sign-in isn't set up. Ask your admin.",
        style = SikemuxTheme.typography.ui(14f),
        color = SikemuxTheme.palette.secondary,
        textAlign = TextAlign.Center,
        modifier = Modifier.fillMaxWidth().padding(vertical = SikemuxSpace.s1),
    )
}

/** A line of words to tap, under a form's buttons. */
@Composable
fun WordButton(
    title: String,
    onClick: () -> Unit,
    enabled: Boolean = true,
    end: @Composable () -> Unit = {},
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h, Alignment.CenterHorizontally),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .alpha(if (!enabled || pressed) 0.6f else 1f)
                .clickable(
                    interactionSource = interaction,
                    indication = null,
                    enabled = enabled,
                    role = Role.Button,
                    onClick = onClick,
                ),
    ) {
        Text(
            title,
            style = SikemuxTheme.typography.ui(15f, FontWeight.Medium),
            color = SikemuxTheme.palette.secondary,
        )
        end()
    }
}

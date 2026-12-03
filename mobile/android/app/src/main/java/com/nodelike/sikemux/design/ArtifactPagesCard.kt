package com.nodelike.sikemux.design

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@Immutable
data class ArtifactPageItem(
    val id: String,
    val title: String,
    val subtitle: String,
    val preview: ImageBitmap? = null,
)

@Composable
fun ArtifactPagesCard(
    pages: List<ArtifactPageItem>,
    onOpen: ((id: String, title: String) -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    if (pages.isEmpty()) return
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape),
    ) {
        pages.forEachIndexed { idx, page ->
            if (idx > 0) Hairline(color = palette.border)
            ArtifactPageRow(page = page, onOpen = onOpen)
        }
    }
}

@Composable
private fun ArtifactPageRow(
    page: ArtifactPageItem,
    onOpen: ((id: String, title: String) -> Unit)?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val title = page.title.trim().ifEmpty { DEFAULT_ARTIFACT_TITLE }
    val clickModifier =
        if (onOpen != null) {
            Modifier.clickable(role = Role.Button) { onOpen(page.id, title) }
        } else {
            Modifier
        }

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .then(clickModifier)
                .semantics(mergeDescendants = true) {
                    contentDescription = "Artifact $title, ${page.subtitle}"
                }
                .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s2),
    ) {
        ArtifactThumbnail(preview = page.preview)
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s0)) {
            Text(
                text = title,
                style = typography.ui(14f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = page.subtitle,
                style = typography.ui(12f),
                color = palette.inkFaint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (onOpen != null) {
            BrandMark(vector = PhoneIcons.Chevron, size = 12.dp, tint = palette.rest)
        }
    }
}

@Composable
private fun ArtifactThumbnail(preview: ImageBitmap?) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(THUMB_RADIUS_DP.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(width = THUMB_WIDTH_DP.dp, height = THUMB_HEIGHT_DP.dp)
                .clip(shape)
                .background(palette.sunken)
                .border(1.dp, palette.border, shape),
    ) {
        if (preview != null) {
            Image(
                bitmap = preview,
                contentDescription = null,
                contentScale = ContentScale.Crop,
                alignment = Alignment.TopCenter,
                modifier = Modifier.fillMaxSize(),
            )
        } else {
            BrandMark(vector = PhoneIcons.Presentation, size = 18.dp, tint = palette.inkDim)
        }
    }
}

private const val DEFAULT_ARTIFACT_TITLE = "Artifact"
private const val THUMB_WIDTH_DP = 96
private const val THUMB_HEIGHT_DP = 54
private const val THUMB_RADIUS_DP = 6

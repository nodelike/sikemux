package com.nodelike.sikemux.artifacts

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.PageVersion
import com.nodelike.sikemux.core.PageVersions
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Immutable
internal data class ArtifactVersionStanding(
    val version: Long,
    val total: Long,
    val latestId: String,
    val older: Boolean,
) {
    val showChip: Boolean get() = total > 1L || older

    companion object {
        fun resolve(
            activeId: String,
            item: ArtifactItem,
            history: PageVersions?,
        ): ArtifactVersionStanding {
            val historyEntry = history?.versions?.firstOrNull { it.id == activeId }
            val total = maxOf(item.versions, history?.versions?.size?.toLong() ?: 0L, 1L)
            val latestId =
                history?.latestId?.takeIf { it.isNotBlank() }
                    ?: item.latestId?.takeIf { it.isNotBlank() }
                    ?: activeId
            val rawVersion =
                when {
                    item.version > 0L -> item.version
                    historyEntry != null && historyEntry.version > 0L -> historyEntry.version
                    else -> total
                }
            val version = rawVersion.coerceAtLeast(1L)
            val older = total > 1L && ((latestId.isNotBlank() && latestId != activeId) || version < total)
            return ArtifactVersionStanding(version = version, total = total, latestId = latestId, older = older)
        }
    }
}

@Composable
internal fun ArtifactVersionChip(
    standing: ArtifactVersionStanding,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(7.dp)
    val ink = if (standing.older) palette.warn else palette.secondary
    val fill = if (standing.older) palette.warn.copy(alpha = WARN_FILL_ALPHA) else palette.raised
    val stroke = if (standing.older) palette.warn.copy(alpha = WARN_STROKE_ALPHA) else palette.border
    val description = ArtifactWords.versionLabel(standing.version, standing.total)

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(3.dp),
        modifier =
            modifier
                .clip(shape)
                .background(fill)
                .border(1.dp, stroke, shape)
                .semantics { contentDescription = description }
                .clickable(role = Role.Button) {
                    Haptics.tabSwitch()
                    onClick()
                }.padding(horizontal = 7.dp, vertical = 4.dp),
    ) {
        Text(
            text = "v${standing.version}",
            style = SikemuxTheme.typography.ui(11.5f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
            color = ink,
            maxLines = 1,
        )
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 10.dp,
            tint = ink,
            modifier = Modifier.rotate(CHEVRON_DOWN_DEGREES),
        )
    }
}

@Composable
internal fun ArtifactOlderVersionBar(
    standing: ArtifactVersionStanding,
    onReturnToLatest: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    Column(modifier = modifier.fillMaxWidth()) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .background(palette.warn.copy(alpha = BANNER_FILL_ALPHA))
                    .padding(horizontal = 14.dp, vertical = 6.dp),
        ) {
            BrandMark(vector = PhoneIcons.History, size = 14.dp, tint = palette.warn)
            Text(
                text = ArtifactWords.viewingVersion(standing.version, standing.total),
                style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
                color = palette.warn,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = ArtifactWords.RETURN_TO_LATEST,
                style = SikemuxTheme.typography.ui(12.5f, FontWeight.SemiBold),
                color = palette.accent,
                modifier =
                    Modifier
                        .clip(RoundedCornerShape(SikemuxRadius.chip))
                        .clickable(role = Role.Button) {
                            Haptics.tabSwitch()
                            onReturnToLatest()
                        }.padding(horizontal = 6.dp, vertical = 4.dp),
            )
        }
        Hairline(color = palette.warn.copy(alpha = BANNER_BORDER_ALPHA))
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ArtifactVersionsSheet(
    title: String,
    activeId: String,
    history: PageVersions?,
    loading: Boolean,
    problem: String?,
    onRetry: () -> Unit,
    onPick: (PageVersion) -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val nowMs = remember(history) { System.currentTimeMillis() }

    SikemuxSheet(onDismissRequest = onDismiss) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            modifier = Modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2),
        ) {
            VersionsSheetHeader(title)
            when {
                loading && history == null ->
                    ShimmerText(
                        text = ArtifactWords.LOADING_VERSIONS,
                        style = typography.ui(13.5f),
                        modifier = Modifier.padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s3),
                    )
                problem != null && history == null ->
                    VersionsErrorBlock(problem = problem, onRetry = onRetry)
                history != null && history.versions.isNotEmpty() -> {
                    val latestId = history.latestId
                    LazyColumn(
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth().heightIn(max = SHEET_LIST_MAX_DP.dp),
                    ) {
                        items(history.versions, key = { it.id }) { entry ->
                            VersionRow(
                                entry = entry,
                                selected = entry.id == activeId,
                                isLatest = entry.isLatest == true || entry.id == latestId,
                                nowMs = nowMs,
                                onPick = { onPick(entry) },
                            )
                        }
                    }
                }
                else ->
                    Text(
                        text = ArtifactWords.NO_OTHER_VERSIONS,
                        style = typography.ui(13.5f),
                        color = palette.tertiary,
                        modifier = Modifier.padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s2),
                    )
            }
        }
    }
}

@Composable
private fun VersionsSheetHeader(title: String) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s1),
    ) {
        BrandMark(vector = PhoneIcons.History, size = 17.dp, tint = palette.secondary)
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = ArtifactWords.VERSIONS,
                style = typography.ui(17f, FontWeight.SemiBold),
                color = palette.ink,
            )
            Text(
                text = title,
                style = typography.ui(12.5f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun VersionsErrorBlock(
    problem: String,
    onRetry: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s2),
    ) {
        Text(text = problem, style = SikemuxTheme.typography.meta, color = palette.danger)
        ActionButton(
            title = ArtifactWords.TRY_AGAIN,
            onClick = {
                Haptics.tabSwitch()
                onRetry()
            },
            kind = ButtonKind.Neutral,
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

@Composable
private fun VersionRow(
    entry: PageVersion,
    selected: Boolean,
    isLatest: Boolean,
    nowMs: Long,
    onPick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.control)
    val age = if (entry.createdAt > 0L) ArtifactWords.agoShort(entry.createdAt, nowMs) else null
    val agent = entry.agent?.takeIf { it.isNotBlank() }?.let { "@$it" }
    val meta = listOfNotNull(age, agent).joinToString(" · ")

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(if (selected) palette.raised else Color.Transparent)
                .border(1.dp, if (selected) palette.border else Color.Transparent, shape)
                .clickable(role = Role.Button) {
                    Haptics.tabSwitch()
                    onPick()
                }.padding(horizontal = SikemuxSpace.s3, vertical = 10.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.weight(1f)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = "v${entry.version}",
                    style = typography.ui(14.5f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
                    color = palette.ink,
                )
                if (isLatest) {
                    Text(
                        text = ArtifactWords.LATEST,
                        style = typography.ui(11f, FontWeight.Medium),
                        color = palette.accent,
                        modifier =
                            Modifier
                                .clip(CircleShape)
                                .background(palette.accent.copy(alpha = LATEST_BADGE_ALPHA))
                                .padding(horizontal = 6.dp, vertical = 1.5.dp),
                    )
                }
            }
            if (meta.isNotEmpty()) {
                Text(
                    text = meta,
                    style = typography.ui(12f),
                    color = palette.tertiary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (selected) {
            BrandMark(vector = PhoneIcons.Check, size = 15.dp, tint = palette.accent, modifier = Modifier.size(15.dp))
        }
    }
}

private const val WARN_FILL_ALPHA = 0.14f
private const val WARN_STROKE_ALPHA = 0.32f
private const val BANNER_FILL_ALPHA = 0.10f
private const val BANNER_BORDER_ALPHA = 0.24f
private const val LATEST_BADGE_ALPHA = 0.14f
private const val CHEVRON_DOWN_DEGREES = 90f
private const val SHEET_LIST_MAX_DP = 340

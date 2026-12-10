package com.nodelike.sikemux.home

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.LocalOrgLogos
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.SharedOrg
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

private const val ORG_HUE_HASH_MULTIPLIER = 31
private const val FULL_HUE_DEGREES = 360
private const val ORG_BG_SATURATION = 0.5f
private const val ORG_BG_LIGHTNESS = 0.5f
private const val ORG_BG_ALPHA = 0.2f
private const val ORG_TEXT_SATURATION = 0.6f
private const val ORG_TEXT_LIGHTNESS = 0.68f
private val ORG_MARK_RADIUS = 4.dp

@Immutable
data class SidebarArtifactRef(
    val core: String,
    val id: String,
    val project: String? = null,
)

@Immutable
sealed interface ProjectSidebarStanding {
    @Immutable
    data class NeedsYou(val count: Int) : ProjectSidebarStanding

    @Immutable
    data object Working : ProjectSidebarStanding

    @Immutable
    data object Done : ProjectSidebarStanding

    @Immutable
    data object Quiet : ProjectSidebarStanding
}

@Immutable
data class SidebarProject(
    val key: String,
    val name: String,
    val shared: SharedOrg? = null,
    val agentCount: Int = 0,
    val asksCount: Int = 0,
    val artifactsCount: Int = 0,
    val crew: List<String> = emptyList(),
    val standing: ProjectSidebarStanding = ProjectSidebarStanding.Quiet,
    val pathsByCore: Map<String, Set<String>> = emptyMap(),
    val projectIdsByCore: Map<String, Set<String>> = emptyMap(),
    val primaryProject: ProjectInfo? = null,
) {
    val allPaths: Set<String>
        get() = pathsByCore.values.flatten().toSet()
}

@Immutable
enum class SidebarHostDot(val sortOrder: Int) {
    Online(0),
    Connecting(1),
    Offline(2),
}

@Immutable
data class SidebarHost(
    val core: String,
    val name: String,
    val hostKind: HostKind,
    val dotState: SidebarHostDot,
    val agentCount: Int,
    val selected: Boolean,
) {
    val metaText: String
        get() =
            when (dotState) {
                SidebarHostDot.Online ->
                    when {
                        agentCount <= 0 -> "Online"
                        agentCount == 1 -> "1 agent"
                        else -> "$agentCount agents"
                    }
                SidebarHostDot.Connecting -> "Connecting…"
                SidebarHostDot.Offline -> "Offline"
            }
}

@Immutable
data class SidebarSearchAgent(
    val core: String,
    val agentId: String,
    val title: String,
    val name: String,
    val provider: String,
    val chief: Boolean,
    val projectName: String?,
    val turn: TurnState?,
    val group: AgentGroup,
) {
    val key: String
        get() = "$core:$agentId"
}

@Immutable
data class SidebarSearchRecent(
    val core: String,
    val hostName: String,
    val fullAccess: Boolean,
    val chatId: String,
    val title: String,
    val provider: String,
    val projectName: String?,
    val activeAt: Long,
) {
    val key: String
        get() = "$core:$chatId"
}

@Immutable
data class HomeSidebarData(
    val allAgentsCount: Int = 0,
    val allAsksCount: Int = 0,
    val allArtifactsCount: Int = 0,
    val totalAsksCount: Int = 0,
    val projects: List<SidebarProject> = emptyList(),
    val selectedProjectKey: String? = null,
    val hosts: List<SidebarHost> = emptyList(),
    val singleHost: Boolean = true,
    val searchAgents: List<SidebarSearchAgent> = emptyList(),
    val searchRecents: List<SidebarSearchRecent> = emptyList(),
)

@Composable
fun ProjectGlyph(
    shared: SharedOrg?,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val sharedName = shared?.name?.takeIf { it.isNotBlank() }
    if (shared != null && sharedName != null) {
        val hue = remember(shared.org) { orgHueDegrees(shared.org) }
        val background = remember(hue) { Color.hsl(hue, ORG_BG_SATURATION, ORG_BG_LIGHTNESS, ORG_BG_ALPHA) }
        val foreground = remember(hue) { Color.hsl(hue, ORG_TEXT_SATURATION, ORG_TEXT_LIGHTNESS, 1f) }
        val letter = remember(sharedName) { sharedName.first().uppercase() }
        val logo = orgLogo(shared.logo)
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                modifier
                    .size(size)
                    .clip(RoundedCornerShape(ORG_MARK_RADIUS))
                    .background(if (logo == null) background else Color.Transparent),
        ) {
            if (logo != null) {
                Image(
                    bitmap = logo,
                    contentDescription = sharedName,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize(),
                )
            } else {
                Text(
                    text = letter,
                    style = SikemuxTheme.typography.ui(size.value * 0.56f, FontWeight.SemiBold),
                    color = foreground,
                    lineHeight = (size.value * 0.65f).sp,
                )
            }
        }
    } else {
        BrandMark(vector = PhoneIcons.Folder, size = size, tint = palette.live, modifier = modifier)
    }
}

@Composable
private fun orgLogo(logo: String?): ImageBitmap? {
    val logos = LocalOrgLogos.current ?: return null
    if (logo.isNullOrBlank()) return null
    LaunchedEffect(logo) { logos.want(logo) }
    val loaded by logos.logos.collectAsState()
    return loaded[logo]
}

private fun orgHueDegrees(orgId: String): Float {
    var hash = 0u
    orgId.codePoints().forEach { codePoint ->
        hash = hash * ORG_HUE_HASH_MULTIPLIER.toUInt() + codePoint.toUInt()
    }
    return (hash % FULL_HUE_DEGREES.toUInt()).toFloat()
}

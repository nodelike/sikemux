package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ToolAction
import com.nodelike.sikemux.core.ToolCall
import com.nodelike.sikemux.core.ToolRow
import com.nodelike.sikemux.core.ToolStatus
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay

private val toolIconNames =
    mapOf(
        "activity" to "IconActivity", "agent" to "IconAgent", "agents" to "IconAgents", "aws" to "IconAws",
        "bell" to "IconBell", "bitbucket" to "IconBitbucket", "board" to "IconBoard", "bolt" to "IconBolt",
        "book" to "IconBook", "briefcase" to "IconBriefcase",
        "camera" to "IconCamera", "check" to "IconCheck", "click" to "IconClick", "clock" to "IconClock",
        "close" to "IconClose", "code" to "IconCode", "command" to "IconCommand", "commit" to "IconCommit",
        "cube" to "IconCube", "dashboard" to "IconDashboard", "download" to "IconDownload", "eye" to "IconEye",
        "file" to "IconFile", "file-plus" to "IconFilePlus", "flask" to "IconFlask", "folder" to "IconFolder",
        "forgejo" to "IconForgejo", "git" to "IconGit", "gitea" to "IconGitea", "github" to "IconGithub",
        "gitlab" to "IconGitlab", "globe" to "IconGlobe", "highlighter" to "IconHighlighter",
        "home-button" to "IconHomeButton", "hourglass" to "IconHourglass", "image" to "IconImage",
        "issue" to "IconIssue", "jira" to "IconJira", "keyboard" to "IconKeyboard", "linear" to "IconLinear",
        "link" to "IconLink", "log-lines" to "IconLogLines", "logo" to "Logo", "message" to "IconMessage",
        "mouse" to "IconMouse", "move" to "IconMove", "network" to "IconNetwork", "panel" to "IconPanel",
        "pencil" to "IconPencil", "phone" to "IconPhone", "pinch" to "IconPinch", "plug" to "IconPlug",
        "pointer" to "IconPointer", "presentation" to "IconPresentation", "pull-request" to "IconPullRequest",
        "push" to "IconPush", "puzzle" to "IconPuzzle",
        "record" to "IconRecord", "refresh" to "IconRefresh", "resize" to "IconResize", "rocket" to "IconRocket",
        "rotate" to "IconRotate", "run" to "IconRun", "rundeck" to "IconRundeck", "search" to "IconSearch",
        "server" to "IconServer", "share" to "IconShare", "slack" to "IconSlack",
        "square-plus" to "IconSquarePlus", "status" to "IconStatus", "steps" to "IconSteps", "stop" to "IconStop",
        "swipe" to "IconSwipe", "tabs" to "IconTabs", "tap" to "IconTap", "terminal" to "IconTerminal",
        "text" to "IconText", "timer" to "IconTimer", "touch-path" to "IconTouchPath", "trash" to "IconTrash",
        "unlink" to "IconUnlink", "upload" to "IconUpload", "user" to "IconUser", "vercel" to "IconVercel",
        "warning" to "IconWarning", "waterfall" to "IconWaterfall", "window" to "IconWindow",
        "workflow" to "IconWorkflow", "wrench" to "IconWrench",
    )

private val actionIcons =
    mapOf(
        ToolAction.MCP to "plug",
        ToolAction.READ to "file",
        ToolAction.SEARCH to "search",
        ToolAction.EDIT to "pencil",
        ToolAction.MOVE to "move",
        ToolAction.DELETE to "trash",
        ToolAction.EXECUTE to "command",
        ToolAction.FETCH to "globe",
    )

private val pluginMarks =
    mapOf(
        "sikemux.aws" to "IconAws",
        "sikemux.rundeck" to "IconRundeck",
    )

internal fun toolVisual(
    tool: ToolCall,
    palette: SikemuxPalette,
): Pair<ImageVector, Color> {
    val failed = tool.status == ToolStatus.FAILED
    val name = if (failed) "warning" else tool.row.icon ?: actionIcons[tool.row.action] ?: "agent"
    val pluginIcon = if (failed) null else tool.row.plugin?.let { pluginMarks[it] }
    val icon = PhoneIcons.named(pluginIcon ?: toolIconNames[name] ?: "IconAgent") ?: PhoneIcons.Agent
    if (failed) return icon to palette.danger
    val tint =
        when (tool.row.action) {
            ToolAction.READ, ToolAction.SEARCH, ToolAction.FETCH -> palette.toolRead
            ToolAction.EDIT, ToolAction.MOVE -> palette.toolEdit
            ToolAction.DELETE -> palette.toolDelete
            ToolAction.EXECUTE -> palette.toolRun
            ToolAction.MCP -> palette.toolMcp
            else -> palette.inkDim
        }
    return icon to tint
}

@Composable
fun LiveElapsedSeconds(
    sinceMs: Long,
    spentMs: Double = 0.0,
    color: Color = SikemuxTheme.palette.inkDim,
    modifier: Modifier = Modifier,
) {
    var nowMs by remember(sinceMs) { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(sinceMs) {
        while (true) {
            delay(1_000L)
            nowMs = System.currentTimeMillis()
        }
    }
    val secs = ((spentMs + maxOf(0L, nowMs - sinceMs)) / 1_000.0).toInt().coerceAtLeast(0)
    Text(
        text = ChatWords.elapsed(secs),
        style = SikemuxTheme.typography.mono(11f),
        color = color,
        maxLines = 1,
        modifier = modifier,
    )
}

@Composable
fun AgentPillsRow(
    row: ToolRow,
    agents: List<String>,
    provider: String,
    crew: TranscriptCrew,
    onOpenAgent: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val names = remember(row.target) { row.target.split(", ").map { it.trimStart('@') } }
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier,
    ) {
        agents.forEachIndexed { idx, id ->
            val known = crew.agent(id)
            val bare = names.getOrNull(idx).orEmpty().ifEmpty { known?.written?.trimStart('@') ?: "agent" }
            val handle = known?.written ?: ChatWords.formatHandle(bare)
            val isChief = known?.chief == true || bare == "Chief"
            val agentProvider = known?.provider?.ifEmpty { provider } ?: provider
            AgentInlinePill(
                agentName = handle,
                onClick = {
                    Haptics.tabSwitch()
                    onOpenAgent(id)
                },
                mark = {
                    AgentMarkIcon(
                        provider = agentProvider,
                        chief = isChief,
                        sizeDp = 12f,
                        face = known?.face,
                    )
                },
            )
        }
    }
}

private val TOOL_SPINE_STROKE = 1.dp
private val TOOL_BRANCH_LENGTH = 10.dp
private val TOOL_CORNER_RADIUS = 4.dp

internal fun Modifier.toolRowSpine(
    last: Boolean,
    spineColor: Color,
    tickColor: Color,
): Modifier =
    drawWithCache {
        val strokePx = TOOL_SPINE_STROKE.toPx()
        val x = strokePx / 2f
        val midY = size.height / 2f
        val branchPx = TOOL_BRANCH_LENGTH.toPx()
        val stroke = Stroke(width = strokePx)
        val cornerPath =
            if (last && size.height > 0f) {
                val radius = minOf(TOOL_CORNER_RADIUS.toPx(), branchPx - x, midY)
                Path().apply {
                    moveTo(x, 0f)
                    lineTo(x, midY - radius)
                    if (radius > 0f) {
                        arcTo(
                            rect = Rect(x, midY - radius * 2f, x + radius * 2f, midY),
                            startAngleDegrees = 180f,
                            sweepAngleDegrees = -90f,
                            forceMoveTo = false,
                        )
                    }
                    lineTo(branchPx, midY)
                }
            } else {
                null
            }
        onDrawBehind {
            if (size.height <= 0f) return@onDrawBehind
            if (cornerPath != null) {
                drawPath(path = cornerPath, color = spineColor, style = stroke)
            } else {
                drawLine(
                    color = spineColor,
                    start = Offset(x, 0f),
                    end = Offset(x, size.height),
                    strokeWidth = strokePx,
                )
                drawLine(
                    color = tickColor,
                    start = Offset(strokePx, midY),
                    end = Offset(branchPx, midY),
                    strokeWidth = strokePx,
                )
            }
        }
    }

internal fun Modifier.toolDetailSpine(spineColor: Color): Modifier =
    drawBehind {
        if (size.height <= 0f) return@drawBehind
        val strokePx = TOOL_SPINE_STROKE.toPx()
        val x = strokePx / 2f
        drawLine(
            color = spineColor,
            start = Offset(x, 0f),
            end = Offset(x, size.height),
            strokeWidth = strokePx,
        )
    }

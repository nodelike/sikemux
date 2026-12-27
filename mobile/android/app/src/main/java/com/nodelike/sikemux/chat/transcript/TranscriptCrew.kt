package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.NamedAgent
import com.nodelike.sikemux.core.SentChipKind
import com.nodelike.sikemux.core.URIS
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.core.WhyKind
import com.nodelike.sikemux.core.WhyOpen
import java.net.URI
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

@Immutable
data class NamedAgentInfo(
    val id: String,
    val written: String,
    val chief: Boolean,
    val provider: String,
    val face: AgentFace? = null,
    val project: String? = null,
)

@Immutable
data class CrewSplit(
    val words: String,
    val agent: NamedAgentInfo? = null,
)

@Immutable
data class TranscriptCrew(
    val named: List<NamedAgentInfo>,
) {
    fun agent(id: String?): NamedAgentInfo? = id?.let { key -> named.firstOrNull { it.id == key } }

    fun writtenBy(writerId: String?): TranscriptCrew {
        val ownProject = agent(writerId)?.project ?: return this
        val ranked =
            named.withIndex().sortedWith(
                compareByDescending<IndexedValue<NamedAgentInfo>> { it.value.written.length }
                    .thenByDescending { it.value.project == ownProject }
                    .thenBy { it.index },
            ).map { it.value }
        return TranscriptCrew(ranked)
    }

    fun naming(agents: List<NamedAgent>): TranscriptCrew {
        if (agents.isEmpty()) return this
        val seen = named.mapTo(HashSet(named.size)) { it.written }
        val extra =
            agents.mapNotNull { agent ->
                val handle = ChatWords.formatHandle(agent.name)
                if (!seen.add(handle)) return@mapNotNull null
                NamedAgentInfo(
                    id = agent.agentId,
                    written = handle,
                    chief = agent.name == "Chief",
                    provider = agent.cli.orEmpty(),
                    face = agent.face,
                    project = null,
                )
            }
        if (extra.isEmpty()) return this
        return TranscriptCrew((named + extra).sortedByDescending { it.written.length })
    }

    fun split(text: String): List<CrewSplit> {
        if ('@' !in text || named.isEmpty()) return listOf(CrewSplit(text))
        val out = ArrayList<CrewSplit>()
        val plain = StringBuilder()
        var pos = 0
        while (pos < text.length) {
            val at = text.indexOf('@', pos)
            if (at < 0) {
                plain.append(text, pos, text.length)
                break
            }
            plain.append(text, pos, at)
            val found = matchAt(text, at)
            if (found != null) {
                if (plain.isNotEmpty()) {
                    out.add(CrewSplit(plain.toString()))
                    plain.setLength(0)
                }
                out.add(CrewSplit(found.written, found))
                pos = at + found.written.length
            } else {
                plain.append('@')
                pos = at + 1
            }
        }
        if (plain.isNotEmpty()) out.add(CrewSplit(plain.toString()))
        return out
    }

    private fun matchAt(
        text: String,
        at: Int,
    ): NamedAgentInfo? =
        named.firstOrNull { agent ->
            if (!text.regionMatches(at, agent.written, 0, agent.written.length)) return@firstOrNull false
            val after = at + agent.written.length
            after >= text.length || !isHandleWordChar(text[after])
        }

    private fun isHandleWordChar(ch: Char): Boolean = ch.isLetterOrDigit() || ch == '_' || ch == '-'

    companion object {
        val Empty = TranscriptCrew(emptyList())

        fun fromView(view: DeviceView?): TranscriptCrew {
            if (view == null) return Empty
            val faceByAgent = view.workspace.agents.orEmpty().associate { it.id to it.face }
            val items =
                view.inbox.agents.mapNotNull { agent ->
                    val rawName = if (agent.chief == true) "Chief" else agent.name
                    if (rawName.isNullOrBlank()) return@mapNotNull null
                    NamedAgentInfo(
                        id = agent.agentId,
                        written = ChatWords.formatHandle(rawName),
                        chief = agent.chief == true,
                        provider = agent.cli,
                        face = agent.face ?: faceByAgent[agent.agentId],
                        project = agent.project,
                    )
                }.sortedByDescending { it.written.length }
            return TranscriptCrew(items)
        }

        fun crumbs(
            agentId: String?,
            projectId: String?,
            view: DeviceView?,
        ): List<NamedAgentInfo> {
            if (view == null || projectId == null) return emptyList()
            val crew = fromView(view)
            val chiefId = view.workspace.projects.firstOrNull { it.id == projectId }?.chief
            if (chiefId == null || chiefId == agentId) return emptyList()
            val head = crew.agent(chiefId) ?: return emptyList()
            val leadId = view.inbox.agents.firstOrNull { it.agentId == agentId }?.lead
            val lead = leadId?.takeIf { it != chiefId }?.let(crew::agent)
            return listOfNotNull(head, lead)
        }
    }
}

object PillWords {
    private const val WOKEN_URI = "sikemux://woken/"

    fun words(
        kind: SentChipKind,
        label: String,
    ): Pair<String, String?> =
        when (kind) {
            SentChipKind.IMAGE -> label.replace("#", "") to null
            SentChipKind.ISSUE, SentChipKind.PULL -> splitTracked(label)
            SentChipKind.AGENT -> ChatWords.formatHandle(label) to null
            else -> stripSign(label) to null
        }

    fun iconName(kind: SentChipKind): String =
        when (kind) {
            SentChipKind.IMAGE -> "IconImage"
            SentChipKind.AGENT -> "IconAgent"
            SentChipKind.COMMAND -> "IconBolt"
            SentChipKind.SKILL -> "IconBook"
            SentChipKind.REPLY -> "IconReply"
            SentChipKind.CHAT -> "IconMessage"
            SentChipKind.ISSUE -> "IconIssue"
            SentChipKind.PULL -> "IconPullRequest"
            SentChipKind.FOLDER -> "IconFolder"
            else -> "IconFile"
        }

    fun agentId(carried: String?): String? {
        if (carried.isNullOrEmpty()) return null
        return when {
            carried.startsWith(URIS.AGENT_URI) -> carried.removePrefix(URIS.AGENT_URI)
            carried.startsWith(WOKEN_URI) -> carried.removePrefix(WOKEN_URI)
            else -> carried
        }
    }

    private fun splitTracked(label: String): Pair<String, String?> {
        val space = label.indexOf(' ')
        if (space < 0) return label to null
        val key = label.substring(0, space)
        val rawTitle = label.substring(space + 1)
        val colon = rawTitle.indexOf(": ")
        if (colon in 1..24 && ' ' !in rawTitle.substring(0, colon)) {
            val rest = rawTitle.substring(colon + 2)
            return key to rest.takeIf { it.isNotEmpty() }
        }
        return key to rawTitle.takeIf { it.isNotEmpty() }
    }

    private fun stripSign(label: String): String =
        if (label.isNotEmpty() && label[0] in "@+/$") label.substring(1) else label
}

@Immutable
data class WhyChipWords(
    val iconName: String,
    val key: String,
    val title: String,
)

object ArtifactLink {
    private val link = Regex("^sikemux://artifact/([0-9a-fA-F]{32})(?:[?#].*)?$")

    // The artifact the link names, without the ask or place that may follow it.
    fun page(href: String): String? = link.find(href)?.groupValues?.get(1)
}

object WhyLink {
    const val PREFIX = "sikemux://why/"

    fun forChat(
        chips: List<WhyChip>,
        hereAgentId: String?,
    ): List<WhyChip> =
        chips.map { chip ->
            val open = chip.open
            if (open is WhyOpen.Chat && open.agent == hereAgentId) {
                chip.copy(open = WhyOpen.Unknown)
            } else {
                chip
            }
        }

    fun words(
        chip: WhyChip,
        nowMs: Long = System.currentTimeMillis(),
    ): WhyChipWords {
        val day = { withTime: Boolean -> chip.at?.let { said(it, withTime, nowMs) }.orEmpty() }
        return when (chip.kind) {
            WhyKind.SAID -> WhyChipWords("IconMessage", "your message", day(true))
            WhyKind.CHANGE ->
                if (chip.landed == true) {
                    WhyChipWords("IconCommit", "the change", "landed ${day(false)}".trim())
                } else {
                    WhyChipWords("IconCommit", "the change", day(false))
                }
            WhyKind.CALL -> WhyChipWords("IconCheck", "your answer", day(false))
            WhyKind.RULE -> WhyChipWords("IconBook", "your rule", "said ${day(false)}".trim())
            WhyKind.DECISION -> WhyChipWords("IconMerge", "decided", day(false))
            WhyKind.UNKNOWN -> WhyChipWords("IconMessage", "source", day(false))
        }
    }

    private val clockFmt = DateTimeFormatter.ofPattern("HH:mm", Locale.US)
    private val weekdayFmt = DateTimeFormatter.ofPattern("EEE")
    private val monthDayFmt = DateTimeFormatter.ofPattern("MMM d")

    private fun said(
        atMs: Long,
        withTime: Boolean,
        nowMs: Long,
    ): String {
        val at = Instant.ofEpochMilli(atMs).atZone(ZoneId.systemDefault())
        val diffDays = ((nowMs - atMs) / 86_400_000L).toInt()
        return when {
            diffDays <= 0 -> if (withTime) at.format(clockFmt) else "today"
            diffDays <= 6 -> if (withTime) "${at.format(weekdayFmt)} ${at.format(clockFmt)}" else at.format(weekdayFmt)
            else -> at.format(monthDayFmt)
        }
    }
}

object HostFileRules {
    private val locationRegex = Regex("""(?::\d+){1,2}$|#L\d+(?:C\d+)?$""")
    private val extRegex = Regex("""\.[A-Za-z0-9]{1,8}$""")
    private val deepPathRegex = Regex("""^~?/[^/\s]+/[^/\s]""")
    private val imageExts =
        setOf("png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "avif", "tif", "tiff", "heic", "heif")

    private val services =
        listOf(
            listOf("github.com") to "IconGithub",
            listOf("bitbucket.org") to "IconBitbucket",
            listOf("atlassian.net") to "IconJira",
            listOf("gitlab.com") to "IconGitlab",
            listOf("codeberg.org") to "IconForgejo",
            listOf("gitea.com") to "IconGitea",
            listOf("linear.app") to "IconLinear",
            listOf("vercel.com", "vercel.app") to "IconVercel",
            listOf("slack.com") to "IconSlack",
            listOf("aws.amazon.com", "amazonaws.com") to "IconAws",
            listOf("grok.com") to "IconGrok",
            listOf("apple.com") to "IconApple",
            listOf("play.google.com") to "IconGoogleplay",
        )

    fun imagePath(raw: String): String? {
        var path = raw.replace(locationRegex, "")
        if (path.startsWith("file://")) {
            path = runCatching { URI(path).path }.getOrNull() ?: return null
        } else if (path.startsWith("/")) {
            path = decodePercentPath(path)
        }
        if (!path.startsWith("/")) return null
        val ext = path.substringAfterLast('.', "").lowercase(Locale.US)
        return if (ext in imageExts) path else null
    }

    private fun decodePercentPath(raw: String): String {
        if ('%' !in raw) return raw
        val bytes = raw.toByteArray(Charsets.UTF_8)
        val out = ByteArray(bytes.size)
        var outLen = 0
        var i = 0
        while (i < bytes.size) {
            if (bytes[i] == '%'.code.toByte() && i + 2 < bytes.size) {
                val hi = hexNibble(bytes[i + 1])
                val lo = hexNibble(bytes[i + 2])
                if (hi >= 0 && lo >= 0) {
                    out[outLen++] = ((hi shl 4) or lo).toByte()
                    i += 3
                    continue
                }
            }
            out[outLen++] = bytes[i++]
        }
        return runCatching {
            Charsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(out, 0, outLen)).toString()
        }.getOrDefault(raw)
    }

    private fun hexNibble(byte: Byte): Int =
        when (val c = byte.toInt() and 0xFF) {
            in '0'.code..'9'.code -> c - '0'.code
            in 'a'.code..'f'.code -> c - 'a'.code + 10
            in 'A'.code..'F'.code -> c - 'A'.code + 10
            else -> -1
        }

    fun fileName(path: String): String {
        val body = path.trim().trimEnd('/')
        val name = body.substringAfterLast('/')
        return if (body.length < path.trim().length) "$name/" else name
    }

    fun namesFile(raw: String): Boolean {
        val body = raw.replace(locationRegex, "")
        if ('/' !in body) return false
        return extRegex.containsMatchIn(body) || deepPathRegex.containsMatchIn(body)
    }

    fun openableUrl(raw: String): String? {
        val uri = runCatching { URI(raw) }.getOrNull() ?: return null
        val scheme = uri.scheme?.lowercase(Locale.US) ?: return null
        if (scheme == "mailto") return raw
        if (scheme != "http" && scheme != "https") return null
        if (uri.host.isNullOrBlank() || uri.userInfo != null) return null
        return raw
    }

    fun serviceMarkIcon(rawUrl: String): String? {
        val uri = runCatching { URI(rawUrl) }.getOrNull() ?: return null
        val scheme = uri.scheme?.lowercase(Locale.US)
        if (scheme != "http" && scheme != "https") return null
        val host = uri.host?.lowercase(Locale.US) ?: return null
        return services.firstOrNull { (domains, _) ->
            domains.any { domain -> host == domain || host.endsWith(".$domain") }
        }?.second
    }

    fun attachmentName(mimeType: String): String {
        val kind = mimeType.substringAfter('/', "").substringBefore('+').filter { it.isLetterOrDigit() }
        return "attachment.${kind.ifEmpty { "png" }}"
    }
}

package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.ClosedAgent
import com.nodelike.sikemux.core.ClosedAgentsParams
import com.nodelike.sikemux.core.CodeHostProjectParams
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.FailureCategory
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.PluginOutcome
import com.nodelike.sikemux.core.ProjectEntriesParams
import com.nodelike.sikemux.core.ProjectEntry
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.SessionMatch
import com.nodelike.sikemux.core.SessionSearchParams
import com.nodelike.sikemux.core.Skill
import com.nodelike.sikemux.core.TrackedContextParams
import com.nodelike.sikemux.core.TrackedKind
import com.nodelike.sikemux.core.URIS
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.WorkspaceAgent
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.PhoneIcons
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import uniffi.sikemux_mobile.ConnectionInterface

@Serializable
private data class TrackedItem(
    val kind: TrackedKind,
    val number: Long,
    val title: String,
    val url: String,
)

private sealed interface Listed {
    data class Items(val items: List<TrackedItem>) : Listed

    data class Failed(val why: String) : Listed
}

private data class Asked(
    val trigger: Trigger,
    val needle: String,
    val cwd: String?,
)

private data class Entries(
    val query: String,
    val list: List<ProjectEntry>?,
    val failed: String?,
)

// What the menu over the composer offers for the word the draft ends with: the host's other agents, closed and
// earlier chats for `@`, skills for `$`, the project's files and folders for `+`, its issues for `#` and pull
// requests for `!`.
@Stable
class MentionSearch(
    private val agentId: String,
    private val draft: ComposerDraft,
    private val scope: CoroutineScope,
    private val connection: () -> ConnectionInterface?,
    private val view: () -> DeviceView?,
) {
    private var closed by mutableStateOf<Pair<String, List<ClosedAgent>>?>(null)
    private var found by mutableStateOf<Pair<String, List<SessionMatch>>?>(null)
    private var entries by mutableStateOf<Entries?>(null)
    private var tracked by mutableStateOf<Pair<String, Listed>?>(null)
    private var skills by mutableStateOf<Pair<List<Skill>, String?>?>(null)
    private var asked: Asked? = null
    private val jobs = mutableMapOf<String, Job>()

    private val own: WorkspaceAgent? get() = view()?.workspace?.agents?.firstOrNull { it.id == agentId }

    private val project: ProjectInfo? get() =
        own?.let { agent ->
            view()?.workspace?.projects?.firstOrNull {
                it.id == agent.project
            }
        }

    // Asks the host for what `typed` names, once for each word typed.
    fun ask(typed: Typed?) {
        val open = connection() ?: return
        if (typed == null) return
        val cwd = project?.path
        val next = Asked(typed.trigger, typed.needle, cwd)
        if (next == asked) return
        asked = next
        if (typed.trigger == Trigger.Skills) {
            if (skills == null) {
                run("skills") {
                    skills =
                        attempt({ emptyList<Skill>() to problemOf(it) }) {
                            open.call(PhoneCall.SkillsOverview).skills to null
                        }
                }
            }
            return
        }
        if (cwd == null) return
        when (typed.trigger) {
            Trigger.Agents -> askAgents(open, cwd, typed.needle)
            Trigger.Files -> askFiles(open, cwd, typed.needle)
            Trigger.Issues, Trigger.Pulls -> askTracked(open, cwd)
            Trigger.Skills -> Unit
        }
    }

    private fun askAgents(
        open: ConnectionInterface,
        cwd: String,
        needle: String,
    ) {
        if (closed?.first != cwd) {
            run("closed") {
                closed = cwd to attempt({ emptyList() }) { open.call(PhoneCall.ClosedAgents, ClosedAgentsParams(cwd)) }
            }
        }
        val query = needle.trim().lowercase()
        if (query.isEmpty()) return
        run("found") {
            delay(SETTLE_MS)
            val params = SessionSearchParams(query, listOf(cwd), EARLIER_SHOWN.toLong(), EARLIER_BUDGET_MS)
            found = query to attempt({ emptyList() }) { open.call(PhoneCall.AgentSessions, params) }
        }
    }

    private fun askFiles(
        open: ConnectionInterface,
        cwd: String,
        needle: String,
    ) {
        run("entries") {
            val params = ProjectEntriesParams(cwd, needle, SHOWN.toLong())
            entries =
                attempt({
                    Entries(needle, null, problemOf(it))
                }) { Entries(needle, open.call(PhoneCall.ProjectEntries, params), null) }
        }
    }

    private fun askTracked(
        open: ConnectionInterface,
        cwd: String,
    ) {
        val host = project?.codeHost?.label ?: return
        if (tracked?.first == cwd) return
        run("tracked") {
            tracked = cwd to
                attempt({
                    Listed.Failed(problemOf(it))
                }) { read(open.call(PhoneCall.CodeHostTracked, CodeHostProjectParams(cwd)), host) }
        }
    }

    private fun run(
        name: String,
        work: suspend () -> Unit,
    ) {
        jobs[name]?.cancel()
        jobs[name] = scope.launch { work() }
    }

    private suspend fun <T> attempt(
        failed: (Exception) -> T,
        work: suspend () -> T,
    ): T =
        try {
            work()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            failed(error)
        }

    private fun read(
        answer: PluginOutcome,
        host: String,
    ): Listed =
        when (answer) {
            is PluginOutcome.Failed ->
                Listed.Failed(
                    if (answer.value.category == FailureCategory.Auth) {
                        "Sign in to $host in the Git pane to pick from its issues"
                    } else {
                        answer.value.message
                    },
                )
            is PluginOutcome.Value ->
                Listed.Items(
                    WireJson.decodeFromJsonElement(ListSerializer(TrackedItem.serializer()), answer.value),
                )
            is PluginOutcome.Unknown -> Listed.Items(emptyList())
        }

    fun rows(typed: Typed): MentionRows {
        val shown = view() ?: return MentionRows(emptyList(), null)
        val write = { written: String, id: String?, label: String?, context: ChatContext? ->
            draft.mention(typed.start, written, id, label, context)
        }
        val wanted = typed.needle.lowercase()
        return when (typed.trigger) {
            Trigger.Skills -> skillRows(skills, wanted, write)
            Trigger.Agents -> agentRows(shown, wanted, write)
            Trigger.Files -> fileRows(write)
            Trigger.Issues, Trigger.Pulls -> trackedRows(typed, write)
        }
    }

    private fun agentRows(
        shown: DeviceView,
        wanted: String,
        write: Write,
    ): MentionRows {
        val agents = shown.workspace.agents.orEmpty()
        val shownById = shown.inbox.agents.associateBy { it.agentId }
        val here = project
        val places = listOfNotNull(here) + shown.workspace.projects.filter { it.id != here?.id }
        val mates =
            places.flatMap { place ->
                agents.filter {
                    it.project == place.id && it.id != agentId && it.name.orEmpty().lowercase().startsWith(wanted)
                }
            }.take(SHOWN).map { agent ->
                val name = agent.name.orEmpty()
                val group =
                    if (agent.project == here?.id) {
                        null
                    } else {
                        shown.workspace.projects.firstOrNull {
                            it.id == agent.project
                        }?.name
                    }
                val inboxAgent = shownById[agent.id]
                MentionRow(
                    Mentions.AGENT + agent.id,
                    "@$name",
                    MentionMark.Agent(agent.provider, face = agent.face, chief = inboxAgent?.chief == true),
                    detail = agent.title,
                    group = group,
                    turn = inboxAgent?.turn,
                ) {
                    write("@$name", Mentions.AGENT + agent.id, null, null)
                }
            }
        val named =
            closed?.takeIf {
                it.first == here?.path
            }?.second.orEmpty().filter { it.name.lowercase().startsWith(wanted) }.take(SHOWN)
        val closedRows =
            named.mapIndexed { index, agent ->
                val id = "${Mentions.EARLIER}${agent.provider}/${agent.sessionId}"
                val group = if (index == 0) "Closed" else null
                MentionRow(
                    id,
                    "@${agent.name}",
                    MentionMark.Agent(agent.provider),
                    detail = agent.title,
                    group = group,
                ) {
                    write("@${agent.name}", id, null, null)
                }
            }
        val rows = mates + closedRows + earlierRows(shown, wanted.trim(), named, write)
        val empty = if (wanted.isEmpty()) "No other agent yet" else "No agent or earlier chat matches"
        return MentionRows(rows, if (rows.isEmpty()) empty else null)
    }

    private fun earlierRows(
        shown: DeviceView,
        query: String,
        named: List<ClosedAgent>,
        write: Write,
    ): List<MentionRow> {
        val offered = shown.workspace.launchers.map { it.provider }.toSet()
        val open =
            shown.workspace.agents.orEmpty().mapNotNull {
                    agent ->
                agent.resumeId?.let { "${agent.provider}/$it" }
            }.toSet()
        val earlier =
            found?.takeIf { it.first == query }?.second.orEmpty().filter { chat ->
                chat.cli in offered &&
                    "${chat.cli}/${chat.sessionId}" !in open &&
                    named.none { it.sessionId == chat.sessionId }
            }
        return earlier.mapIndexed { index, chat ->
            val group = if (index == 0) "Earlier chats" else null
            MentionRow(
                "${Mentions.EARLIER}${chat.cli}/${chat.sessionId}",
                chat.title,
                MentionMark.Agent(chat.cli),
                plain = true,
                aside = formatAgeShort(chat.activeAt),
                group = group,
            ) {
                write("", null, null, ChatContext("${URIS.EARLIER_URI}${chat.cli}/${chat.sessionId}", chat.title, ""))
            }
        }
    }

    private fun fileRows(write: Write): MentionRows {
        val here = project ?: return MentionRows(emptyList(), "Open a project to pick its files")
        val answered = entries
        answered?.failed?.let { return MentionRows(emptyList(), it) }
        val text = draft.text
        val taken = draft.tokens.filter { it.end <= text.length }.map { text.substring(it.start, it.end) }.toSet()
        val rows =
            answered?.list.orEmpty().map { entry ->
                val name = entry.path.substringAfterLast('/')
                val folder = entry.path.substringBeforeLast('/', "").ifEmpty { "." }
                val written = if ("+$name" in taken) "+${entry.path}" else "+$name"
                val id = (if (entry.folder) Mentions.FOLDER else Mentions.FILE) + "${here.path}/${entry.path}"
                val icon = if (entry.folder) PhoneIcons.Folder else PhoneIcons.File
                MentionRow(entry.path, name, MentionMark.Icon(icon), detail = folder) { write(written, id, null, null) }
            }
        return MentionRows(rows, if (rows.isEmpty() && answered != null) "Nothing in the project matches" else null)
    }

    private fun trackedRows(
        typed: Typed,
        write: Write,
    ): MentionRows {
        val pulls = typed.trigger == Trigger.Pulls
        val unplaced = if (pulls) "Open a project to pick its pull requests" else "Open a project to pick its issues"
        val here = project ?: return MentionRows(emptyList(), unplaced)
        if (here.codeHost == null) return MentionRows(emptyList(), "This project has no remote on a code host")
        val listed = tracked?.takeIf { it.first == here.path }?.second
        if (listed is Listed.Failed) return MentionRows(emptyList(), listed.why)
        val query = typed.needle.trim().lowercase()
        val digits = query.isNotEmpty() && query.all { it.isDigit() }
        val words = query.split(QUERY_WHITESPACE).filter { it.isNotEmpty() }
        val kind = if (pulls) TrackedKind.PULL else TrackedKind.ISSUE
        val sign = if (pulls) "!" else "#"
        val rows =
            (listed as? Listed.Items)?.items.orEmpty()
                .filter { it.kind == kind }
                .filter {
                        item ->
                    if (digits) {
                        item.number.toString().startsWith(
                            query,
                        )
                    } else {
                        words.all { item.title.lowercase().contains(it) }
                    }
                }
                .take(SHOWN)
                .map { item ->
                    val id = Mentions.trackedId(item.kind, item.number, item.url)
                    val icon = if (pulls) PhoneIcons.PullRequest else PhoneIcons.Issue
                    MentionRow(id, "$sign${item.number}", MentionMark.Icon(icon), detail = item.title) {
                        write("$sign${item.number}", id, "#${item.number} ${item.title}", null)
                        fetchTracked(id, TrackedContextParams(here.path, kind, item.number))
                    }
                }
        val none = if (pulls) "No open pull request matches" else "No open issue matches"
        return MentionRows(rows, if (rows.isEmpty() && listed != null) none else null)
    }

    private fun fetchTracked(
        id: String,
        params: TrackedContextParams,
    ) {
        val open = connection() ?: return
        scope.launch {
            val answer = attempt({ null }) { open.call(PhoneCall.CodeHostTrackedContext, params) }
            if (answer !is PluginOutcome.Value) return@launch
            val context = attempt({ null }) { WireJson.decodeFromJsonElement(ChatContext.serializer(), answer.value) }
            context?.let { draft.track(id, it) }
        }
    }

    private companion object {
        const val SHOWN = MENTIONS_SHOWN
        const val EARLIER_SHOWN = 4
        const val EARLIER_BUDGET_MS = 600L
        const val SETTLE_MS = 150L
        val QUERY_WHITESPACE = Regex("\\s+")
    }
}

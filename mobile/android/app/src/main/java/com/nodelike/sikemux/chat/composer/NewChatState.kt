package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.core.AccountMove
import com.nodelike.sikemux.core.AgentWorktreeParams
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.HandOffParams
import com.nodelike.sikemux.core.LIMITS
import com.nodelike.sikemux.core.LauncherInfo
import com.nodelike.sikemux.core.ModelRoute
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.Workspace
import com.nodelike.sikemux.core.WorktreeDefaultParams
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.core.shownProjects
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface
import java.io.File

// A model of another provider the chat starts on, handed over to it as soon as it starts.
data class RoutePick(
    val model: String,
    val provider: String?,
)

// The first message while its chat starts, drawn as sent until the chat takes over.
data class NewChatSending(
    val message: ChatMessage,
    val text: String,
    val attachments: List<Attachment>,
    val tokens: List<TextToken>,
    val since: Long,
)

// What a new chat has written before it starts, put back when stashing it fails.
data class NewChatKept(
    val text: String,
    val attachments: List<Attachment>,
    val chips: List<ChatContext>,
    val tokens: List<TextToken>,
)

// The chat that started and the first message, with its files on the host, for the chat to send once attached.
data class NewChatStarted(
    val agentId: String,
    val text: String,
    val sent: List<Attachment>,
    val taken: List<String>,
)

// A new chat before it starts: the agent and project it starts with, and its first message.
@Stable
class NewChatState(
    val core: String,
    private val scope: CoroutineScope,
    internal val drafts: DraftStore,
    private val connection: () -> ConnectionInterface?,
) {
    val draft = ephemeralComposerDraft(scope)
    var projectId by mutableStateOf<String?>(null)
    var launcherId by mutableStateOf<String?>(null)
    var chosenMode by mutableStateOf<PermissionMode?>(null)
    var routed by mutableStateOf<RoutePick?>(null)
    var routes by mutableStateOf(emptyList<ModelRoute>())
    var smartPick by mutableStateOf<AccountMove?>(null)
    var problem by mutableStateOf<String?>(null)
    var focused by mutableStateOf(false)
    var sending by mutableStateOf<NewChatSending?>(null)
        private set
    var started by mutableStateOf<String?>(null)
        private set
    var step by mutableStateOf<String?>(null)
        private set
    var inWorktree by mutableStateOf(false)
        private set
    private var flipped by mutableStateOf<Pair<String, Boolean>?>(null)
    private val chosenConfig = mutableStateMapOf<String, String>()

    internal val keptKey get() = "$core:new"

    val starting: Boolean get() = sending != null

    val written: Boolean get() = draft.text.isNotBlank() || draft.attachments.isNotEmpty() || draft.chips.isNotEmpty()

    val stashable: Boolean get() = written && sending == null

    val room: Int get() = LIMITS.MAX_ATTACHMENTS.toInt() - draft.attachments.size

    fun project(workspace: Workspace?): ProjectInfo? =
        workspace?.run { projects.firstOrNull { it.id == projectId } ?: shownProjects.firstOrNull() }

    fun launcher(workspace: Workspace?): LauncherInfo? =
        workspace?.launchers?.let { all -> all.firstOrNull { it.id == launcherId } ?: all.firstOrNull() }

    fun accounts(
        workspace: Workspace?,
        launcher: LauncherInfo?,
    ): List<LauncherInfo> = workspace?.launchers.orEmpty().filter { it.provider == launcher?.provider }

    fun worktree(project: ProjectInfo?): Boolean {
        val held = flipped
        return if (held != null && held.first == project?.id) held.second else project?.worktreeDefault == true
    }

    fun mode(launcher: LauncherInfo?): PermissionMode? = chosenMode ?: launcher?.permissionMode

    // `picker` with what the person picked before the chat starts as its current choice.
    fun picked(picker: ConfigPicker?): ConfigPicker? =
        picker?.let { it.copy(current = chosenConfig[it.id] ?: it.current) }

    fun pickAgent(
        workspace: Workspace?,
        provider: String,
    ) {
        launcherId = workspace?.launchers?.firstOrNull { it.provider == provider }?.id
        chosenMode = null
        chosenConfig.clear()
        routed = null
    }

    fun pickAccount(launcher: LauncherInfo) {
        launcherId = launcher.id
    }

    // Answers whether the sheet the pick came from is done, as it is once the model is picked.
    fun pick(
        launcher: LauncherInfo?,
        configId: String,
        value: String,
    ): Boolean {
        chosenConfig[configId] = value
        if (configId != launcher?.model?.id) return false
        routed = null
        return true
    }

    fun route(pick: RoutePick) {
        routed = pick
    }

    // Adds what was picked and names each picture in the words at the caret, as `[Image #n]`.
    fun attach(
        picked: List<Attachment>,
        caret: Int? = null,
    ) {
        draft.attach(picked, caret)?.let { problem = it }
    }

    fun removeAttachment(id: String) {
        if (!starting) draft.removeAttachment(id)
    }

    // Empties the composer for its prompt to be stashed, answering what it held.
    fun takeForStash(): NewChatKept {
        val held = NewChatKept(draft.text, draft.attachments, draft.chips, draft.tokens)
        draft.clear()
        return held
    }

    fun putBack(held: NewChatKept) {
        val newer = draft.chips
        draft.chips.forEach { draft.removeChip(it.uri) }
        draft.putBack(listOf(held.text), held.attachments, held.tokens)
        draft.addChips(held.chips + newer)
    }

    fun restore() {
        if (written) return
        val held = drafts.load(keptKey) ?: return
        val files = held.attachments.filter { File(it.uri).exists() }
        putBack(NewChatKept(held.text, files, held.chips, Mentions.tokens(held.text, held.tokens)))
    }

    fun keep() {
        if (sending != null) return
        if (!written) return drafts.clear(keptKey)
        drafts.save(keptKey, unsaved())
    }

    internal fun unsaved(): UnsavedDraft =
        UnsavedDraft(
            text = draft.text,
            attachments = draft.attachments,
            chips = draft.chips,
            tokens = Mentions.kept(draft.text, draft.tokens),
            tracked = emptyMap(),
        )

    fun flipWorktree(project: ProjectInfo) {
        val open = connection() ?: return
        val on = !worktree(project)
        flipped = project.id to on
        scope.launch {
            try {
                open.call(PhoneCall.SetWorktreeDefault, WorktreeDefaultParams(project.path, on))
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                flipped = null
                problem = "Could not change the worktree default: ${problemOf(error)}"
            }
        }
    }

    // Starts the agent, makes its worktree when asked, and puts the files on the host. Answers the chat that started,
    // or nothing when it did not, with `problem` saying why and the message back in the composer.
    suspend fun start(
        launcher: LauncherInfo?,
        project: ProjectInfo?,
        clock: () -> Long = System::currentTimeMillis,
    ): NewChatStarted? {
        val shown = draft.text.trim()
        val files = draft.attachments
        val text = ComposerDraft.withContext(shown, draft.chips)
        val open = connection()
        val empty = text.isEmpty() && files.isEmpty()
        if (sending != null || empty) return null
        if (launcher == null || project == null || open == null) return null
        val since = clock()
        val message =
            ChatMessage(
                id = "starting",
                role = ChatRole.USER,
                parts = if (shown.isEmpty()) emptyList() else listOf(ChatPart.Text("starting-text", shown)),
                attachments = files.map { it.uri }.ifEmpty { null },
                sentAt = since,
            )
        sending = NewChatSending(message, draft.text, files, draft.tokens, since)
        val chips = draft.chips
        draft.clear()
        draft.addChips(chips)
        problem = null
        return try {
            run(open, launcher, project, text)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            fail(problemOf(error))
        }
    }

    private suspend fun run(
        open: ConnectionInterface,
        launcher: LauncherInfo,
        project: ProjectInfo,
        text: String,
    ): NewChatStarted? {
        val agentId = started ?: begin(open, launcher, project).also { started = it }
        if (worktree(project) && !inWorktree) {
            step = "Creating worktree"
            val made = open.call(PhoneCall.CreateAgentWorktree, AgentWorktreeParams(agentId, text))
            inWorktree = true
            made.setupError?.let {
                return fail("$it. The worktree is kept at ${made.worktree.path}; send again to start there.")
            }
            step = "Starting the agent in the worktree"
        }
        var files = sending?.attachments.orEmpty()
        val uploaded =
            Uploads.each(
                files,
                put = { file ->
                    val bytes = withContext(Dispatchers.IO) { File(file.uri).readBytes() }
                    open.attachFile(agentId, file.name, file.mime, bytes)
                },
                mark = { id, change -> files = files.map { if (it.id == id) change(it) else it } },
            )
        val sent = uploaded.sent ?: return fail(uploaded.problem ?: "Could not send every file to the host", files)
        val taken = sent.mapNotNull { it.stashId } + draft.chips.map { it.uri }
        draft.clear()
        drafts.clear(keptKey)
        return NewChatStarted(agentId, text, sent, taken)
    }

    private suspend fun begin(
        open: ConnectionInterface,
        launcher: LauncherInfo,
        project: ProjectInfo,
    ): String {
        val made = open.startChat(launcher.id, project.id, chosenMode?.wire)
        val route = routed
        if (route != null) {
            val profile = launcher.id.substringAfter(':', "").ifEmpty { null }
            open.call(PhoneCall.HandOff, HandOffParams(made, launcher.provider, profile, route.model, route.provider))
            return made
        }
        // The model goes first, since the efforts on offer depend on it.
        listOfNotNull(launcher.model?.id, launcher.effort?.id).forEach { configId ->
            chosenConfig[configId]?.let { open.setChatConfig(made, configId, it) }
        }
        return made
    }

    private fun fail(
        said: String,
        files: List<Attachment>? = null,
    ): NewChatStarted? {
        problem = said
        val held = sending
        if (held != null) draft.putBack(listOf(held.text), files ?: held.attachments, held.tokens)
        sending = null
        step = null
        return null
    }
}

internal suspend fun NewChatState.keepAsync() {
    if (sending != null) return
    val key = keptKey
    if (!written) {
        withContext(Dispatchers.IO) { drafts.clear(key) }
        return
    }
    val snapshot = unsaved()
    withContext(Dispatchers.IO) { drafts.save(key, snapshot) }
}

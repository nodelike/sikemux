package com.nodelike.sikemux.app

import android.net.Uri
import com.nodelike.sikemux.chat.composer.NewChatStarted
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.OrgJoinParseResult
import com.nodelike.sikemux.core.ServerInvite
import com.nodelike.sikemux.home.HomeTab
import com.nodelike.sikemux.voice.DictateRequest
import com.nodelike.sikemux.voice.PendingDictationDraft
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import java.util.concurrent.ConcurrentHashMap

internal class Router(
    private val selectHost: (ActiveHostSelection) -> Unit = {},
    private val onServerInvite: (ServerInvite) -> Unit = {},
    private val onOrgJoin: (OrgJoinParseResult) -> Unit = {},
) {
    private val _stack = MutableStateFlow<List<Route>>(listOf(Route.Home))
    val stack: StateFlow<List<Route>> = _stack.asStateFlow()

    private val _activeTab = MutableStateFlow(HomeTab.Agents)
    val activeTab: StateFlow<HomeTab> = _activeTab.asStateFlow()

    private val _accountSheetOpen = MutableStateFlow(false)
    val accountSheetOpen: StateFlow<Boolean> = _accountSheetOpen.asStateFlow()

    private val _notifySheetOpen = MutableStateFlow(false)
    val notifySheetOpen: StateFlow<Boolean> = _notifySheetOpen.asStateFlow()

    private val _stashSheetOpen = MutableStateFlow(false)
    val stashSheetOpen: StateFlow<Boolean> = _stashSheetOpen.asStateFlow()

    private val _playbookSheetCore = MutableStateFlow<String?>(null)
    val playbookSheetCore: StateFlow<String?> = _playbookSheetCore.asStateFlow()

    private val _activeDictateRequest = MutableStateFlow<DictateRequest?>(null)
    val activeDictateRequest: StateFlow<DictateRequest?> = _activeDictateRequest.asStateFlow()

    private val _dictationDraftTick = MutableStateFlow(0L)
    val dictationDraftTick: StateFlow<Long> = _dictationDraftTick.asStateFlow()

    private val pendingFirstSends = ConcurrentHashMap<String, NewChatStarted>()
    private val pendingDictationDrafts = ConcurrentHashMap<String, PendingDictationDraft>()

    private var locked: Boolean = false
    private val queuedTargets = ArrayDeque<DeepLinkTarget>()

    val current: Route get() = _stack.value.lastOrNull() ?: Route.Home

    val canGoBack: Boolean get() = _stack.value.size > 1

    fun push(route: Route) {
        if (current == route) return
        _stack.update { it + route }
    }

    fun replaceTop(route: Route) {
        _stack.update { list ->
            if (list.size <= 1) listOf(Route.Home, route) else list.dropLast(1) + route
        }
    }

    fun pop(): Boolean {
        if (_playbookSheetCore.value != null) {
            _playbookSheetCore.value = null
            return true
        }
        if (_notifySheetOpen.value) {
            _notifySheetOpen.value = false
            return true
        }
        if (_accountSheetOpen.value) {
            _accountSheetOpen.value = false
            return true
        }
        if (_stashSheetOpen.value) {
            _stashSheetOpen.value = false
            return true
        }
        if (_stack.value.size <= 1) return false
        _stack.update { it.dropLast(1) }
        return true
    }

    fun resetToHome(tab: HomeTab = HomeTab.Agents) {
        closeSheets()
        _activeTab.value = tab
        _stack.value = listOf(Route.Home)
    }

    private fun closeSheets() {
        _accountSheetOpen.value = false
        _notifySheetOpen.value = false
        _stashSheetOpen.value = false
        _playbookSheetCore.value = null
    }

    fun openPlaybookSheet(core: String) {
        _accountSheetOpen.value = false
        _playbookSheetCore.value = core
    }

    fun closePlaybookSheet() {
        _playbookSheetCore.value = null
    }

    fun selectTab(tab: HomeTab) {
        _activeTab.value = tab
    }

    fun openAccountSheet() {
        _accountSheetOpen.value = true
    }

    fun closeAccountSheet() {
        _accountSheetOpen.value = false
    }

    fun openNotifySheet() {
        _accountSheetOpen.value = false
        _notifySheetOpen.value = true
    }

    fun closeNotifySheet() {
        _notifySheetOpen.value = false
    }

    fun openStashSheet() {
        _stashSheetOpen.value = true
    }

    fun closeStashSheet() {
        _stashSheetOpen.value = false
    }

    fun stashFirstSend(
        core: String,
        agentId: String,
        first: NewChatStarted,
    ) {
        pendingFirstSends["$core|$agentId"] = first
    }

    fun consumeFirstSend(
        core: String,
        agentId: String,
    ): NewChatStarted? = pendingFirstSends.remove("$core|$agentId")

    fun openDictate(
        core: String? = null,
        project: String? = null,
        source: String? = null,
    ) {
        val target =
            DeepLinkTarget.OpenDictate(
                DictateRequest(
                    core = core?.takeIf(String::isNotBlank),
                    project = project?.takeIf(String::isNotBlank),
                    source = source?.takeIf(String::isNotBlank),
                ),
            )
        if (locked) {
            queuedTargets.addLast(target)
        } else {
            applyTarget(target)
        }
    }

    fun consumeDictateRequest(): DictateRequest? {
        val current = _activeDictateRequest.value ?: return null
        _activeDictateRequest.value = null
        return current
    }

    /**
     * Hands off a dictated transcript to `@Chief` chat: navigates to the chat and appends
     * non-destructively in the composer with caret at end — never auto-sends.
     */
    fun handoffDictationDraft(
        core: String,
        agentId: String,
        text: String,
        project: String? = null,
    ) {
        val clean = text.trim()
        if (clean.isEmpty()) return
        val draft = PendingDictationDraft(core = core, agentId = agentId, project = project, text = clean)
        pendingDictationDrafts["$core|$agentId"] = draft
        _dictationDraftTick.update { it + 1L }
        closeSheets()
        val route = Route.Chat(core = core, agentId = agentId)
        val top = current
        if (top !is Route.Chat || top.core != core || top.agentId != agentId) {
            _stack.value = listOf(Route.Home, route)
        }
    }

    fun consumeDictationDraft(
        core: String,
        agentId: String,
    ): PendingDictationDraft? = pendingDictationDrafts.remove("$core|$agentId")

    fun setLocked(isLocked: Boolean) {
        locked = isLocked
        if (!isLocked) {
            while (queuedTargets.isNotEmpty()) {
                applyTarget(queuedTargets.removeFirst())
            }
        }
    }

    fun openUri(uri: Uri): Boolean {
        val target = DeepLinkParser.parse(uri) ?: return false
        if (locked) {
            queuedTargets.addLast(target)
        } else {
            applyTarget(target)
        }
        return true
    }

    private fun applyTarget(target: DeepLinkTarget) {
        when (target) {
            DeepLinkTarget.OpenStash -> {
                _accountSheetOpen.value = false
                _notifySheetOpen.value = false
                _stashSheetOpen.value = true
            }
            is DeepLinkTarget.OpenServerInvite -> onServerInvite(target.invite)
            is DeepLinkTarget.OpenDictate -> {
                closeSheets()
                _activeDictateRequest.value = target.request
            }
            is DeepLinkTarget.JoinOrg -> onOrgJoin(target.result)
            is DeepLinkTarget.OpenRoute -> {
                closeSheets()
                target.selectCore?.let { selectHost(ActiveHostSelection.Single(it)) }
                target.selectTab?.let { _activeTab.value = it }
                if (target.route == Route.Home) {
                    _stack.value = listOf(Route.Home)
                } else {
                    _stack.value = listOf(Route.Home, target.route)
                }
            }
        }
    }
}

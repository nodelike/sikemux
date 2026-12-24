package com.nodelike.sikemux.app

import android.net.Uri
import com.nodelike.sikemux.chat.composer.NewChatStarted
import com.nodelike.sikemux.core.ActiveHostSelection
import com.nodelike.sikemux.core.ServerInvite
import com.nodelike.sikemux.home.HomeTab
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import java.util.concurrent.ConcurrentHashMap

internal class Router(
    private val selectHost: (ActiveHostSelection) -> Unit = {},
    private val onServerInvite: (ServerInvite) -> Unit = {},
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

    private val pendingFirstSends = ConcurrentHashMap<String, NewChatStarted>()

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

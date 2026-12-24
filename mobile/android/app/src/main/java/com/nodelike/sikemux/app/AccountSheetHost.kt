package com.nodelike.sikemux.app

import android.app.Activity
import androidx.compose.runtime.Composable
import com.nodelike.sikemux.settings.AccountSheet

@Composable
internal fun AccountSheetHost(
    container: AppContainer,
    activity: Activity,
    playbookCore: String?,
) {
    fun leaveFor(route: Route) {
        container.router.closeAccountSheet()
        container.router.push(route)
    }
    AccountSheet(
        servers = container.servers,
        actions = container.accountActions,
        lock = container.lockStore,
        updates = container.updateController.state,
        haptics = container.hapticsPref,
        crashReports = container.crashReports,
        onNotifications = container.router::openNotifySheet,
        onServers = { leaveFor(Route.Servers) },
        onPlaybook = playbookCore?.let { core -> { container.router.openPlaybookSheet(core) } },
        chatDetail = container.chatDetailStore,
        voice = container.voiceStore,
        onCheckUpdates = container.updateController::checkNow,
        onUpdate = { container.updateController.startDownloadOrInstall(activity) },
        onDelete = { leaveFor(Route.DeleteAccount) },
        onClose = container.router::closeAccountSheet,
        onOpened = container.updateController::onAccountSheetOpened,
    )
}

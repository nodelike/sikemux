package com.nodelike.sikemux.app

import android.app.Application
import android.content.ComponentCallbacks2
import com.nodelike.sikemux.core.DeviceIdentityStore
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.dictate.DictateDeps
import com.nodelike.sikemux.dictate.DictateGraph
import com.nodelike.sikemux.dictate.DictateStage
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.notify.AnswerFailures
import com.nodelike.sikemux.notify.NotifyGraph
import com.nodelike.sikemux.notify.PushTokens
import com.nodelike.sikemux.stash.StashApi
import com.nodelike.sikemux.stash.StashGraph
import com.nodelike.sikemux.stash.StashStore

class SikemuxApp : Application(), NotifyGraph, StashGraph, DictateGraph {
    internal lateinit var container: AppContainer
        private set

    internal var dictateStage: DictateStage? = null
    override val dictateDeps: DictateDeps by lazy { dictateDeps(container) { dictateStage } }

    override val hub: Hub get() = container.hub
    override val identityStore: DeviceIdentityStore get() = container.identityStore
    override val pushTokens: PushTokens get() = container.pushTokens
    override val answerFailures: AnswerFailures get() = container.answerFailures
    override val stashApi: StashApi get() = container.stashApi
    override val stashStore: StashStore get() = container.stashStore

    override fun stashApiForHost(hostKey: String?): StashApi = container.stashApiForHost(hostKey)

    override fun onCreate() {
        super.onCreate()
        container = AppContainer(this)
        Haptics.init(this) { container.hapticsPref.on.value }
        container.crashReports.start()
        container.start()
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN && ::container.isInitialized) {
            container.hostFiles.trimMemory()
        }
    }
}

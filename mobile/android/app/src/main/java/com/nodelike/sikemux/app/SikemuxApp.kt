package com.nodelike.sikemux.app

import android.app.Application
import com.nodelike.sikemux.haptics.Haptics

class SikemuxApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Haptics.init(this)
    }
}

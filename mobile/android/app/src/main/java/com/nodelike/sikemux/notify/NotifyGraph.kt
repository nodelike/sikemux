package com.nodelike.sikemux.notify

import com.nodelike.sikemux.core.DeviceIdentityStore
import com.nodelike.sikemux.core.Hub

/** What the notification services reach the app through; the application implements it. */
interface NotifyGraph {
    val hub: Hub
    val identityStore: DeviceIdentityStore
    val pushTokens: PushTokens
    val answerFailures: AnswerFailures
}

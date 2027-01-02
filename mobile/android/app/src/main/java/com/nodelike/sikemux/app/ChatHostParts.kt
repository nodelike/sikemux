package com.nodelike.sikemux.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import com.nodelike.sikemux.asks.CallRows
import com.nodelike.sikemux.chat.composer.Composer
import com.nodelike.sikemux.chat.composer.ComposerChat
import com.nodelike.sikemux.chat.composer.ComposerFocus
import com.nodelike.sikemux.chat.composer.ComposerSession
import com.nodelike.sikemux.chat.composer.ComposerSlots
import com.nodelike.sikemux.chat.composer.MentionSearch
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.home.AwaySheet
import com.nodelike.sikemux.home.AwayToastController

@Composable
internal fun ChatComposerArea(
    core: String,
    container: AppContainer,
    composerSession: ComposerSession,
    mentions: MentionSearch,
    composerChat: ComposerChat,
    focus: ComposerFocus,
    openCalls: List<PersonCall>,
    askerFaceOf: (String) -> AgentFace?,
    liveStrip: (@Composable () -> Unit)?,
    onSent: () -> Unit = {},
    onRecent: (() -> Unit)? = null,
) {
    Column(modifier = Modifier.fillMaxWidth()) {
        Composer(
            session = composerSession,
            mentions = mentions,
            chat = composerChat,
            focus = focus,
            onSent = onSent,
            hostFiles = container.hostFiles,
            slots =
                ComposerSlots(
                    calls =
                        if (openCalls.isNotEmpty()) {
                            {
                                CallRows(
                                    calls = openCalls,
                                    onOpen = { call -> container.router.push(Route.Call(core, call.id)) },
                                    modifier = Modifier.padding(bottom = SikemuxSpace.s2),
                                    faceOf = askerFaceOf,
                                )
                            }
                        } else {
                            null
                        },
                    strip = liveStrip,
                    onRecent = onRecent,
                ),
        )
    }
}

@Composable
internal fun ChatHostOverlays(
    core: String,
    container: AppContainer,
    shownAgent: AgentShown?,
    awaySheetOpen: Boolean,
    awayToast: AwayToastController,
    onDismissAway: () -> Unit,
) {
    if (awaySheetOpen && shownAgent != null) {
        AwaySheet(core, shownAgent, container.hub, awayToast, onDismiss = onDismissAway)
    }
}

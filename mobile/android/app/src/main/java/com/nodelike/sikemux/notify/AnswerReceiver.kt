package com.nodelike.sikemux.notify

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.app.RemoteInput
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

/** Allow and Reject on a card, or an answer to a call: shows the answer is on its way and hands it to the worker. */
class AnswerReceiver : BroadcastReceiver() {
    override fun onReceive(
        context: Context,
        intent: Intent,
    ) {
        if (intent.action != ACTION) return
        val given = CardAnswer.decoded(intent.getStringExtra(ANSWER)) ?: return
        val words =
            RemoteInput
                .getResultsFromIntent(intent)
                ?.getCharSequence(WORDS)
                ?.toString()
                ?.trim()
                ?.takeIf { it.isNotEmpty() }
        val answer = given.copy(words = words ?: given.words)
        if (answer.call != null && answer.option == null && answer.words == null) return
        Notifier(context).showAnswer(answer, answer.sending, null, Notifier.Answer.SENDING)
        if (AnswerWorker.enqueue(context, answer)) return
        val pending = goAsync()
        val appContext = context.applicationContext
        fallbackScope.launch {
            try {
                AnswerWorker.deliverAndSettle(appContext, answer)
            } finally {
                pending.finish()
            }
        }
    }

    companion object {
        const val ACTION = "com.nodelike.sikemux.notify.ANSWER"
        const val ANSWER = "answer"
        const val WORDS = "words"
        private val fallbackScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    }
}

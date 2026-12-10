package com.nodelike.sikemux.notify

import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.IBinder
import com.nodelike.sikemux.core.AnswerCallParams
import com.nodelike.sikemux.core.ErrorKind
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.core.refusalKind
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.CoreEvent
import uniffi.sikemux_mobile.CoreListener
import uniffi.sikemux_mobile.MobileException
import java.util.concurrent.atomic.AtomicInteger

/** Sends an answer given on a card to its host, over the app's connection or one of its own. */
class AnswerWorker : Service() {
    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val active = AtomicInteger(0)

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(
        intent: Intent?,
        flags: Int,
        startId: Int,
    ): Int {
        val answer = CardAnswer.decoded(intent?.getStringExtra(ANSWER))
        if (answer == null) {
            if (active.get() == 0) stopSelf(startId)
            return START_NOT_STICKY
        }
        active.incrementAndGet()
        serviceScope.launch {
            try {
                deliverAndSettle(applicationContext, answer)
            } finally {
                if (active.decrementAndGet() == 0) stopSelf()
            }
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        serviceScope.cancel()
        super.onDestroy()
    }

    private sealed interface Outcome {
        data object Done : Outcome

        data object Gone : Outcome

        data class Failed(val problem: String) : Outcome
    }

    private object Quiet : CoreListener {
        override fun events(events: List<CoreEvent>) = Unit

        override fun closed() = Unit
    }

    companion object {
        const val TIMEOUT_MS = 25_000L
        private const val ANSWER = "answer"

        fun enqueue(
            context: Context,
            answer: CardAnswer,
        ): Boolean =
            try {
                val intent = Intent(context, AnswerWorker::class.java).putExtra(ANSWER, answer.encoded())
                context.startService(intent) != null
            } catch (_: IllegalStateException) {
                false
            } catch (_: SecurityException) {
                false
            }

        internal suspend fun deliverAndSettle(
            appContext: Context,
            answer: CardAnswer,
        ) {
            val graph = appContext as? NotifyGraph
            val outcome =
                graph?.let { withTimeoutOrNull(TIMEOUT_MS) { send(it, answer) } }
                    ?: Outcome.Failed("${answer.hostName} did not answer in time.")
            settle(appContext, answer, outcome)
            if (graph != null && graph.hub.openConnections().isEmpty()) graph.identityStore.goOffline()
        }

        private suspend fun send(
            graph: NotifyGraph,
            answer: CardAnswer,
        ): Outcome =
            try {
                withConnection(graph, answer.host) { connection -> deliver(connection, answer) }
                Outcome.Done
            } catch (error: HostCallError.Refused) {
                if (error.kind == ErrorKind.NOT_PENDING) Outcome.Gone else Outcome.Failed(problemOf(error))
            } catch (error: HostCallError) {
                Outcome.Failed(problemOf(error))
            } catch (error: MobileException) {
                if (error.refusalKind() == ErrorKind.NOT_PENDING) Outcome.Gone else Outcome.Failed(problemOf(error))
            }

        private suspend fun deliver(
            connection: ConnectionInterface,
            answer: CardAnswer,
        ) {
            val call = answer.call
            val request = answer.request
            when {
                call != null ->
                    connection.call(
                        PhoneCall.AnswerCall,
                        AnswerCallParams(id = call, option = answer.option, words = answer.words, fromPush = true),
                    )
                request != null -> connection.answerPermission(answer.agent, request, answer.option)
            }
        }

        private suspend fun <T> withConnection(
            graph: NotifyGraph,
            host: String,
            work: suspend (ConnectionInterface) -> T,
        ): T {
            graph.hub.openConnections().firstOrNull { it.first == host }?.let { return work(it.second) }
            return graph.identityStore.whileJoining { device ->
                device.connect(host, Quiet).use { work(it) }
            }
        }

        private fun settle(
            appContext: Context,
            answer: CardAnswer,
            outcome: Outcome,
        ) {
            val notifier = Notifier(appContext)
            val failures = (appContext as? NotifyGraph)?.answerFailures ?: AnswerFailures(appContext)
            val call = answer.call
            when (outcome) {
                Outcome.Gone -> notifier.cancel(answer.tag)
                Outcome.Done -> {
                    call?.let { failures.clear(answer.host, it) }
                    notifier.showAnswer(answer, done(answer), null, Notifier.Answer.DONE)
                }
                is Outcome.Failed -> {
                    call?.let { failures.record(answer.host, it, outcome.problem) }
                    notifier.showAnswer(
                        answer,
                        "Couldn't reach ${answer.hostName}",
                        "Open Sikemux to answer",
                        Notifier.Answer.FAILED,
                    )
                }
            }
        }

        private fun done(answer: CardAnswer) =
            when {
                answer.call != null -> "Answered on ${answer.hostName}"
                answer.allow -> "Allowed on ${answer.hostName}"
                else -> "Rejected on ${answer.hostName}"
            }
    }
}

package com.nodelike.sikemux.notify

import android.content.Context
import androidx.work.CoroutineWorker
import androidx.work.Data
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.OutOfQuotaPolicy
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import com.nodelike.sikemux.core.AnswerCallParams
import com.nodelike.sikemux.core.ErrorKind
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.core.refusalKind
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.CoreEvent
import uniffi.sikemux_mobile.CoreListener
import uniffi.sikemux_mobile.MobileException

/** Sends an answer given on a card to its host, over the app's connection or one of its own. */
class AnswerWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val answer = CardAnswer.decoded(inputData.getString(ANSWER)) ?: return Result.failure()
        val graph = applicationContext as? NotifyGraph
        val outcome =
            graph?.let { withTimeoutOrNull(TIMEOUT_MS) { send(it, answer) } }
                ?: Outcome.Failed("${answer.hostName} did not answer in time.")
        settle(answer, outcome)
        if (graph != null && graph.hub.openConnections().isEmpty()) graph.identityStore.goOffline()
        return Result.success()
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
                    AnswerCallParams(id = call, option = answer.option, words = answer.words),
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
        answer: CardAnswer,
        outcome: Outcome,
    ) {
        val notifier = Notifier(applicationContext)
        val failures = (applicationContext as? NotifyGraph)?.answerFailures ?: AnswerFailures(applicationContext)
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
        ) {
            val request =
                OneTimeWorkRequestBuilder<AnswerWorker>()
                    .setInputData(Data.Builder().putString(ANSWER, answer.encoded()).build())
                    .setExpedited(OutOfQuotaPolicy.RUN_AS_NON_EXPEDITED_WORK_REQUEST)
                    .build()
            WorkManager.getInstance(context).enqueue(request)
        }
    }
}

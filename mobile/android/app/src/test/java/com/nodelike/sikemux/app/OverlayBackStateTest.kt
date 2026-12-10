package com.nodelike.sikemux.app

import androidx.activity.BackEventCompat
import androidx.compose.runtime.MonotonicFrameClock
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.consumeAsFlow
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Test

class OverlayBackStateTest {
    private class SteppingFrameClock : MonotonicFrameClock {
        private var timeNanos = 0L

        override suspend fun <R> withFrameNanos(onFrame: (frameTimeNanos: Long) -> R): R {
            yield()
            timeNanos += 8_333_333L
            return onFrame(timeNanos)
        }
    }

    private fun backEvent(
        progress: Float,
        edge: Int = BackEventCompat.EDGE_RIGHT,
    ): BackEventCompat = BackEventCompat(touchX = 0f, touchY = 0f, progress = progress, swipeEdge = edge)

    @Test
    fun `committing nested overlay back resets progress before returning to chat`() =
        runBlocking(SteppingFrameClock()) {
            val router = Router {}
            router.push(Route.Chat("core-1", "chief"))
            router.push(Route.Artifact("core-1", "page-1", "Academy Mobile"))

            val state = OverlayBackState(this)
            state.handleBack(
                events = flowOf(backEvent(0.35f), backEvent(0.9f)),
                reducedMotion = false,
                onCommit = { router.pop() },
            )

            assertEquals(Route.Chat("core-1", "chief"), router.current)
            assertEquals(0f, state.progress)
        }

    @Test
    fun `cancelling predictive back settles progress to zero even when gesture job is cancelled`() =
        runBlocking(SteppingFrameClock()) {
            val state = OverlayBackState(this)
            val channel = Channel<BackEventCompat>(Channel.BUFFERED)
            var commits = 0

            val gestureJob =
                launch {
                    state.handleBack(
                        events = channel.consumeAsFlow(),
                        reducedMotion = false,
                        onCommit = { commits++ },
                    )
                }

            channel.send(backEvent(0.75f, BackEventCompat.EDGE_RIGHT))
            while (state.progress < 0.75f) {
                yield()
            }
            assertEquals(BackEventCompat.EDGE_RIGHT, state.edge)

            channel.cancel(CancellationException("onBack cancelled"))
            gestureJob.cancel()
            gestureJob.join()

            repeat(300) {
                if (state.progress == 0f) return@repeat
                yield()
            }

            assertEquals(0, commits)
            assertEquals(0f, state.progress)
        }

    @Test
    fun `reset mid-gesture drops stale progress and ignores stale commit`() =
        runBlocking(SteppingFrameClock()) {
            val state = OverlayBackState(this)
            val channel = Channel<BackEventCompat>(Channel.BUFFERED)
            var commits = 0

            val gestureJob =
                launch {
                    state.handleBack(
                        events = channel.consumeAsFlow(),
                        reducedMotion = false,
                        onCommit = { commits++ },
                    )
                }

            channel.send(backEvent(0.6f))
            while (state.progress < 0.6f) {
                yield()
            }

            state.reset()
            assertEquals(0f, state.progress)

            channel.send(backEvent(0.95f))
            channel.close()
            gestureJob.join()

            assertEquals(0, commits)
            assertEquals(0f, state.progress)
        }

    @Test
    fun `switching between two chats on the same host uses distinct overlay route keys`() {
        val chief = Route.Chat("core-1", "chief")
        val asagiri = Route.Chat("core-1", "asagiri")

        assertNotEquals(routeKey(chief), routeKey(asagiri))
        assertEquals(routeKey(chief), routeKey(Route.Chat("core-1", "chief")))
    }
}

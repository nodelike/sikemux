package com.nodelike.sikemux.updates

import android.app.Activity
import android.content.Intent
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.runBlocking
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class UpdateControllerTest {
    private class FakeDismissStore(
        private var stored: Int = 0,
    ) : DismissedUpdateStore {
        override fun readDismissedVersionCode(): Int = stored

        override fun writeDismissedVersionCode(versionCode: Int) {
            stored = versionCode
        }
    }

    private class FakeBackend(
        override val source: UpdateChannelSource = UpdateChannelSource.Direct,
    ) : UpdateBackend {
        override val isSupported: Boolean = true
        var checkCount = 0
        var cleanupCount = 0
        var canInstall = true
        var nextCheckResult: UpdateState = UpdateState.Idle
        var nextInstallResult: UpdateState = UpdateState.Installing("0.2.2-nightly.68", source)

        override fun cleanupOnStart() {
            cleanupCount += 1
        }

        override fun canRequestPackageInstalls(): Boolean = canInstall

        override fun unknownSourcesIntent(): Intent? = null

        override suspend fun check(
            forcedFloor: Boolean,
            userInitiated: Boolean,
        ): UpdateState {
            checkCount += 1
            return nextCheckResult
        }

        override suspend fun download(
            available: UpdateState.Available,
            activity: Activity?,
            onProgress: (UpdateState.Downloading) -> Unit,
        ): UpdateState {
            onProgress(
                UpdateState.Downloading(
                    progress = 0.5f,
                    bytesRead = 50L,
                    totalBytes = 100L,
                    version = available.version,
                    source = source,
                ),
            )
            return UpdateState.ReadyToInstall(
                version = available.version,
                versionCode = available.versionCode,
                source = source,
                apkPath = "/tmp/sikemux.apk",
            )
        }

        override suspend fun install(ready: UpdateState.ReadyToInstall): UpdateState = nextInstallResult

        override fun close() = Unit
    }

    @Test
    fun `foreground checks obey throttle interval while manual check bypasses it`() =
        runBlocking {
            var now = 1_000_000L
            val backend = FakeBackend()
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val controller =
                UpdateController(
                    backend = backend,
                    scope = scope,
                    dismissStore = FakeDismissStore(),
                    checkIntervalMs = 30L * 60L * 1_000L,
                    clockMs = { now },
                    ioDispatcher = Dispatchers.Unconfined,
                    isForcedFloor = { false },
                )

            controller.onColdStart()
            assertEquals(1, backend.checkCount)
            assertEquals(1, backend.cleanupCount)

            now += 10L * 60L * 1_000L
            controller.onForegroundResume()
            assertEquals(1, backend.checkCount)

            now += 21L * 60L * 1_000L
            controller.onForegroundResume()
            assertEquals(2, backend.checkCount)

            controller.checkNow()
            assertEquals(3, backend.checkCount)
        }

    @Test
    fun `banner dismissal hides only that version and never hides mandatory updates`() =
        runBlocking {
            val dismissStore = FakeDismissStore()
            val backend = FakeBackend()
            val v68 =
                UpdateState.Available(
                    version = "0.2.2-nightly.68",
                    versionCode = 202068,
                    notes = "",
                    source = UpdateChannelSource.Direct,
                    mandatory = false,
                )
            backend.nextCheckResult = v68
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val controller =
                UpdateController(
                    backend = backend,
                    scope = scope,
                    dismissStore = dismissStore,
                    ioDispatcher = Dispatchers.Unconfined,
                    isForcedFloor = { false },
                )

            controller.onColdStart()
            assertTrue(shouldShowUpdateBanner(controller.state.value, controller.dismissedVersionCode.value))

            controller.dismissBanner()
            assertEquals(202068, controller.dismissedVersionCode.value)
            assertFalse(shouldShowUpdateBanner(controller.state.value, controller.dismissedVersionCode.value))

            val v69 = v68.copy(version = "0.2.2-nightly.69", versionCode = 202069)
            assertTrue(shouldShowUpdateBanner(v69, controller.dismissedVersionCode.value))

            val mandatoryV68 = v68.copy(mandatory = true)
            assertTrue(shouldShowUpdateBanner(mandatoryV68, controller.dismissedVersionCode.value))
        }

    @Test
    fun `disableForShowcase blocks network checks and resets state to idle`() =
        runBlocking {
            val backend = FakeBackend()
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val controller =
                UpdateController(
                    backend = backend,
                    scope = scope,
                    ioDispatcher = Dispatchers.Unconfined,
                    isForcedFloor = { false },
                )

            controller.disableForShowcase()
            controller.onColdStart()
            controller.onForegroundResume()
            controller.checkNow()

            assertEquals(0, backend.checkCount)
            assertEquals(UpdateState.Idle, controller.state.value)
        }

    @Test
    fun `install aborted restores ReadyToInstall instead of error`() =
        runBlocking {
            val backend = FakeBackend()
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val controller =
                UpdateController(
                    backend = backend,
                    scope = scope,
                    ioDispatcher = Dispatchers.Unconfined,
                    isForcedFloor = { false },
                )
            val ready =
                UpdateState.ReadyToInstall(
                    version = "0.2.2-nightly.68",
                    versionCode = 202068,
                    source = UpdateChannelSource.Direct,
                    apkPath = "/tmp/sikemux.apk",
                )
            controller.onBackendStateChanged(ready)
            controller.startDownloadOrInstall()
            assertInstanceOf(UpdateState.Installing::class.java, controller.state.value)

            controller.onInstallEvent(InstallEvent.Aborted) { false }
            assertEquals(ready, controller.state.value)

            controller.onInstallEvent(InstallEvent.Failed("Conflict")) { false }
            val err = assertInstanceOf(UpdateState.Error::class.java, controller.state.value)
            assertEquals("Conflict", err.message)
            assertTrue(err.userVisibleOnHome)
        }

    @Test
    fun `foreground resume auto-resumes install after unknown-sources permission is granted`() =
        runBlocking {
            val backend = FakeBackend().apply { canInstall = false }
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            val controller =
                UpdateController(
                    backend = backend,
                    scope = scope,
                    ioDispatcher = Dispatchers.Unconfined,
                    isForcedFloor = { false },
                )
            val pending =
                UpdateState.NeedsInstallPermission(
                    version = "0.2.2-nightly.68",
                    versionCode = 202068,
                    apkPath = "/tmp/sikemux.apk",
                )
            controller.onBackendStateChanged(pending)

            controller.onForegroundResume()
            assertInstanceOf(UpdateState.ReadyToInstall::class.java, controller.state.value)

            controller.onBackendStateChanged(pending)
            backend.canInstall = true
            controller.onForegroundResume()
            assertInstanceOf(UpdateState.Installing::class.java, controller.state.value)
        }
}

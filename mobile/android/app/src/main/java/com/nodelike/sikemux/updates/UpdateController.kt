package com.nodelike.sikemux.updates

import android.app.Activity
import android.content.Intent
import com.nodelike.sikemux.core.RelayDirectory
import com.nodelike.sikemux.core.problemOf
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import java.io.Closeable

class UpdateController(
    private val backend: UpdateBackend,
    private val relayDirectory: RelayDirectory? = null,
    private val scope: CoroutineScope,
    private val dismissStore: DismissedUpdateStore? = null,
    private val checkIntervalMs: Long = FOREGROUND_CHECK_INTERVAL_MS,
    private val clockMs: () -> Long = System::currentTimeMillis,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val isForcedFloor: () -> Boolean = { relayDirectory?.updateRequired?.value != null },
) : Closeable {
    private val _state = MutableStateFlow<UpdateState>(UpdateState.Idle)
    val state: StateFlow<UpdateState> = _state.asStateFlow()

    private val _dismissedVersionCode =
        MutableStateFlow(dismissStore?.readDismissedVersionCode() ?: 0)
    val dismissedVersionCode: StateFlow<Int> = _dismissedVersionCode.asStateFlow()

    private var lastCheckMs: Long = Long.MIN_VALUE
    private var activeJob: Job? = null
    private var disabled: Boolean = false
    private var lastReadyToInstall: UpdateState.ReadyToInstall? = null

    fun disableForShowcase() {
        disabled = true
        activeJob?.cancel()
        activeJob = null
        lastReadyToInstall = null
        _state.value = UpdateState.Idle
    }

    fun onColdStart() {
        if (disabled) return
        scope.launch(ioDispatcher) { runCatching { backend.cleanupOnStart() } }
        checkIfDue(force = true, userInitiated = false)
    }

    fun onForegroundResume() {
        if (disabled) return
        val current = _state.value
        if (current is UpdateState.NeedsInstallPermission) {
            resumeAfterInstallPermission(current)
            return
        }
        val playStaleCheck =
            backend.source == UpdateChannelSource.PlayStore &&
                (current is UpdateState.Downloading || current is UpdateState.Idle)
        checkIfDue(force = playStaleCheck && current is UpdateState.Downloading, userInitiated = false)
    }

    fun onAccountSheetOpened() {
        if (disabled) return
        checkIfDue(force = false, userInitiated = false)
    }

    fun checkNow() {
        if (disabled) return
        checkIfDue(force = true, userInitiated = true)
    }

    fun dismissBanner() {
        when (val current = _state.value) {
            is UpdateState.Available -> {
                if (!current.mandatory) {
                    _dismissedVersionCode.value = current.versionCode
                    dismissStore?.writeDismissedVersionCode(current.versionCode)
                }
            }
            is UpdateState.Error -> {
                _state.value = current.copy(userVisibleOnHome = false)
            }
            is UpdateState.NeedsInstallPermission -> {
                val ready =
                    UpdateState.ReadyToInstall(
                        version = current.version,
                        versionCode = current.versionCode,
                        source = backend.source,
                        apkPath = current.apkPath,
                    )
                lastReadyToInstall = ready
                _state.value = ready
            }
            else -> Unit
        }
    }

    fun onBackendStateChanged(next: UpdateState) {
        if (disabled) return
        if (next is UpdateState.ReadyToInstall) {
            lastReadyToInstall = next
        }
        _state.value = next
    }

    fun onInstallEvent(
        event: InstallEvent,
        launchConfirm: (Intent) -> Boolean,
    ): Boolean {
        if (disabled) return false
        return when (event) {
            is InstallEvent.ConfirmIntent -> launchConfirm(event.intent)
            InstallEvent.Succeeded -> {
                lastReadyToInstall = null
                _state.value = UpdateState.Idle
                true
            }
            InstallEvent.Aborted -> {
                lastReadyToInstall?.let { _state.value = it } ?: run { _state.value = UpdateState.Idle }
                true
            }
            is InstallEvent.Failed -> {
                _state.value =
                    UpdateState.Error(
                        message = event.message,
                        retryable = true,
                        userVisibleOnHome = true,
                    )
                true
            }
        }
    }

    fun startDownloadOrInstall(
        activity: Activity? = null,
        onNeedsPermission: (Intent) -> Unit = { intent -> activity?.startActivity(intent) },
    ) {
        if (disabled) return
        when (val current = _state.value) {
            UpdateState.Idle, is UpdateState.UpToDate -> checkIfDue(force = true, userInitiated = true)
            is UpdateState.Available -> launchDownload(current, activity)
            is UpdateState.ReadyToInstall -> launchInstall(current, onNeedsPermission)
            is UpdateState.NeedsInstallPermission -> handlePermissionRetry(current, onNeedsPermission)
            is UpdateState.Error -> checkIfDue(force = true, userInitiated = true)
            is UpdateState.Checking, is UpdateState.Downloading, is UpdateState.Installing -> Unit
        }
    }

    override fun close() {
        activeJob?.cancel()
        activeJob = null
        backend.close()
    }

    private fun checkIfDue(
        force: Boolean,
        userInitiated: Boolean,
    ) {
        val current = _state.value
        if (!canRunCheck(current, force)) return
        val now = clockMs()
        if (!force && lastCheckMs != Long.MIN_VALUE && now - lastCheckMs < checkIntervalMs) {
            return
        }
        lastCheckMs = now
        activeJob?.cancel()
        activeJob =
            scope.launch {
                _state.value = UpdateState.Checking(userInitiated = userInitiated)
                try {
                    val result = backend.check(forcedFloor = isForcedFloor(), userInitiated = userInitiated)
                    if (result is UpdateState.ReadyToInstall) {
                        lastReadyToInstall = result
                    }
                    _state.value = result
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Throwable) {
                    _state.value =
                        if (userInitiated) {
                            UpdateState.Error(problemOf(error), retryable = true, userVisibleOnHome = false)
                        } else {
                            UpdateState.Idle
                        }
                }
            }
    }

    private fun canRunCheck(
        current: UpdateState,
        force: Boolean,
    ): Boolean =
        when (current) {
            UpdateState.Idle,
            is UpdateState.UpToDate,
            is UpdateState.Available,
            is UpdateState.Error,
            -> true
            is UpdateState.Downloading -> force && backend.source == UpdateChannelSource.PlayStore
            is UpdateState.Checking,
            is UpdateState.ReadyToInstall,
            is UpdateState.Installing,
            is UpdateState.NeedsInstallPermission,
            -> false
        }
    }

    private fun launchDownload(
        available: UpdateState.Available,
        activity: Activity?,
    ) {
        activeJob?.cancel()
        activeJob =
            scope.launch {
                if (available.source == UpdateChannelSource.Direct) {
                    _state.value =
                        UpdateState.Downloading(
                            progress = 0f,
                            bytesRead = 0L,
                            totalBytes = available.sizeBytes,
                            version = available.version,
                            source = available.source,
                        )
                }
                try {
                    val next =
                        backend.download(available, activity) { progress ->
                            _state.value = progress
                        }
                    if (next is UpdateState.ReadyToInstall) {
                        lastReadyToInstall = next
                    }
                    _state.value = next
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Throwable) {
                    _state.value =
                        UpdateState.Error(
                            message = problemOf(error),
                            retryable = true,
                            userVisibleOnHome = true,
                        )
                }
            }
    }

    private fun launchInstall(
        ready: UpdateState.ReadyToInstall,
        onNeedsPermission: (Intent) -> Unit,
    ) {
        lastReadyToInstall = ready
        if (ready.source == UpdateChannelSource.Direct && !backend.canRequestPackageInstalls()) {
            val path = ready.apkPath
            val intent = backend.unknownSourcesIntent()
            if (path != null && intent != null) {
                _state.value =
                    UpdateState.NeedsInstallPermission(
                        version = ready.version,
                        versionCode = ready.versionCode,
                        apkPath = path,
                    )
                onNeedsPermission(intent)
                return
            }
        }
        activeJob?.cancel()
        activeJob =
            scope.launch {
                _state.value = UpdateState.Installing(version = ready.version, source = ready.source)
                try {
                    val next = backend.install(ready)
                    if (next is UpdateState.ReadyToInstall) {
                        lastReadyToInstall = next
                    }
                    _state.value = next
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Throwable) {
                    _state.value =
                        UpdateState.Error(
                            message = problemOf(error),
                            retryable = true,
                            userVisibleOnHome = true,
                        )
                }
            }
    }

    private fun handlePermissionRetry(
        pending: UpdateState.NeedsInstallPermission,
        onNeedsPermission: (Intent) -> Unit,
    ) {
        val ready =
            UpdateState.ReadyToInstall(
                version = pending.version,
                versionCode = pending.versionCode,
                source = backend.source,
                apkPath = pending.apkPath,
            )
        if (backend.canRequestPackageInstalls()) {
            launchInstall(ready, onNeedsPermission)
        } else {
            backend.unknownSourcesIntent()?.let(onNeedsPermission)
        }
    }

    private fun resumeAfterInstallPermission(pending: UpdateState.NeedsInstallPermission) {
        val ready =
            UpdateState.ReadyToInstall(
                version = pending.version,
                versionCode = pending.versionCode,
                source = backend.source,
                apkPath = pending.apkPath,
            )
        lastReadyToInstall = ready
        if (backend.canRequestPackageInstalls()) {
            launchInstall(ready) {}
        } else {
            _state.value = ready
        }
    }

    companion object {
        const val FOREGROUND_CHECK_INTERVAL_MS = 30L * 60L * 1_000L
    }
}

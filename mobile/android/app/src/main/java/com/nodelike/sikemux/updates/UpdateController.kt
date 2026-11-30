package com.nodelike.sikemux.updates

import android.app.Activity
import com.nodelike.sikemux.core.RelayDirectory
import com.nodelike.sikemux.core.problemOf
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import java.io.Closeable
import java.io.File

class UpdateController(
    private val playUpdater: PlayUpdater,
    private val nightlyUpdater: NightlyUpdater,
    private val apkInstaller: ApkInstaller,
    private val relayDirectory: RelayDirectory,
    private val scope: CoroutineScope,
    private val checkIntervalMs: Long = FOREGROUND_CHECK_INTERVAL_MS,
    private val clockMs: () -> Long = System::currentTimeMillis,
) : Closeable {
    private val _state = MutableStateFlow<UpdateState>(UpdateState.Idle)
    val state: StateFlow<UpdateState> = _state.asStateFlow()

    private var lastCheckMs: Long = Long.MIN_VALUE
    private var activeJob: Job? = null

    fun onColdStart() {
        checkIfDue(force = true, userInitiated = false)
    }

    fun onForegroundResume() {
        checkIfDue(force = false, userInitiated = false)
    }

    fun checkNow() {
        checkIfDue(force = true, userInitiated = true)
    }

    fun onPlayStateChanged(next: UpdateState) {
        _state.value = next
    }

    fun startDownloadOrInstall(
        activity: Activity? = null,
        onNeedsPermission: (android.content.Intent) -> Unit = { intent ->
            activity?.startActivity(intent)
        },
    ) {
        when (val current = _state.value) {
            is UpdateState.Available -> handleAvailableAction(current, activity)
            is UpdateState.ReadyToInstall -> handleInstallAction(current, onNeedsPermission)
            is UpdateState.Error -> checkIfDue(force = true, userInitiated = true)
            else -> Unit
        }
    }

    override fun close() {
        activeJob?.cancel()
        activeJob = null
        playUpdater.close()
    }

    private fun checkIfDue(
        force: Boolean,
        userInitiated: Boolean = false,
    ) {
        val current = _state.value
        if (current is UpdateState.Checking ||
            current is UpdateState.Downloading ||
            current is UpdateState.ReadyToInstall
        ) {
            return
        }
        val now = clockMs()
        if (!force && lastCheckMs != Long.MIN_VALUE && now - lastCheckMs < checkIntervalMs) {
            return
        }
        lastCheckMs = now
        activeJob?.cancel()
        activeJob =
            scope.launch {
                _state.value = UpdateState.Checking
                if (playUpdater.isAvailable) {
                    checkPlay()
                } else {
                    checkNightly(userInitiated)
                }
            }
    }

    private suspend fun checkPlay() {
        val result = playUpdater.check()
        if (result == null) {
            _state.value = UpdateState.Idle
            return
        }
        val mandatory = relayDirectory.updateRequired.value != null
        _state.value =
            when {
                result.downloaded ->
                    UpdateState.ReadyToInstall(
                        version = result.versionCode.toString(),
                        source = UpdateChannelSource.PlayStore,
                    )
                result.available ->
                    UpdateState.Available(
                        version = result.versionCode.toString(),
                        versionCode = result.versionCode,
                        notes = "",
                        source = UpdateChannelSource.PlayStore,
                        mandatory = mandatory,
                    )
                else -> UpdateState.Idle
            }
    }

    private suspend fun checkNightly(userInitiated: Boolean) {
        try {
            val forcedFloor = relayDirectory.updateRequired.value != null
            when (val decision = nightlyUpdater.check()) {
                is CandidateDecision.UpdateAvailable -> {
                    _state.value =
                        UpdateState.Available(
                            version = decision.release.version,
                            versionCode = decision.release.versionCode,
                            notes = decision.release.notes,
                            source = UpdateChannelSource.NightlyDirect,
                            mandatory = decision.mandatory || forcedFloor,
                            release = decision.release,
                        )
                }
                CandidateDecision.UpToDate,
                is CandidateDecision.DowngradeRejected,
                -> _state.value = UpdateState.Idle
                is CandidateDecision.InvalidMetadata ->
                    _state.value =
                        if (userInitiated) UpdateState.Error(decision.reason, retryable = true) else UpdateState.Idle
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Throwable) {
            _state.value =
                if (userInitiated) UpdateState.Error(problemOf(error), retryable = true) else UpdateState.Idle
        }
    }

    private fun handleAvailableAction(
        available: UpdateState.Available,
        activity: Activity?,
    ) {
        if (available.source == UpdateChannelSource.PlayStore) {
            if (activity != null) {
                playUpdater.startUpdateFlow(activity, mandatory = available.mandatory)
            }
            return
        }
        val release = available.release ?: return
        activeJob?.cancel()
        activeJob =
            scope.launch {
                _state.value =
                    UpdateState.Downloading(
                        progress = 0f,
                        bytesRead = 0L,
                        totalBytes = release.sizeBytes,
                        version = release.version,
                        source = UpdateChannelSource.NightlyDirect,
                    )
                try {
                    val apk =
                        nightlyUpdater.downloadAndVerify(release) { read, total ->
                            val progress = if (total > 0L) (read.toFloat() / total.toFloat()).coerceIn(0f, 1f) else 0f
                            _state.value =
                                UpdateState.Downloading(
                                    progress = progress,
                                    bytesRead = read,
                                    totalBytes = total,
                                    version = release.version,
                                    source = UpdateChannelSource.NightlyDirect,
                                )
                        }
                    _state.value =
                        UpdateState.ReadyToInstall(
                            version = release.version,
                            source = UpdateChannelSource.NightlyDirect,
                            apkPath = apk.absolutePath,
                        )
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Throwable) {
                    _state.value = UpdateState.Error(problemOf(error), retryable = true)
                }
            }
    }

    private fun handleInstallAction(
        ready: UpdateState.ReadyToInstall,
        onNeedsPermission: (android.content.Intent) -> Unit,
    ) {
        if (ready.source == UpdateChannelSource.PlayStore) {
            playUpdater.completeFlexibleUpdate()
            return
        }
        val path = ready.apkPath ?: return
        activeJob?.cancel()
        activeJob =
            scope.launch {
                when (val result = apkInstaller.install(File(path))) {
                    ApkInstallResult.SessionCommitted,
                    ApkInstallResult.FallbackLaunched,
                    -> Unit
                    is ApkInstallResult.NeedsInstallPermission -> onNeedsPermission(result.settingsIntent)
                    is ApkInstallResult.Failed -> _state.value = UpdateState.Error(result.message, retryable = true)
                }
            }
    }

    companion object {
        const val FOREGROUND_CHECK_INTERVAL_MS = 15L * 60L * 1_000L
    }
}

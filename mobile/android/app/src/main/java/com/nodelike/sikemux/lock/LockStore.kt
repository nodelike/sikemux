package com.nodelike.sikemux.lock

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.KeyValueVault
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.PBEKeySpec

@Immutable
enum class LockPhase {
    Open,
    Covered,
    Locked,
}

@Immutable
data class LockState(
    val phase: LockPhase = LockPhase.Locked,
    val asking: Boolean = false,
    val on: Boolean = false,
    val opened: Boolean = false,
    val hasPasscode: Boolean = false,
    val failedAttempts: Int = 0,
    val lockoutUntilMs: Long = 0L,
) {
    val isOpen: Boolean get() = phase == LockPhase.Open

    fun remainingLockoutMs(nowMs: Long): Long = (lockoutUntilMs - nowMs).coerceAtLeast(0L)
}

@Immutable
sealed interface PasscodeVerifyResult {
    data object Unlocked : PasscodeVerifyResult

    data class Invalid(val remainingBeforeLockout: Int) : PasscodeVerifyResult

    data class LockedOut(val retryAfterMs: Long) : PasscodeVerifyResult
}

@Stable
class LockStore(
    private val vault: KeyValueVault,
    private val gracePeriodMs: Long = DEFAULT_GRACE_MS,
    private val clockMs: () -> Long = System::currentTimeMillis,
    initialActive: Boolean = true,
    private val showcaseBypass: Boolean = false,
) {
    private var locked: Boolean = !showcaseBypass
    private var signedIn: Boolean? = null
    private var leftAtMs: Long? = null
    private var appActive: Boolean = initialActive
    private var lockoutStep: Int = 0

    private val _state = MutableStateFlow(initialState(initialActive))
    val state: StateFlow<LockState> = _state.asStateFlow()

    private fun initialState(active: Boolean): LockState {
        if (showcaseBypass) {
            return LockState(phase = LockPhase.Open, on = false, opened = true)
        }
        val enabled = readLockFlag() ?: true
        val hasPasscode = readPasscodeRecord() != null
        return LockState(
            phase = if (active) LockPhase.Locked else LockPhase.Covered,
            on = enabled,
            opened = false,
            hasPasscode = hasPasscode,
        )
    }

    fun followSignedIn(accountSignedIn: Boolean) {
        if (accountSignedIn == signedIn) return
        val launched = signedIn == null
        signedIn = accountSignedIn
        if (launched && !showcaseBypass) {
            val enabled = readLockFlag() ?: _state.value.on
            _state.value = _state.value.copy(on = enabled, hasPasscode = readPasscodeRecord() != null)
        }
        if (accountSignedIn && launched && _state.value.on) return
        openApp()
    }

    fun bypassForShowcase() {
        locked = false
        leftAtMs = null
        signedIn = true
        _state.value = LockState(phase = LockPhase.Open, on = false, opened = true)
    }

    /** Whether the app would ask to be unlocked if it opened this moment. */
    fun isLockedNow(): Boolean {
        val away = leftAtMs?.let { clockMs() - it } ?: 0L
        return _state.value.on && (locked || (signedIn == true && away >= gracePeriodMs))
    }

    suspend fun whenOpen() {
        if (_state.value.isOpen) return
        _state.first { it.isOpen }
    }

    fun onAppInactive() {
        appActive = false
        val current = _state.value
        if (current.asking || !current.on) return
        if (!locked) {
            _state.value = current.copy(phase = LockPhase.Covered)
        }
    }

    fun onAppBackground() {
        appActive = false
        val current = _state.value
        if (current.asking || !current.on) return
        if (leftAtMs == null) leftAtMs = clockMs()
        if (!locked) {
            _state.value = current.copy(phase = LockPhase.Covered)
        }
    }

    fun onAppForeground(): Boolean {
        appActive = true
        val current = _state.value
        if (current.asking || !current.on) return false
        val departed = leftAtMs
        leftAtMs = null
        if (signedIn == true && departed != null && clockMs() - departed >= gracePeriodMs) {
            locked = true
        }
        if (!locked) {
            _state.value = current.copy(phase = LockPhase.Open)
            return false
        }
        _state.value = current.copy(phase = LockPhase.Locked)
        return departed != null
    }

    fun beginBiometricPrompt(): Boolean {
        val current = _state.value
        if (!locked || current.asking || !appActive) return false
        _state.value = current.copy(asking = true)
        return true
    }

    fun onBiometricSucceeded() {
        openApp()
    }

    fun onBiometricUnavailable() {
        if (_state.value.hasPasscode) {
            _state.value = _state.value.copy(phase = LockPhase.Locked, asking = false)
        } else {
            openApp()
        }
    }

    fun onBiometricFailed() {
        _state.value = _state.value.copy(phase = LockPhase.Locked, asking = false)
    }

    fun setEnabled(enabled: Boolean): String? {
        return try {
            if (enabled) {
                vault.write(LOCK_FLAG_KEY, "on")
            } else {
                vault.delete(LOCK_FLAG_KEY)
            }
            _state.value =
                _state.value.copy(
                    on = enabled,
                    asking = false,
                    phase = if (!enabled) LockPhase.Open else _state.value.phase,
                )
            if (!enabled) {
                locked = false
                leftAtMs = null
            }
            null
        } catch (error: Exception) {
            error.message ?: "Could not save lock setting."
        }
    }

    fun setPasscode(passcode: String) {
        require(passcode.length in MIN_PASSCODE_LEN..MAX_PASSCODE_LEN) {
            "Passcode must be $MIN_PASSCODE_LEN..$MAX_PASSCODE_LEN characters"
        }
        val salt = ByteArray(SALT_BYTES).also(SecureRandom()::nextBytes)
        val derived = derivePasscodeHash(passcode, salt)
        val encoded =
            "${Base64.getEncoder().encodeToString(salt)}:${Base64.getEncoder().encodeToString(derived)}"
        vault.write(PASSCODE_HASH_KEY, encoded)
        lockoutStep = 0
        _state.value = _state.value.copy(hasPasscode = true, failedAttempts = 0, lockoutUntilMs = 0L)
    }

    fun clearPasscode() {
        vault.delete(PASSCODE_HASH_KEY)
        lockoutStep = 0
        _state.value = _state.value.copy(hasPasscode = false, failedAttempts = 0, lockoutUntilMs = 0L)
    }

    fun verifyPasscode(candidate: String): PasscodeVerifyResult {
        val now = clockMs()
        val current = _state.value
        val remainingLock = current.remainingLockoutMs(now)
        if (remainingLock > 0L) {
            return PasscodeVerifyResult.LockedOut(remainingLock)
        }
        val stored = readPasscodeRecord() ?: return PasscodeVerifyResult.Invalid(0)
        val actual = derivePasscodeHash(candidate, stored.first)
        if (MessageDigest.isEqual(actual, stored.second)) {
            openApp()
            return PasscodeVerifyResult.Unlocked
        }
        val attempts = current.failedAttempts + 1
        if (attempts >= MAX_ATTEMPTS_BEFORE_LOCKOUT) {
            val backoffMs = lockoutDurationMs(lockoutStep)
            lockoutStep += 1
            val until = now + backoffMs
            _state.value = current.copy(failedAttempts = 0, lockoutUntilMs = until)
            return PasscodeVerifyResult.LockedOut(backoffMs)
        }
        _state.value = current.copy(failedAttempts = attempts)
        return PasscodeVerifyResult.Invalid(MAX_ATTEMPTS_BEFORE_LOCKOUT - attempts)
    }

    private fun openApp() {
        locked = false
        leftAtMs = null
        lockoutStep = 0
        val current = _state.value
        val nextPhase = if (appActive || !current.on) LockPhase.Open else LockPhase.Covered
        _state.value =
            current.copy(
                phase = nextPhase,
                asking = false,
                opened = true,
                failedAttempts = 0,
                lockoutUntilMs = 0L,
            )
    }

    private fun readLockFlag(): Boolean? =
        try {
            vault.read(LOCK_FLAG_KEY) == "on"
        } catch (_: Exception) {
            null
        }

    private fun readPasscodeRecord(): Pair<ByteArray, ByteArray>? {
        val raw = runCatching { vault.read(PASSCODE_HASH_KEY) }.getOrNull() ?: return null
        val parts = raw.split(':', limit = 2)
        if (parts.size != 2) return null
        val salt = runCatching { Base64.getDecoder().decode(parts[0]) }.getOrNull() ?: return null
        val hash = runCatching { Base64.getDecoder().decode(parts[1]) }.getOrNull() ?: return null
        return if (salt.size == SALT_BYTES && hash.size == HASH_BYTES) salt to hash else null
    }

    private fun derivePasscodeHash(
        passcode: String,
        salt: ByteArray,
    ): ByteArray {
        val spec = PBEKeySpec(passcode.toCharArray(), salt, PBKDF2_ITERATIONS, HASH_BYTES * 8)
        return try {
            SecretKeyFactory.getInstance(PBKDF2_ALGORITHM).generateSecret(spec).encoded
        } finally {
            spec.clearPassword()
        }
    }

    private fun lockoutDurationMs(step: Int): Long {
        val multiplier = 1L shl step.coerceAtMost(4)
        return (BASE_LOCKOUT_MS * multiplier).coerceAtMost(MAX_LOCKOUT_MS)
    }

    companion object {
        const val DEFAULT_GRACE_MS = 60_000L
        const val MIN_PASSCODE_LEN = 4
        const val MAX_PASSCODE_LEN = 8
        const val PASSCODE_DIGITS = 6
        const val MAX_ATTEMPTS_BEFORE_LOCKOUT = 5
        const val BASE_LOCKOUT_MS = 30_000L
        const val MAX_LOCKOUT_MS = 300_000L

        private const val LOCK_FLAG_KEY = "sikemux.lock"
        private const val PASSCODE_HASH_KEY = "sikemux.lock.passcode"
        private const val SALT_BYTES = 16
        private const val HASH_BYTES = 32
        private const val PBKDF2_ITERATIONS = 100_000
        private const val PBKDF2_ALGORITHM = "PBKDF2WithHmacSHA256"
    }
}

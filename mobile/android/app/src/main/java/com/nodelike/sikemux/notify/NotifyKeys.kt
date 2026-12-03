package com.nodelike.sikemux.notify

import android.content.Context
import android.content.SharedPreferences
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import androidx.core.content.edit
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.SecureRandom
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

// The notification key this phone gave each host, kept apart from the phone's own key: it only reads
// notifications, so a push arriving on a locked phone can still open it. Each is wrapped by an Android Keystore key.
class NotifyKeys(
    context: Context,
) {
    private val prefs: SharedPreferences = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)

    var phone: String?
        get() = prefs.getString(PHONE, null)
        set(value) = prefs.edit { putString(PHONE, value) }

    fun put(key: HostKey) =
        prefs.edit(commit = true) {
            putString(HOST + key.host, entry(key.keyId, wrap(key.key)))
            remove(UNREADABLE + key.host)
        }

    // The host's key, unless a push showed the host no longer seals with it.
    fun get(host: String): HostKey? {
        if (prefs.getBoolean(UNREADABLE + host, false)) return null
        return read(host, prefs.getString(HOST + host, null) ?: return null)
    }

    // The key this phone gave `host`, or a new one when it has none or the host's last push would not open with it.
    fun forHost(host: String): HostKey = get(host) ?: made(host).also(::put)

    fun all(): List<HostKey> =
        prefs.all.mapNotNull { (name, value) ->
            if (name.startsWith(HOST) && value is String) read(name.removePrefix(HOST), value) else null
        }

    fun unreadable(host: String) = prefs.edit { putBoolean(UNREADABLE + host, true) }

    fun remove(host: String) =
        prefs.edit(commit = true) {
            remove(HOST + host)
            remove(UNREADABLE + host)
        }

    fun clear() = prefs.edit(commit = true) { clear() }

    private fun read(
        host: String,
        stored: String,
    ): HostKey? {
        val (keyId, wrapped) = parseEntry(stored) ?: return null
        return try {
            HostKey(host, keyId, unwrap(wrapped))
        } catch (_: GeneralSecurityException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    private fun wrapping(): SecretKey =
        synchronized(LOCK) {
            val store = KeyStore.getInstance(KEYSTORE).apply { load(null) }
            (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
            val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE)
            generator.init(
                KeyGenParameterSpec
                    .Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(KEY_BITS)
                    .build(),
            )
            generator.generateKey()
        }

    private fun wrap(key: ByteArray): String {
        val cipher = Cipher.getInstance(GCM)
        cipher.init(Cipher.ENCRYPT_MODE, wrapping())
        return Base64.getEncoder().encodeToString(cipher.iv + cipher.doFinal(key))
    }

    private fun unwrap(wrapped: String): ByteArray {
        val bytes = Base64.getDecoder().decode(wrapped)
        val cipher = Cipher.getInstance(GCM)
        cipher.init(Cipher.DECRYPT_MODE, wrapping(), GCMParameterSpec(TAG_BITS, bytes, 0, IV_BYTES))
        return cipher.doFinal(bytes, IV_BYTES, bytes.size - IV_BYTES)
    }

    companion object {
        private val LOCK = Any()
        private const val FILE = "sikemux-notify"
        private const val KEYSTORE = "AndroidKeyStore"
        private const val ALIAS = "sikemux-notify"
        private const val GCM = "AES/GCM/NoPadding"
        private const val KEY_BITS = 256
        private const val TAG_BITS = 128
        private const val IV_BYTES = 12
        private const val KEY_BYTES = 32
        private const val PHONE = "phone"
        private const val HOST = "host:"
        private const val UNREADABLE = "unreadable:"

        fun entry(
            keyId: Long,
            wrapped: String,
        ): String = "$keyId:$wrapped"

        // The key id and the wrapped key stored for a host, or null for anything [entry] did not write.
        fun parseEntry(stored: String): Pair<Long, String>? {
            val (keyId, wrapped) = stored.split(':', limit = 2).takeIf { it.size == 2 } ?: return null
            return Pair(keyId.toLongOrNull() ?: return null, wrapped.takeIf { it.isNotEmpty() } ?: return null)
        }

        fun made(
            host: String,
            random: SecureRandom = SecureRandom(),
        ): HostKey =
            HostKey(
                host,
                random.nextInt().toLong() and 0xffffffffL,
                ByteArray(KEY_BYTES).also(random::nextBytes),
            )
    }
}

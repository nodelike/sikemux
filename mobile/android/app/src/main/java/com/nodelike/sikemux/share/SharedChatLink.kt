package com.nodelike.sikemux.share

import androidx.compose.runtime.Immutable
import java.security.SecureRandom
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

@Immutable
class SharedChatLink private constructor(
    val id: String,
    val key: String,
    private val secretBytes: ByteArray,
) {
    private val aad: ByteArray = "sikemux-share|v1|$id".toByteArray(Charsets.UTF_8)

    val viewerProof: String by lazy {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(secretBytes, "HmacSHA256"))
        val digest = mac.doFinal("sikemux-share-viewer|v1|$id".toByteArray(Charsets.UTF_8))
        encodeBase64Url(digest)
    }

    fun open(sealed: String): String? {
        val combined = decodeBase64Url(sealed) ?: return null
        if (combined.size < NONCE_BYTES + TAG_BYTES) return null
        return runCatching {
            val nonce = combined.copyOfRange(0, NONCE_BYTES)
            val cipherText = combined.copyOfRange(NONCE_BYTES, combined.size)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, SecretKeySpec(secretBytes, "AES"), GCMParameterSpec(TAG_BITS, nonce))
            cipher.updateAAD(aad)
            String(cipher.doFinal(cipherText), Charsets.UTF_8)
        }.getOrNull()
    }

    fun seal(plainText: String): String? =
        runCatching {
            val nonce = ByteArray(NONCE_BYTES)
            random.nextBytes(nonce)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, SecretKeySpec(secretBytes, "AES"), GCMParameterSpec(TAG_BITS, nonce))
            cipher.updateAAD(aad)
            val encrypted = cipher.doFinal(plainText.toByteArray(Charsets.UTF_8))
            val combined = ByteArray(NONCE_BYTES + encrypted.size)
            System.arraycopy(nonce, 0, combined, 0, NONCE_BYTES)
            System.arraycopy(encrypted, 0, combined, NONCE_BYTES, encrypted.size)
            encodeBase64Url(combined)
        }.getOrNull()

    override fun equals(other: Any?): Boolean = other is SharedChatLink && id == other.id && key == other.key

    override fun hashCode(): Int = id.hashCode()

    companion object {
        private val ID_REGEX = Regex("""^[A-Za-z0-9_-]{22}$""")
        private val KEY_REGEX = Regex("""^[A-Za-z0-9_-]{43}$""")
        private const val KEY_BYTES = 32
        private const val NONCE_BYTES = 12
        private const val TAG_BYTES = 16
        private const val TAG_BITS = 128
        private val random = SecureRandom()

        fun parse(
            id: String,
            key: String?,
        ): SharedChatLink? {
            if (key == null || !ID_REGEX.matches(id) || !KEY_REGEX.matches(key)) return null
            val bytes = decodeBase64Url(key) ?: return null
            if (bytes.size != KEY_BYTES) return null
            return SharedChatLink(id = id, key = key, secretBytes = bytes)
        }

        private fun encodeBase64Url(bytes: ByteArray): String =
            Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)

        private fun decodeBase64Url(raw: String): ByteArray? =
            runCatching { Base64.getUrlDecoder().decode(raw) }.getOrNull()
    }
}

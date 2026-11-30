package com.nodelike.sikemux.auth

import kotlinx.serialization.KSerializer
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder

interface WireValue {
    val wire: String
}

open class WireEnumSerializer<T>(
    name: String,
    private val values: List<T>,
    private val unknown: T,
) : KSerializer<T> where T : Enum<T>, T : WireValue {
    override val descriptor: SerialDescriptor = PrimitiveSerialDescriptor(name, PrimitiveKind.STRING)

    override fun deserialize(decoder: Decoder): T {
        val raw = decoder.decodeString()
        return values.firstOrNull { it.wire == raw } ?: unknown
    }

    override fun serialize(
        encoder: Encoder,
        value: T,
    ) = encoder.encodeString(value.wire)
}

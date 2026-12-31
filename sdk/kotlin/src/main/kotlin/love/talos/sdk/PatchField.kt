package love.talos.sdk

import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder

/** A missing PATCH key leaves the value untouched. Value(null) sends an explicit JSON null. */
@Serializable(with = PatchFieldSerializer::class)
sealed interface PatchField<out T> {
    data object Omitted : PatchField<Nothing>
    data class Value<T>(val value: T) : PatchField<T>
}

internal class PatchFieldSerializer<T>(private val delegate: KSerializer<T>) : KSerializer<PatchField<T>> {
    override val descriptor = delegate.descriptor

    override fun serialize(encoder: Encoder, value: PatchField<T>) {
        // Omitted is the generated default, skipped by the SDK's JSON encoder.
        require(value is PatchField.Value)
        delegate.serialize(encoder, value.value)
    }

    override fun deserialize(decoder: Decoder) = PatchField.Value(delegate.deserialize(decoder))
}

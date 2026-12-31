package love.talos.sdk.generated

import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.*

/** Identifiers such as "false" are distinct from boolean flags. */
@Serializable(with = AgentConfigValue.Serializer::class)
sealed interface AgentConfigValue {
    data class Text(val value: String) : AgentConfigValue
    data class Flag(val value: Boolean) : AgentConfigValue

    object Serializer : KSerializer<AgentConfigValue> {
        override val descriptor = JsonPrimitive.serializer().descriptor

        override fun serialize(encoder: Encoder, value: AgentConfigValue) {
            when (value) {
                is Text -> encoder.encodeString(value.value)
                is Flag -> encoder.encodeBoolean(value.value)
            }
        }

        override fun deserialize(decoder: Decoder): AgentConfigValue {
            val value = JsonPrimitive.serializer().deserialize(decoder)
            if (value.isString) return Text(value.content)
            return Flag(value.booleanOrNull ?: throw SerializationException("Expected a string or boolean"))
        }
    }
}

/** Serde encodes unit actions as strings and edits as a single-key object. */
@Serializable(with = SwarmOwnerAction.Serializer::class)
sealed interface SwarmOwnerAction {
    data object Confirm : SwarmOwnerAction
    data object Reject : SwarmOwnerAction
    data object Cancel : SwarmOwnerAction
    class Edit(val plan: SwarmPlan) : SwarmOwnerAction

    object Serializer : KSerializer<SwarmOwnerAction> {
        override val descriptor = JsonElement.serializer().descriptor

        override fun serialize(encoder: Encoder, value: SwarmOwnerAction) {
            when (value) {
                Confirm -> encoder.encodeString("confirm")
                Reject -> encoder.encodeString("reject")
                Cancel -> encoder.encodeString("cancel")
                is Edit -> {
                    val json = encoder as JsonEncoder
                    json.encodeJsonElement(buildJsonObject { put("edit", json.json.encodeToJsonElement(value.plan)) })
                }
            }
        }

        override fun deserialize(decoder: Decoder): SwarmOwnerAction {
            val json = decoder as JsonDecoder
            return when (val value = json.decodeJsonElement()) {
                JsonPrimitive("confirm") -> Confirm
                JsonPrimitive("reject") -> Reject
                JsonPrimitive("cancel") -> Cancel
                is JsonObject -> {
                    val plan = value["edit"]?.takeIf { value.size == 1 }
                        ?: throw SerializationException("Expected an edit action")
                    Edit(json.json.decodeFromJsonElement<SwarmPlan>(plan))
                }
                else -> throw SerializationException("Unknown swarm action")
            }
        }
    }
}

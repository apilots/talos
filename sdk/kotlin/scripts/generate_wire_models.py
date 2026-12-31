"""Kotlin serialization models reachable from public RPC signatures."""

import json
import re


def enum_values(schema):
    # Schemars separates documented variants into multiple string enum branches.
    variants = schema.get("oneOf", [schema])
    if all(v.get("type") == "string" and v.get("enum") for v in variants):
        return [value for v in variants for value in v["enum"]]
    return []


def discriminator(schema):
    variants = schema.get("oneOf", [])
    if variants:
        for key in variants[0].get("properties", {}):
            tags = [v.get("properties", {}).get(key, {}).get("enum", []) for v in variants]
            if all(len(tag) == 1 and isinstance(tag[0], str) for tag in tags):
                values = [tag[0] for tag in tags]
                if len(set(values)) == len(values):
                    return key, values
    return None


def render_models(definitions, routes):
    patches = {row["requestType"] for row in routes if row["verb"] == "PATCH"}
    pending = {"LlmConfig"}
    generated = {}
    lines = ["", "class TypedGateway internal constructor(private val api: GatewayHttpBindings) {"]
    for row in routes:
        req, res = row["requestType"], row["resultType"]
        pending.add(res)
        args, body = "", "null"
        if req != "null":
            pending.add(req)
            args = f"params: {req}"
            body = "wire.encodeToJsonElement(params).jsonObject"
        lines += [f'    suspend fun {row["methodName"]}({args}): {res} =',
                  f'        api.call(GatewayOperation.{row["enumName"]}, {body}).read()']
    lines += ["}", ""]

    def field_type(spec):
        if "$ref" in spec:
            name = spec["$ref"].split("/")[-1]
            definition = definitions[name]
            # Mixed JSON shapes use the hand-written serializers in WireUnions.kt.
            if name in {"AgentConfigValue", "SwarmOwnerAction"}:
                if name == "SwarmOwnerAction":
                    pending.add("SwarmPlan")
                return name
            if "properties" in definition or discriminator(definition) or enum_values(definition):
                pending.add(name)
                return name
            return field_type(definition)
        for union in ("anyOf", "allOf"):
            choices = [v for v in spec.get(union, []) if v.get("type") != "null"]
            if len(choices) == 1:
                return field_type(choices[0])
        kind = spec.get("type")
        if isinstance(kind, list):
            kind = next((t for t in kind if t != "null"), None)
        if kind == "array":
            item = spec.get("items", {})
            return f"List<{field_type(item)}>" if isinstance(item, dict) else "JsonArray"
        if kind == "object":
            item = spec.get("additionalProperties")
            return f"Map<String, {field_type(item)}>" if isinstance(item, dict) else "JsonObject"
        return {"boolean": "Boolean", "integer": "Long", "number": "Double",
                "string": "String"}.get(kind, "JsonElement")

    def fields(schema, skip=None):
        for key, spec in schema.get("properties", {}).items():
            if key == skip:
                continue
            optional = key not in schema.get("required", [])
            nullable = "null" in spec.get("type", []) or any(
                v.get("type") == "null" for v in spec.get("anyOf", []))
            if optional and nullable and name in patches:
                yield f"val `{key}`: PatchField<{field_type(spec)}?> = PatchField.Omitted,"
            else:
                yield f"val `{key}`: {field_type(spec)}{'?' if nullable or optional else ''}{' = null' if optional else ''},"

    while pending:
        name = pending.pop()
        if name in generated:
            continue
        schema = definitions[name]
        model = ["@Serializable"]
        if tagged := discriminator(schema):
            key, values = tagged
            model += [f'@JsonClassDiscriminator("{key}")', f"sealed interface {name} {{"]
            for value, variant in zip(values, schema["oneOf"]):
                label = value[0].upper() + value[1:]
                # A nested variant named Boolean or UserActionResponse would
                # otherwise turn its payload into a recursive reference.
                if label in definitions or label in {"Boolean", "String", "Long", "Double", "List", "Map"}:
                    label += "Variant"
                contents = list(fields(variant, key))
                model += ["    @Serializable", f'    @SerialName("{value}")']
                if contents:
                    model += [f"    class `{label}`("] + ["        " + f for f in contents] + [f"    ) : {name}"]
                else:
                    model += [f"    object `{label}` : {name}"]
            model.append("}")
        elif values := enum_values(schema):
            model += [f"enum class {name} {{"]
            for value in values:
                label = re.sub(r"[^a-zA-Z0-9_]", "_", value)
                model.append(f'    @SerialName({json.dumps(value)}) `{label}`,')
            model.append("}")
        else:
            model += [f"class {name}("] + ["    " + f for f in fields(schema)] + [")"]
        generated[name] = model
    for name in sorted(generated):
        lines += generated[name] + [""]
    return lines

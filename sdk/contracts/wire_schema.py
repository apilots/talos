import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCHEMA = HERE.parents[1] / "talos-rs/crates/gateway/app-protocol/schemas/app-protocol.schema.json"


def wire_definitions():
    # Schemars emits Rust names for fields of some serde camelCase variants.
    definitions = json.loads(SCHEMA.read_text())["definitions"]
    for name, mapping in json.loads((HERE / "enum-fields.json").read_text()).items():
        for variant in definitions[name]["oneOf"]:
            if "properties" in variant:
                variant["properties"] = {mapping.get(k, k): v for k, v in variant["properties"].items()}
            if "required" in variant:
                variant["required"] = [mapping.get(k, k) for k in variant["required"]]
    return definitions

use prost_build::Module;
use prost_types::{
    field_descriptor_proto::{Label, Type},
    DescriptorProto,
};
use std::{env, fmt::Write as _, fs, path::PathBuf};

const BOXED_PATHS: &[&str] = &[
    // Box only the new carrier oneofs; existing business messages and wire fields stay unchanged.
    ".talos.agent.v1.SkillReply.reply.read",
    ".talos.agent.v1.PluginReply.reply",
    ".talos.agent.v1.PluginCommand.command",
    ".talos.agent.v1.EnvironmentCommand.command",
    ".talos.agent.v1.EnvironmentReply.reply",
    ".talos.agent.v1.ConfigCommand.command",
    ".talos.agent.v1.ConfigReply.reply",
    ".talos.agent.v1.DesktopCommand.command",
    ".talos.agent.v1.ManagedFileCommand.command",
    ".talos.agent.v1.ManagedFileReply.reply",
    ".talos.agent.v1.MemoryCommand.command",
    ".talos.agent.v1.MemoryReply.reply",
    ".talos.agent.v1.TalosResponse.result",
    ".talos.agent.v1.WorkerRpcCall.request",
    ".talos.agent.v1.WorkerRpcResult.response",
    // Keep the typed automation receipt from inflating its result enum.
    ".talos.agent.v1.SessionDeliveryResponse.result",
    ".talos.agent.v1.SessionDeliveryRequest.scope",
    ".talos.agent.v1.AutomationResponse.result",
    // Keep protocol oneof carriers small without changing their wire representation.
    ".talos.agent.v1.CompactSessionParams.body",
    ".talos.agent.v1.ConfigRead.value.llm",
    ".talos.agent.v1.ConfigRead.value.web_search",
    ".talos.agent.v1.ConfigUpdateParams.value.llm",
    ".talos.agent.v1.ConfigUpdateParams.value.web_search",
    ".talos.agent.v1.CreateNodeResponse.result",
    ".talos.agent.v1.GetNodeResponse.result",
    ".talos.agent.v1.PluginDefinition.value",
    ".talos.agent.v1.PluginInstallTarget.value",
    ".talos.agent.v1.PluginPrepareParams.change",
    ".talos.agent.v1.RunResponse.result",
    ".talos.agent.v1.StartParams.body",
    ".talos.agent.v1.SubmitInputParams.body",
    ".talos.agent.v1.AgentExecutionSettlement.state",
    ".talos.agent.v1.FormDreamMemoryResponse.result.formed",
];

// Public domain types whose Rust, JSON, schema and TS layouts equal the wire type.
const PUBLIC_MESSAGES: &[&str] = &[
    "SkillMetadata",
    "PluginMetadata",
    "SkillPlugin",
    "DynamicToolResult",
    "QuestionOption",
    "NodeNetworkInterface",
    "CompactionMetrics",
    "ToolExecutionMetrics",
    "SearchMatch",
    "Question",
    "ConfigDeleted",
    "ConfigReloaded",
    "AgentSessionCapabilities",
    "PreviewMetadata",
    "MemoryRecordSource",
    "GetNodeRequest",
    "RotateCredentialRequest",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto");
    let mut proto_paths = Vec::new();
    for dir in ["proto", "proto/common"] {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "proto") {
                proto_paths.push(path);
            }
        }
    }
    proto_paths.sort();
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let descriptor_path = out_dir.join("agent_pb_descriptor.bin");

    let mut config = prost_build::Config::new();
    config.file_descriptor_set_path(&descriptor_path);
    for boxed in BOXED_PATHS {
        config.boxed(*boxed);
    }
    for msg in PUBLIC_MESSAGES {
        config.type_attribute(
            format!(".talos.agent.v1.{msg}"),
            "#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, ts_rs::TS)]",
        );
    }
    config.type_attribute(
        ".talos.agent.v1.NodeNetworkInterface",
        "#[serde(rename_all = \"camelCase\", deny_unknown_fields)] #[ts(rename_all = \"camelCase\")]",
    );
    for field in ["display_name", "icon", "author", "version", "argument_hint"] {
        config.field_attribute(
            format!(".talos.agent.v1.SkillMetadata.{field}"),
            "#[serde(default)]",
        );
    }

    for (wire, public) in [
        ("CompactionMetrics", "ContextCompactionMetrics"),
        ("SearchMatch", "TalosToolSearchMatch"),
        ("Question", "QuestionParams"),
        ("ConfigDeleted", "ConfigDeleteResponse"),
        ("ConfigReloaded", "ConfigReloadResponse"),
        ("PreviewMetadata", "FilePreviewMetadata"),
        ("MemoryRecordSource", "MemorySourceInfo"),
    ] {
        config.type_attribute(
            format!(".talos.agent.v1.{wire}"),
            format!("#[schemars(rename = \"{public}\")] #[ts(rename = \"{public}\")]"),
        );
    }
    config.type_attribute(".talos.agent.v1.Question", "#[derive(Eq)]");
    config.type_attribute(
        ".talos.agent.v1.AgentSessionCapabilities",
        "#[serde(rename_all = \"camelCase\")]",
    );
    config.type_attribute(
        ".talos.agent.v1.PreviewMetadata",
        "#[serde(rename_all = \"camelCase\", deny_unknown_fields)]",
    );
    config.field_attribute(
        ".talos.agent.v1.PreviewMetadata.size_bytes",
        "#[ts(type = \"number\")]",
    );
    config.type_attribute(
        ".talos.agent.v1.MemoryRecordSource",
        "#[serde(rename_all = \"camelCase\")]",
    );
    for field in ["from_seq", "until_seq"] {
        config.field_attribute(
            format!(".talos.agent.v1.MemoryRecordSource.{field}"),
            "#[ts(type = \"number | null\")]",
        );
    }
    for msg in ["GetNodeRequest", "RotateCredentialRequest"] {
        config.type_attribute(
            format!(".talos.agent.v1.{msg}"),
            "#[serde(rename_all = \"camelCase\")] #[ts(rename_all = \"camelCase\")]",
        );
    }
    config.field_attribute(
        ".talos.agent.v1.RotateCredentialRequest.expires_at",
        "#[ts(type = \"number\")]",
    );
    config.type_attribute(
        ".talos.agent.v1.ToolExecutionMetrics",
        "#[serde(rename_all = \"camelCase\", deny_unknown_fields)]",
    );
    for field in ["queued_at_ms", "started_at_ms", "finished_at_ms"] {
        config.field_attribute(
            format!(".talos.agent.v1.ToolExecutionMetrics.{field}"),
            "#[ts(type = \"number | null\")]",
        );
    }
    for field in [
        "covers_from_seq",
        "covers_until_seq",
        "raw_tail_preferred_count",
        "raw_tail_backfilled_count",
        "working_context_input_messages",
        "working_context_compacted_messages",
        "working_context_preserved_recent_exchanges",
    ] {
        config.field_attribute(
            format!(".talos.agent.v1.CompactionMetrics.{field}"),
            "#[serde(default)] #[ts(type = \"number | null\")]",
        );
    }
    for field in ["column", "before", "after"] {
        config.field_attribute(
            format!(".talos.agent.v1.SearchMatch.{field}"),
            "#[serde(default)]",
        );
    }

    let fds = config.load_fds(&proto_paths, &["proto"])?;
    let sources: Vec<_> = proto_paths
        .iter()
        .map(|p| {
            p.strip_prefix("proto")
                .map(|name| name.to_string_lossy().replace('\\', "/"))
        })
        .collect::<Result<_, _>>()?;
    let mut helpers = format!("#[cfg(test)] const PROTO_SOURCES: &[&str] = &{sources:?};\n");
    for file in &fds.file {
        if file.package() == "talos.agent.v1" {
            for message in &file.message_type {
                emit_message_helpers(&mut helpers, message, file.package())?;
            }
        }
    }
    fs::write(out_dir.join("pb_helpers.rs"), helpers)?;

    #[cfg(feature = "grpc")]
    tonic_prost_build::configure()
        // agent-client owns channels; the generated Connect RPC owns this method name.
        .build_transport(false)
        .compile_fds_with_config(fds, config)?;
    #[cfg(not(feature = "grpc"))]
    config.compile_fds(fds)?;

    println!("cargo:descriptor_path={}", descriptor_path.display());
    println!("cargo:public_messages={}", PUBLIC_MESSAGES.join(","));
    println!("cargo:boxed_paths={}", BOXED_PATHS.join(","));
    Ok(())
}

fn rust_message(path: &str) -> String {
    let name = path
        .trim_start_matches('.')
        .trim_start_matches("talos.agent.v1.");
    match name.rsplit_once('.') {
        Some((parents, ty)) => format!("{}::{ty}", Module::from_protobuf_package_name(parents)),
        None => name.to_owned(),
    }
}

fn emit_message_helpers(out: &mut String, msg: &DescriptorProto, scope: &str) -> std::fmt::Result {
    if msg.options.as_ref().is_some_and(|o| o.map_entry()) {
        return Ok(());
    }
    let full = format!("{scope}.{}", msg.name());
    let ty = rust_message(&full);
    let mut body = String::new();
    let mut accessor = |name: &str, target: String, boxed: bool| -> std::fmt::Result {
        let ident = Module::from_protobuf_package_name(name);
        let (borrow, take) = if boxed {
            ("as_deref", ".map(|value| *value)")
        } else {
            ("as_ref", "")
        };
        let error = format!(r#"PbFieldNotFound {{ message: "{full}", field: "{name}" }}"#);
        writeln!(
            body,
            "    pub fn get_{name}(&self) -> Result<&{target}, PbFieldNotFound> {{
        self.{ident}.{borrow}().ok_or({error})
    }}
    pub fn take_{name}(self) -> Result<{target}, PbFieldNotFound> {{
        self.{ident}{take}.ok_or({error})
    }}"
        )
    };
    for field in &msg.field {
        if field.label() == Label::Optional
            && field.r#type() == Type::Message
            && (field.oneof_index.is_none() || field.proto3_optional())
        {
            let path = format!(".{full}.{}", field.name());
            accessor(
                field.name(),
                rust_message(field.type_name()),
                BOXED_PATHS.contains(&path.as_str()),
            )?;
        }
    }
    for (index, oneof) in msg.oneof_decl.iter().enumerate() {
        // A proto3 optional field has a synthetic oneof but no Rust enum.
        if msg
            .field
            .iter()
            .any(|f| f.oneof_index == Some(index as i32) && !f.proto3_optional())
        {
            let target = format!(
                "{}::{}",
                Module::from_protobuf_package_name(full.trim_start_matches("talos.agent.v1.")),
                to_pascal_ident(oneof.name())
            );
            accessor(oneof.name(), target, false)?;
        }
    }
    if !body.is_empty() {
        writeln!(out, "impl {ty} {{\n{body}}}")?;
    }
    for nested in &msg.nested_type {
        emit_message_helpers(out, nested, &full)?;
    }
    Ok(())
}

fn to_pascal_ident(s: &str) -> String {
    let mut out = String::new();
    let mut cap_next = true;
    for c in s.chars() {
        if c == '_' {
            cap_next = true;
        } else if cap_next {
            out.push(c.to_ascii_uppercase());
            cap_next = false;
        } else {
            out.push(c);
        }
    }
    out
}

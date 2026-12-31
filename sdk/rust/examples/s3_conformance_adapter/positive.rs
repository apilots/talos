//! Drive the same typed SDK operations as a remote client, in fixture order by wire name.
use std::collections::BTreeMap;
use std::{env, fs};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{from_value, to_value, Value};
use talos_sdk::{AppServerClient, GatewayClient, McpOAuthCallback};

use super::{connect_scoped, AdapterInput, AdapterOutput};

type ProbeResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) async fn run(origin: &str, input: &AdapterInput) -> AdapterOutput {
    let mut client = match connect_scoped(origin, input) {
        Ok(client) => client,
        Err(output) => return *output,
    };
    let result = run_cases(&mut client, origin, input).await;
    let _ = client.shutdown().await;
    match result {
        Ok(()) => AdapterOutput::ok(),
        Err(err) => AdapterOutput::error(
            "positive_operation_failed",
            err.to_string().replace(&input.bearer_token, "[REDACTED]"),
        ),
    }
}

#[derive(serde::Deserialize)]
struct Step {
    id: String,
    op: String,
    params: Value,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Cases {
    Independent(BTreeMap<String, Value>),
    Waves(Vec<Vec<Step>>),
}

async fn run_cases(
    client: &mut AppServerClient,
    origin: &str,
    input: &AdapterInput,
) -> ProbeResult<()> {
    let cases: Cases = serde_json::from_slice(&fs::read(env::var("TALOS_S3_CASES")?)?)?;
    let mut results = BTreeMap::new();
    match cases {
        Cases::Independent(operations) => {
            for (name, params) in operations {
                let result = invoke(client, &name, params)
                    .await
                    .map_err(|err| format!("{name}: {err}"))?;
                results.insert(name, result);
            }
        }
        Cases::Waves(waves) => {
            for wave in waves {
                let calls = wave.into_iter().map(|step| async move {
                    let mut scoped =
                        connect_scoped(origin, input).map_err(|_| "connection failed")?;
                    let result = invoke(&mut scoped, &step.op, step.params).await;
                    let _ = scoped.shutdown().await;
                    let value = result.map_err(|err| format!("{}: {err}", step.id))?;
                    Ok::<_, String>((step.id, value))
                });
                results.extend(futures_util::future::try_join_all(calls).await?);
            }
        }
    }
    fs::write(env::var("TALOS_S3_RESULTS")?, serde_json::to_vec(&results)?)?;
    Ok(())
}

// Local IPC and methods with separate SDK signatures have no generic unary call.
talos_app_protocol::gateway_method_policy! {
    probe_policy, unary;
    separate: Initialize, DesktopStreamOpen, DesktopStreamSend, DesktopStreamClose,
        DesktopComputerIdentity, DesktopComputerEnroll, AuthLogout, FileUpload,
        FileContent, ArtifactPublish;
}

macro_rules! call {
    (@policy separate $($unused:tt)*) => {
        Err("not a unary remote SDK operation".into())
    };
    (@policy unary $client:ident $method:ident null $params:ident) => {
        Ok(to_value($client.$method().await?)?)
    };
    (@policy unary $client:ident $method:ident obj $params:ident) => {
        Ok(to_value($client.$method(from_value($params)?).await?)?)
    };
}

macro_rules! define_rpc {
    ($(($variant:ident,$wire:literal,$method:ident,$req:ty,$res:ty,$attrs:tt,$kind:ident,$transfer:ident,$target:ident);)*) => {
        async fn rpc(client: &mut AppServerClient, name: &str, params: Value) -> ProbeResult<Value> {
            match name {
                $($wire => probe_policy!($variant, call, client $method $kind params),)*
                _ => Err("unknown SDK operation".into()),
            }
        }
    };
}
talos_app_protocol::gateway_api_manifest!(define_rpc);

async fn invoke(client: &mut AppServerClient, name: &str, params: Value) -> ProbeResult<Value> {
    match name {
        "file/upload" => {
            let upload: talos_app_protocol::requests::FileUploadParams = from_value(params)?;
            let bytes = STANDARD.decode(upload.data_base64)?;
            Ok(to_value(
                client.upload_file(upload.request, bytes.into()).await?,
            )?)
        }
        "file/content" => {
            let download = client.read_file_content(from_value(params)?).await?;
            Ok(to_value(talos_types::FileContentResponse {
                file: download.file,
                data_base64: STANDARD.encode(download.data),
            })?)
        }
        "auth/mcpOauthCallback" => {
            let url = client.mcp_oauth_callback_url(
                params["state"].as_str().ok_or("missing state")?,
                McpOAuthCallback::AuthorizationCode(params["code"].as_str().ok_or("missing code")?),
                None,
            )?;
            Ok(Value::String(url.into()))
        }
        "transfer/llmConfigRead" => Ok(to_value(client.get_llm().await?)?),
        "transfer/llmConfigWrite" => Ok(to_value(client.update_llm(&from_value(params)?).await?)?),
        "stream/desktop" => {
            let grant = from_value(rpc(client, "desktop/open", params).await?)?;
            let mut stream = client.connect_desktop(&grant).await?;
            let frame = stream
                .recv()
                .await?
                .ok_or("desktop closed before first frame")?;
            stream.close().await?;
            Ok(to_value(frame.as_ref())?)
        }
        _ => rpc(client, name, params).await,
    }
}

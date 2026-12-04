//! Exercises the product management protocol against the real embedded Worker.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::process::Stdio;
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::Command,
};

pub(crate) async fn run(binary: &str) -> Result<()> {
    let mut child = Command::new(binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .context("spawn personal Agent app-server")?;
    let mut input = child.stdin.take().context("app-server stdin")?;
    let mut output = BufReader::new(child.stdout.take().context("app-server stdout")?);
    request(&mut input, &mut output, 1, "initialize", json!({
        "client_info": {"name":"personal-agents-e2e", "version":env!("CARGO_PKG_VERSION"), "kind":"sdk"},
        "capabilities": {"protocol_version":talos_app_protocol::version::ProtocolVersion::CURRENT,
            "supports_server_requests":false, "supports_event_replay":true}
    })).await?;
    input
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n")
        .await?;
    let target = json!({"nodeId":"embedded", "agentId":format!("e2e-{}", uuid::Uuid::new_v4())});
    let created = request(
        &mut input,
        &mut output,
        2,
        "agent/create",
        json!({
            "agentRef":target, "name":"Review bot", "enabled":true, "description":"",
            "instructions":"Review code and tests.", "providerKind":"kernel",
            "avatar":{"type":"preset", "shape":"orbit", "color":"ink"}, "modelSelection":null
        }),
    )
    .await?;
    let saved = &created["agent"];
    let session = saved["summary"]["conversationSessionId"]
        .as_str()
        .with_context(|| format!("fixed Session ID missing from {created}"))?;
    ensure!(!session.is_empty(), "Agent did not receive a fixed Session");
    let mut edit = json!({
        "agentRef":target, "expectedDefinitionRevision":saved["definition"]["definitionRevision"],
        "expectedMetadataRevision":saved["summary"]["metadata"]["metadataRevision"],
        "name":"Updated bot", "enabled":true, "description":"", "instructions":"Use evidence.",
        "avatar":{"type":"preset", "shape":"clover", "color":"blue"}, "modelSelection":null
    });
    let updated = request(&mut input, &mut output, 3, "agent/update", edit.clone()).await?;
    // A second editor knows the current Worker revision but has stale presentation metadata.
    edit["expectedDefinitionRevision"] =
        updated["agent"]["definition"]["definitionRevision"].clone();
    edit["instructions"] = json!("Stale edit");
    let error = request(&mut input, &mut output, 8, "agent/update", edit)
        .await
        .expect_err("a stale metadata revision must reject the entire edit");
    ensure!(
        error
            .downcast_ref::<talos_sdk::TalosError>()
            .is_some_and(|error| error.is_code(talos_sdk::ErrorCode::Conflict)),
        "expected a revision conflict: {error}"
    );
    let read = request(
        &mut input,
        &mut output,
        4,
        "agent/read",
        json!({"agentRef":target}),
    )
    .await?;
    ensure!(
        read == updated["agent"],
        "updated definition and metadata did not round trip"
    );
    ensure!(
        read["summary"]["conversationSessionId"] == session,
        "edit changed the fixed Session"
    );
    let listed = request(
        &mut input,
        &mut output,
        5,
        "agent/list",
        json!({
            "nodeId":"embedded", "agentId":target["agentId"], "limit":1
        }),
    )
    .await?;
    ensure!(
        listed["data"] == json!([read["summary"]]),
        "catalog does not contain the saved Agent: {listed}"
    );
    let deleted = request(
        &mut input,
        &mut output,
        6,
        "agent/delete",
        json!({
            "agentRef":target, "expectedDefinitionRevision":read["definition"]["definitionRevision"]
        }),
    )
    .await?;
    ensure!(deleted["agentRef"] == target, "deleted another Agent");
    let listed = request(
        &mut input,
        &mut output,
        7,
        "agent/list",
        json!({
            "nodeId":"embedded", "agentId":target["agentId"], "limit":1
        }),
    )
    .await?;
    ensure!(
        listed["data"] == json!([]),
        "deleted Agent remains in catalog"
    );
    input.shutdown().await?;
    drop(input);
    ensure!(child.wait().await?.success(), "app-server shutdown failed");
    Ok(())
}

async fn request(
    input: &mut tokio::process::ChildStdin,
    output: &mut BufReader<tokio::process::ChildStdout>,
    id: u32,
    method: &str,
    params: Value,
) -> Result<Value> {
    input
        .write_all(
            format!(
                "{}\n",
                json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params})
            )
            .as_bytes(),
        )
        .await?;
    input.flush().await?;
    loop {
        let response = crate::read_message(output).await?;
        if response["id"] == id {
            ensure!(response.get("error").is_none(), "{method}: {response}");
            if response["result"]["status"] == "error" {
                let error: talos_sdk::ApiError =
                    serde_json::from_value(response["result"]["error"].clone())?;
                return Err(talos_sdk::TalosError::from(error).into());
            }
            ensure!(
                response["result"]["status"] == "success",
                "{method}: {response}"
            );
            return Ok(response["result"]["data"].clone());
        }
    }
}

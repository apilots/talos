//! Controlled one-Turn ACP fixture with a test-only board extension.
use super::*;
use serde_json::{json, Value};
use talos_types::swarm::{BoardPageRequest, BoardRequest};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

const FIXTURE: &str = "TALOS_TEST_ACP_FIXTURE";
const METHOD: &str = "_talos/board";

fn adapter() {
    use std::io::{stdin, stdout, Write};

    assert!(std::env::var_os(ROLE_SOCKET_ENV).is_none());
    let receive = || -> Value {
        let mut line = String::new();
        stdin().read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let mut output = stdout().lock();
    let mut send = |message: Value| {
        writeln!(output, "{message}").unwrap();
        output.flush().unwrap();
    };
    assert_eq!(receive()["method"], "initialize");
    send(json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}));
    assert_eq!(receive()["method"], "session/new");
    send(json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"fixture"}}));
    let prompt = receive();
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(prompt["params"]["sessionId"], "fixture");
    let post = json!({"post":{"clientRequestId":"acp-post","body":"ACP evidence",
        "expectedRevision":{"objectiveRevision":1,"planRevision":1}}});
    for (id, params) in [(4, post), (5, json!({"read":{}}))] {
        send(json!({"jsonrpc":"2.0","id":id,"method":METHOD,"params":params}));
        let reply = receive();
        assert_eq!(reply["id"], id);
        assert_eq!(
            reply["result"]["posts"],
            json!([{"seq":1,"sender":"member/reviewer","body":"ACP evidence"}])
        );
    }
    send(json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}));
}

#[tokio::test]
async fn dedicated_adapter_board_turn() {
    if std::env::var_os(FIXTURE).is_some() {
        return adapter();
    }
    timeout(Duration::from_secs(30), run_turn()).await.unwrap();
}

async fn run_turn() {
    let live = RoleScope {
        account_id: "account".into(),
        computer_id: "computer".into(),
        session_id: "private".into(),
        generation: 1,
        turn_id: "acp-turn".into(),
        task_id: "task".into(),
        revision: Revision {
            objective_revision: 1,
            plan_revision: 1,
        },
        role: Role::Member {
            member_id: "reviewer".into(),
            assignment_id: "assignment".into(),
        },
    };
    let turn = TurnGrant::issue(live.clone()).unwrap();
    let mut board = Board::new(&live);
    let dummy = SwarmRoleSocket::bind().unwrap();
    let mut child = isolated(&std::env::current_exe().unwrap(), dummy.path())
        .args([
            "--quiet",
            "--exact",
            "isolated::acp::dedicated_adapter_board_turn",
        ])
        .env_remove(ROLE_SOCKET_ENV)
        .env(FIXTURE, "1")
        .spawn()
        .unwrap();
    drop(dummy);
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap().take(65536)).lines();
    // Skip libtest's banner before the first JSON-RPC response.
    let mut receive = async || loop {
        let line = lines.next_line().await.unwrap().expect("adapter exited");
        if line.starts_with('{') {
            let message: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(message["jsonrpc"], "2.0");
            break message;
        }
    };
    for (id, method, params) in [
        (
            1,
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}}),
        ),
        (2, "session/new", json!({"cwd":"/","mcpServers":[]})),
        (
            3,
            "session/prompt",
            json!({"sessionId":"fixture","prompt":[{"type":"text","text":"Post and read"}]}),
        ),
    ] {
        let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        input
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
        if id != 3 {
            let reply = receive().await;
            assert_eq!(reply["id"], id);
            assert!(reply["result"].is_object());
        }
    }
    for id in [4, 5] {
        let request = receive().await;
        assert_eq!(request["id"], id);
        assert_eq!(request["method"], METHOD);
        let operation = serde_json::from_value(request["params"].clone()).unwrap();
        let post = match &operation {
            BoardRequest::Post(post) if id == 4 => Some(post),
            BoardRequest::Read(page) if id == 5 && page == &BoardPageRequest::default() => None,
            _ => panic!("unexpected fixture operation"),
        };
        let result = page(invoke(&mut board, &turn.grant(), &live, post).await);
        assert_eq!(result.posts[0].sender, "member/reviewer");
        let reply = json!({"jsonrpc":"2.0","id":id,"result":result});
        input
            .write_all(format!("{reply}\n").as_bytes())
            .await
            .unwrap();
    }
    assert_eq!(
        receive().await,
        json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}})
    );
    drop(turn);
    drop(input);
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success(), "{output:?}");
}

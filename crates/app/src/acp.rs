//! One ACP v1 conversation per project window. The UI owns the task driving
//! the stdio transport, so dropping it also stops an unresponsive agent.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use crate::mcp;
use acp::schema::ProtocolVersion;
use acp::schema::v1::{
    CancelNotification, ContentBlock, Implementation, InitializeRequest, NewSessionRequest,
    PermissionOptionKind, PromptRequest, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionId, SessionNotification,
    SessionUpdate, StopReason, TextContent,
};
use agent_client_protocol as acp;
use async_channel::{Receiver, Sender};
use futures::channel::oneshot;
use futures::future::{Either, select};

pub struct Prompt {
    pub text: String,
    pub cancel: oneshot::Receiver<()>,
    pub calls: Sender<mcp::Call>,
}

#[derive(Debug)]
pub enum Event {
    Ready(String),
    McpConnected(bool),
    Text(String),
    PermissionDenied,
    Finished(StopReason),
    Failed(String),
}

pub async fn run(
    command: String,
    root: PathBuf,
    prompts: Receiver<Prompt>,
    events: Sender<Event>,
    tools: bool,
) {
    let result = connect(&command, root, prompts, events.clone(), tools).await;
    let message = match result {
        Ok(()) => "Agent disconnected.".to_owned(),
        Err(err) if err.code == acp::ErrorCode::AuthRequired => {
            "Sign in to the agent outside Kuery, then reconnect.".to_owned()
        }
        Err(err) => format!("ACP connection failed. {err}"),
    };
    let _ = events.send(Event::Failed(message)).await;
}

async fn connect(
    command: &str,
    root: PathBuf,
    prompts: Receiver<Prompt>,
    events: Sender<Event>,
    tools: bool,
) -> acp::Result<()> {
    let agent = command.parse::<acp::AcpAgent>()?;
    let root = std::path::absolute(root).map_err(acp::Error::into_internal_error)?;
    let session = Arc::new(OnceLock::<SessionId>::new());
    let active = session.clone();
    let output = events.clone();
    let permissions = events.clone();
    let permission_session = session.clone();
    let handler = mcp::Handler::default();
    let approvals = handler.clone();
    acp::Client
        .builder()
        .on_receive_notification(
            async move |notification: SessionNotification, _| {
                if active.get() == Some(&notification.session_id)
                    && let SessionUpdate::AgentMessageChunk(chunk) = notification.update
                    && let ContentBlock::Text(text) = chunk.content
                {
                    let _ = output.send(Event::Text(text.text)).await;
                }
                Ok(())
            },
            acp::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _| {
                let fields = request.tool_call.fields;
                if tools
                    && permission_session.get() == Some(&request.session_id)
                    && let Some(once) = request
                        .options
                        .iter()
                        .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                    && let Some(name) = fields.name.as_deref().or(fields.title.as_deref())
                    && approvals
                        .ask_permission(name, fields.raw_input.as_ref())
                        .await
                {
                    return responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                            once.option_id.clone(),
                        )),
                    ));
                }
                let _ = permissions.send(Event::PermissionDenied).await;
                responder.respond(RequestPermissionResponse::new(
                    RequestPermissionOutcome::Cancelled,
                ))
            },
            acp::on_receive_request!(),
        )
        .connect_with(agent, async move |connection| {
            let init = connection
                .send_request(
                    InitializeRequest::new(ProtocolVersion::V1)
                        .client_info(Implementation::new("kuery", env!("CARGO_PKG_VERSION"))),
                )
                .block_task()
                .await?;
            if init.protocol_version != ProtocolVersion::V1 {
                return Err(acp::Error::new(
                    -32600,
                    "This agent does not support ACP v1.",
                ));
            }
            let name = init
                .agent_info
                .map(|info| info.title.unwrap_or(info.name))
                .unwrap_or_else(|| "ACP agent".into());
            let server = tools
                .then(|| mcp::Server::start(handler, events.clone()))
                .transpose()
                .map_err(acp::Error::into_internal_error)?;
            let servers = server.iter().map(|server| server.config.clone()).collect();
            let id = connection
                .send_request(NewSessionRequest::new(root).mcp_servers(servers))
                .block_task()
                .await?
                .session_id;
            let _ = session.set(id.clone());
            let _ = events.send(Event::Ready(name)).await;
            while let Either::Left((Ok(prompt), _)) = select(
                Box::pin(prompts.recv()),
                Box::pin(connection.incoming_closed()),
            )
            .await
            {
                if let Some(server) = &server {
                    server.set_turn(Some(prompt.calls));
                }
                let request = PromptRequest::new(
                    id.clone(),
                    vec![ContentBlock::Text(TextContent::new(prompt.text))],
                );
                let reply = connection.send_request(request).block_task();
                let response = match select(Box::pin(reply), prompt.cancel).await {
                    Either::Left((reply, _)) => reply?,
                    Either::Right((_, reply)) => {
                        if let Some(server) = &server {
                            server.set_turn(None);
                        }
                        connection.send_notification(CancelNotification::new(id.clone()))?;
                        // The original response ends the turn, even after cancellation.
                        reply.await?
                    }
                };
                if let Some(server) = &server {
                    server.set_turn(None);
                }
                let _ = events.send(Event::Finished(response.stop_reason)).await;
            }
            Ok(())
        })
        .await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires an installed ACP command in KUERY_TEST_ACP_COMMAND"]
    async fn acp_opens_a_session_with_an_installed_agent() {
        let command = std::env::var("KUERY_TEST_ACP_COMMAND").unwrap();
        let (_input, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(16);
        let worker = tokio::spawn(run(
            command,
            std::env::current_dir().unwrap(),
            requests,
            output,
            true,
        ));
        tokio::time::timeout(std::time::Duration::from_secs(25), async {
            let mut ready = false;
            let mut mcp = false;
            while !ready || !mcp {
                match events.recv().await.unwrap() {
                    Event::Ready(_) => ready = true,
                    Event::McpConnected(connected) => mcp = connected,
                    other => panic!("{other:?}"),
                }
            }
        })
        .await
        .expect("agent did not connect to the Kuery MCP server");
        worker.abort();
        let _ = worker.await;
    }

    // Exercise the wire protocol against a local process without a provider,
    // credentials or even a project on disk.
    const AGENT: &str = r#"
import json, sys
def read():
    return json.loads(input())
def send(**msg):
    print(json.dumps(dict(jsonrpc="2.0", **msg)), flush=True)
def chunk(text, session="chat", kind="agent_message_chunk"):
    send(method="session/update", params=dict(sessionId=session, update=dict(
        sessionUpdate=kind, content=dict(type="text", text=text))))
init = read()
assert init["method"] == "initialize" and init["params"]["protocolVersion"] == 1
send(id=init["id"], result=dict(protocolVersion=1, agentCapabilities={},
    agentInfo=dict(name="demo", version="1")))
new = read()
assert new["method"] == "session/new" and new["params"]["cwd"] == "/tmp"
assert not new["params"]["mcpServers"]
send(id=new["id"], result=dict(sessionId="chat"))
first = read()
assert first["method"] == "session/prompt"
assert first["params"]["prompt"] == [dict(type="text", text="SQL?")]
chunk("private", kind="agent_thought_chunk")
chunk("other", session="elsewhere")
chunk("SELECT ")
send(id=99, method="session/request_permission", params=dict(sessionId="chat",
    toolCall=dict(toolCallId="tool", title="Write"), options=[]))
assert read()["result"]["outcome"]["outcome"] == "cancelled"
chunk("1;")
send(id=first["id"], result=dict(stopReason="end_turn"))
second = read()
assert second["params"]["sessionId"] == "chat"
chunk("start")
stop = read()
assert stop["method"] == "session/cancel" and stop["params"]["sessionId"] == "chat"
send(id=second["id"], result=dict(stopReason="cancelled"))
sys.stdin.read()
"#;

    #[tokio::test]
    async fn mcp_is_advertised_and_only_serves_calls_during_a_prompt() {
        // The test harness replaces main(), so use the private transport
        // directly unless a built Kuery relay is provided for an end-to-end run.
        let agent = r#"
import json, os, socket, subprocess
def respond(request, **result):
    print(json.dumps(dict(jsonrpc="2.0", id=request["id"], result=result)), flush=True)
respond(json.loads(input()), protocolVersion=1, agentCapabilities={})
new = json.loads(input())
config, = new["params"]["mcpServers"]
assert config["name"] == "kuery" and config["args"] == ["--mcp-stdio"]
assert os.path.isabs(config["command"])
env = {x["name"]: x["value"] for x in config["env"]}
assert len(env) == 2
addr = ("127.0.0.1",int(env["KUERY_MCP_PORT"]))
with socket.create_connection(addr, 3) as invalid:
    invalid.sendall(b'!' * 64)
    assert not invalid.recv(1)
binary = os.getenv("KUERY_TEST_MCP_BINARY")
if binary:
    assert config["command"] == binary
    relay = subprocess.Popen([config["command"]] + config["args"], env=dict(os.environ, **env),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    reader, writer = relay.stdout, relay.stdin
else:
    conn = socket.create_connection(addr, 5)
    conn.sendall(env["KUERY_MCP_TOKEN"].encode())
    reader, writer = conn.makefile('r'), conn.makefile('w')
def rpc(method, id=None, **params):
    msg = dict(jsonrpc="2.0", method=method, params=params)
    if id: msg["id"] = id
    print(json.dumps(msg), file=writer, flush=True)
    if id:
        answer = json.loads(reader.readline())
        assert answer["id"] == id, answer
        return answer["result"]
init = rpc("initialize", 1, protocolVersion="2025-11-25", capabilities={}, clientInfo=dict(name="test",version="1"))
assert "tools" in init["capabilities"]
rpc("notifications/initialized")
tools = rpc("tools/list", 2)["tools"]
assert {t["name"] for t in tools} >= {"query_sql", "read_editor", "request_write"}
assert rpc("tools/call", 3, name="list_connections", arguments={})["isError"]
respond(new, sessionId="chat")
prompt = json.loads(input())
print(json.dumps(dict(jsonrpc="2.0", id=50, method="session/request_permission",
    params=dict(sessionId="chat", toolCall=dict(toolCallId="tool", title="mcp__kuery__query_sql"),
        options=[dict(optionId="once", name="Allow once", kind="allow_once")]))), flush=True)
approval = json.loads(input())
assert approval["result"]["outcome"] == dict(outcome="selected",optionId="once"), approval
reply = rpc("tools/call", 4, name="query_sql", arguments=dict(connection="local", sql="SELECT 1"))
assert reply["structuredContent"]["rows"] == [["1"]], reply
respond(prompt, stopReason="end_turn")
writer.close()
if binary: relay.wait(timeout=3)
input()
"#;
        let command = serde_json::json!({"command":"python3","args":["-c",agent]}).to_string();
        let (input, prompts) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(16);
        let worker = tokio::spawn(run(command, "/tmp".into(), prompts, output, true));
        let (calls, incoming) = async_channel::bounded(1);
        let (_stop, cancel) = oneshot::channel();
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            let connected = events.recv().await.unwrap();
            assert!(matches!(connected, Event::McpConnected(true)), "{connected:?}");
            let ready = events.recv().await.unwrap();
            assert!(matches!(ready, Event::Ready(_)), "{ready:?}");
            input.send(Prompt { text:"test".into(), cancel, calls }).await.unwrap();
            let permission = incoming.recv().await.unwrap();
            assert!(matches!(permission.operation, mcp::Operation::AgentPermission(_)));
            permission.reply.send(Ok(serde_json::json!({}))).unwrap();
            let call = incoming.recv().await.unwrap();
            assert_eq!(call.tool.as_deref(), Some("query_sql"));
            assert!(matches!(call.operation, mcp::Operation::QuerySql {connection, sql} if connection == "local" && sql == "SELECT 1"));
            call.reply.send(Ok(serde_json::json!({"rows":[["1"]]}))).unwrap();
            let mut end = events.recv().await.unwrap();
            if matches!(end, Event::McpConnected(false)) {
                end = events.recv().await.unwrap();
            }
            assert!(matches!(end, Event::Finished(StopReason::EndTurn)), "{end:?}");
        }).await.unwrap();
        worker.abort();
        let _ = worker.await;
    }

    #[tokio::test]
    async fn acp_streams_one_session_denies_permissions_and_cancels() {
        let command = serde_json::json!({"command": "python3", "args": ["-c", AGENT]}).to_string();
        let (input, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(16);
        let worker = tokio::spawn(run(command, "/tmp".into(), requests, output, false));
        let next = || async {
            tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                .await
                .unwrap()
                .unwrap()
        };
        let ask = |text: &str| {
            let (stop, cancel) = oneshot::channel();
            input
                .try_send(Prompt {
                    text: text.into(),
                    cancel,
                    calls: async_channel::bounded(1).0,
                })
                .unwrap();
            stop
        };
        let ready = next().await;
        assert!(
            matches!(&ready, Event::Ready(name) if name == "demo"),
            "{ready:?}"
        );
        let _first = ask("SQL?");
        assert!(matches!(next().await, Event::Text(text) if text == "SELECT "));
        assert!(matches!(next().await, Event::PermissionDenied));
        assert!(matches!(next().await, Event::Text(text) if text == "1;"));
        assert!(matches!(next().await, Event::Finished(StopReason::EndTurn)));
        let stop = ask("more");
        assert!(matches!(next().await, Event::Text(text) if text == "start"));
        stop.send(()).unwrap();
        assert!(matches!(
            next().await,
            Event::Finished(StopReason::Cancelled)
        ));
        worker.abort();
    }
}

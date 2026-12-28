//! One ACP v1 conversation per project window. The UI owns the task driving
//! the stdio transport, so dropping it also stops an unresponsive agent.

mod adapter;
mod failure;
pub use adapter::forget;
pub use failure::{Failure, Problem};

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use crate::mcp;
use acp::schema::ProtocolVersion;
use acp::schema::v1::{
    CancelNotification, ContentBlock, Implementation, InitializeRequest, ListSessionsRequest,
    LoadSessionRequest, NewSessionRequest, PermissionOptionKind, Plan, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionConfigId, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigOptionValue, SessionConfigSelectOptions,
    SessionConfigValueId, SessionId, SessionInfo, SessionModeId, SessionModeState,
    SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, SetSessionModeRequest,
    StopReason, TextContent, ToolCallUpdate, ToolCallUpdateFields,
};
use agent_client_protocol as acp;
use async_channel::{Receiver, Sender};
use futures::channel::oneshot;
use futures::future::{Either, select};

#[derive(Default)]
pub struct Options {
    pub tools: bool,
    pub history: bool,
    pub disabled: BTreeSet<String>,
}

pub enum Command {
    Prompt(Prompt),
    Configure(Option<SessionConfigId>, SessionConfigValueId),
    Resume(SessionId),
    More,
}

#[derive(Debug)]
pub struct Selector {
    pub label: &'static str,
    // An absent config ID indicates the older session/set_mode API.
    pub config: Option<SessionConfigId>,
    pub current: SessionConfigValueId,
    pub choices: Vec<(SessionConfigValueId, String)>,
}

fn selectors(options: Vec<SessionConfigOption>) -> Vec<Selector> {
    use SessionConfigOptionCategory as Category;
    options
        .into_iter()
        .filter_map(|option| {
            let label = match option.category {
                Some(Category::Model) => "Model",
                Some(Category::Mode) => "Mode",
                Some(Category::ThoughtLevel) => "Reasoning",
                _ => match option.id.0.as_ref() {
                    "model" => "Model",
                    "mode" => "Mode",
                    "thought_level" | "reasoning_effort" | "reasoningEffort" | "thoughtLevel" => {
                        "Reasoning"
                    }
                    _ => return None,
                },
            };
            let SessionConfigKind::Select(select) = option.kind else {
                return None;
            };
            let choices = match select.options {
                SessionConfigSelectOptions::Ungrouped(list) => list
                    .into_iter()
                    .map(|item| (item.value, item.name))
                    .collect::<Vec<_>>(),
                SessionConfigSelectOptions::Grouped(groups) => groups
                    .into_iter()
                    .flat_map(|group| {
                        group.options.into_iter().map(move |item| {
                            (item.value, format!("{} · {}", group.name, item.name))
                        })
                    })
                    .collect(),
                _ => return None,
            };
            (!choices.is_empty()).then_some(Selector {
                label,
                config: Some(option.id),
                current: select.current_value,
                choices,
            })
        })
        .collect()
}

fn legacy_mode(modes: SessionModeState) -> Selector {
    Selector {
        label: "Mode",
        config: None,
        current: modes.current_mode_id.0.to_string().into(),
        choices: modes
            .available_modes
            .into_iter()
            .map(|mode| (mode.id.0.to_string().into(), mode.name))
            .collect(),
    }
}

pub struct Prompt {
    pub text: String,
    pub cancel: oneshot::Receiver<()>,
    pub calls: Sender<mcp::Call>,
}

#[derive(Debug)]
pub enum Event {
    /// Kuery started or finished installing the agent's adapter.
    Preparing(bool),
    Ready(String),
    History(Vec<SessionInfo>, bool),
    UserText(String),
    Selectors(Vec<Selector>),
    LegacyMode(Selector),
    ModeChanged(SessionModeId),
    Configured(Result<Vec<Selector>, String>),
    LegacyConfigured(Result<SessionModeId, String>),
    Tool(Box<ToolCallUpdate>),
    Plan(Plan),
    McpConnected(bool),
    Text(String),
    PermissionDenied,
    Finished(StopReason),
    Failed(Failure),
}

pub async fn run(
    command: String,
    root: PathBuf,
    prompts: Receiver<Command>,
    events: Sender<Event>,
    options: Options,
) {
    let failure = match adapter::prepare(&command, events.clone()).await {
        Ok(prepared) => {
            match connect(prepared.agent, root, prompts, events.clone(), options).await {
                Ok(()) => Problem::Disconnected.into(),
                Err(error) => Failure::from_error(&error, prepared.adapter),
            }
        }
        Err(failure) => failure,
    };
    let _ = events.send(Event::Failed(failure)).await;
}

async fn connect(
    agent: acp::AcpAgent,
    root: PathBuf,
    prompts: Receiver<Command>,
    events: Sender<Event>,
    options: Options,
) -> acp::Result<()> {
    let root = std::path::absolute(root).map_err(acp::Error::into_internal_error)?;
    let session = Arc::new(OnceLock::<SessionId>::new());
    let active = session.clone();
    let output = events.clone();
    let permissions = events.clone();
    let permission_session = session.clone();
    let tools = options.tools;
    let handler = mcp::Handler::new(options.disabled);
    let approvals = handler.clone();
    acp::Client
        .builder()
        .on_receive_notification(
            async move |notification: SessionNotification, _| {
                if active.get() != Some(&notification.session_id) {
                    return Ok(());
                }
                let event = match notification.update {
                    SessionUpdate::AgentMessageChunk(chunk) => {
                        let ContentBlock::Text(text) = chunk.content else {
                            return Ok(());
                        };
                        Event::Text(text.text)
                    }
                    SessionUpdate::UserMessageChunk(chunk) => {
                        let ContentBlock::Text(text) = chunk.content else {
                            return Ok(());
                        };
                        Event::UserText(text.text)
                    }
                    SessionUpdate::ConfigOptionUpdate(update) => {
                        Event::Selectors(selectors(update.config_options))
                    }
                    SessionUpdate::CurrentModeUpdate(update) => {
                        Event::ModeChanged(update.current_mode_id)
                    }
                    SessionUpdate::Plan(plan) => Event::Plan(plan),
                    SessionUpdate::ToolCallUpdate(call) => Event::Tool(Box::new(call)),
                    SessionUpdate::ToolCall(call) => {
                        let mut fields = ToolCallUpdateFields::new();
                        fields.title = Some(call.title);
                        fields.name = call.name;
                        fields.status = Some(call.status);
                        fields.raw_input = call.raw_input;
                        fields.raw_output = call.raw_output;
                        fields.content = Some(call.content);
                        Event::Tool(Box::new(ToolCallUpdate::new(call.tool_call_id, fields)))
                    }
                    _ => return Ok(()),
                };
                let _ = output.send(event).await;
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
                return Err(acp::Error::new(-32600, failure::INCOMPATIBLE));
            }
            let name = init
                .agent_info
                .map(|info| info.title.unwrap_or(info.name))
                .unwrap_or_else(|| "Agent".into());
            // Ask the agent for history only on demand. Never create an empty
            // session just to list old ones, or persist transcripts in the project.
            let resume = if options.history {
                let caps = &init.agent_capabilities;
                if !caps.load_session || caps.session_capabilities.list.is_none() {
                    return Err(acp::Error::new(-32601, failure::NO_HISTORY));
                }
                let mut cursor: Option<String> = None;
                let mut offered = Vec::new();
                loop {
                    let page = connection
                        .send_request(
                            ListSessionsRequest::new()
                                .cwd(root.clone())
                                .cursor(cursor.take()),
                        )
                        .block_task()
                        .await?;
                    cursor = page.next_cursor;
                    let entries: Vec<_> = page
                        .sessions
                        .into_iter()
                        .filter(|item| item.cwd == root)
                        .collect();
                    offered.extend(entries.iter().map(|item| item.session_id.clone()));
                    let _ = events.send(Event::History(entries, cursor.is_some())).await;
                    match select(
                        Box::pin(prompts.recv()),
                        Box::pin(connection.incoming_closed()),
                    )
                    .await
                    {
                        Either::Left((Ok(Command::More), _)) if cursor.is_some() => continue,
                        Either::Left((Ok(Command::Resume(id)), _)) if offered.contains(&id) => {
                            break Some(id);
                        }
                        _ => return Ok(()),
                    }
                }
            } else {
                None
            };
            let server = tools
                .then(|| mcp::Server::start(handler, events.clone()))
                .transpose()
                .map_err(acp::Error::into_internal_error)?;
            let servers = server.iter().map(|server| server.config.clone()).collect();
            let (id, config, modes) = if let Some(id) = resume {
                // session/load replays chunks before its response.
                let _ = session.set(id.clone());
                let loaded = connection
                    .send_request(LoadSessionRequest::new(id.clone(), root).mcp_servers(servers))
                    .block_task()
                    .await?;
                (id, loaded.config_options, loaded.modes)
            } else {
                let new = connection
                    .send_request(NewSessionRequest::new(root).mcp_servers(servers))
                    .block_task()
                    .await?;
                let _ = session.set(new.session_id.clone());
                (new.session_id, new.config_options, new.modes)
            };
            if let Some(modes) = modes {
                let _ = events.send(Event::LegacyMode(legacy_mode(modes))).await;
            }
            if let Some(config) = config {
                let _ = events.send(Event::Selectors(selectors(config))).await;
            }
            let _ = events.send(Event::Ready(name)).await;
            while let Either::Left((Ok(command), _)) = select(
                Box::pin(prompts.recv()),
                Box::pin(connection.incoming_closed()),
            )
            .await
            {
                let prompt = match command {
                    Command::Prompt(prompt) => prompt,
                    Command::Configure(None, value) => {
                        let mode = SessionModeId::new(value.0);
                        let result = connection
                            .send_request(SetSessionModeRequest::new(id.clone(), mode.clone()))
                            .block_task()
                            .await
                            .map(|_| mode)
                            .map_err(|error| refused("Could not change mode.", &error));
                        let _ = events.send(Event::LegacyConfigured(result)).await;
                        continue;
                    }
                    Command::Configure(Some(config), value) => {
                        let result = connection
                            .send_request(SetSessionConfigOptionRequest::new(
                                id.clone(),
                                config,
                                SessionConfigOptionValue::value_id(value),
                            ))
                            .block_task()
                            .await
                            .map(|response| selectors(response.config_options))
                            .map_err(|error| refused("Could not change session settings.", &error));
                        let _ = events.send(Event::Configured(result)).await;
                        continue;
                    }
                    Command::Resume(_) | Command::More => continue,
                };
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

fn refused(what: &str, error: &acp::Error) -> String {
    match failure::summary(error) {
        Some(reason) => format!("{what} {reason}"),
        None => what.to_owned(),
    }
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
            Options {
                tools: true,
                ..Default::default()
            },
        ));
        tokio::time::timeout(std::time::Duration::from_secs(25), async {
            let mut ready = false;
            let mut mcp = false;
            while !ready || !mcp {
                match events.recv().await.unwrap() {
                    Event::Ready(_) => ready = true,
                    Event::Preparing(_)
                    | Event::Selectors(_)
                    | Event::LegacyMode(_)
                    | Event::ModeChanged(_) => {}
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

    #[tokio::test]
    #[ignore = "sends a real message through KUERY_TEST_ACP_COMMAND"]
    async fn an_installed_agent_answers_with_a_kuery_tool() {
        let command = std::env::var("KUERY_TEST_ACP_COMMAND").unwrap();
        let (input, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(128);
        let worker = tokio::spawn(run(
            command,
            std::env::current_dir().unwrap(),
            requests,
            output,
            Options {
                tools: true,
                ..Default::default()
            },
        ));
        let (calls, incoming) = async_channel::bounded::<mcp::Call>(4);
        let answers = tokio::spawn(async move {
            let mut used = false;
            while let Ok(call) = incoming.recv().await {
                used |= call.tool.as_deref() == Some("list_connections");
                let _ = call.reply.send(Ok(serde_json::json!({
                    "connections": [{"connection": "marmalade", "dialect": "SQLite"}]
                })));
            }
            used
        });
        let (_stop, cancel) = oneshot::channel();
        let mut prompt = Some(Prompt {
            text: "Call the kuery list_connections tool once, then reply with only the connection's name.".into(),
            cancel,
            calls,
        });
        let mut reply = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(100), async {
            loop {
                match events.recv().await.unwrap() {
                    Event::Ready(_) => input
                        .send(Command::Prompt(prompt.take().unwrap()))
                        .await
                        .unwrap(),
                    Event::Text(text) => reply.push_str(&text),
                    Event::Finished(reason) => break assert_eq!(reason, StopReason::EndTurn),
                    Event::Failed(failure) => panic!("{failure:?}"),
                    _ => {}
                }
            }
        })
        .await
        .expect("the agent did not answer");
        worker.abort();
        let _ = worker.await;
        assert!(reply.contains("marmalade"), "{reply}");
        assert!(answers.await.unwrap(), "the tool was not used");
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
send(id=new["id"], result=dict(sessionId="chat", modes=dict(currentModeId="ask", availableModes=[
    dict(id="ask",name="Ask"),dict(id="plan",name="Plan")])))
mode = read()
assert mode["method"] == "session/set_mode" and mode["params"]["modeId"] == "plan"
send(id=mode["id"], result={})
first = read()
assert first["method"] == "session/prompt"
assert first["params"]["prompt"] == [dict(type="text", text="SQL?")]
chunk("private", kind="agent_thought_chunk")
chunk("other", session="elsewhere")
def update(kind,**fields):
    send(method="session/update",params=dict(sessionId="chat",update=dict(sessionUpdate=kind,**fields)))
update("plan",entries=[dict(content="Inspect schema",priority="high",status="in_progress")])
update("tool_call",toolCallId="abc",title="Inspect",status="in_progress", rawInput=dict(table="orders"))
update("tool_call_update",toolCallId="abc",status="completed", rawOutput=dict(rows=2))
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
        if id == 5:
            assert "error" in answer, answer
            return
        return answer["result"]
init = rpc("initialize", 1, protocolVersion="2025-11-25", capabilities={}, clientInfo=dict(name="test",version="1"))
assert "tools" in init["capabilities"]
rpc("notifications/initialized")
tools = rpc("tools/list", 2)["tools"]
assert {t["name"] for t in tools} >= {"query_sql", "read_editor", "propose_edit", "request_write", "explain_query", "explain_analyze"}
assert {t["name"] for t in tools} >= {"list_indexes", "list_constraints", "get_relationships", "get_table_stats", "get_table_ddl", "compare_schemas", "propose_migration"}
assert "read_results" not in {t["name"] for t in tools}
assert rpc("tools/call", 3, name="list_connections", arguments={})["isError"]
respond(new, sessionId="chat")
prompt = json.loads(input())
print(json.dumps(dict(jsonrpc="2.0", id=50, method="session/request_permission",
    params=dict(sessionId="chat", toolCall=dict(toolCallId="tool", title="mcp__kuery__query_sql",
            rawInput=dict(connection="local", sql="SELECT 1")),
        options=[dict(optionId="once", name="Allow once", kind="allow_once")]))), flush=True)
approval = json.loads(input())
assert approval["result"]["outcome"] == dict(outcome="selected",optionId="once"), approval
rpc("tools/call", 5, name="read_results", arguments={})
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
        let worker = tokio::spawn(run(
            command,
            "/tmp".into(),
            prompts,
            output,
            Options {
                tools: true,
                disabled: BTreeSet::from(["read_results".into()]),
                ..Default::default()
            },
        ));
        let (calls, incoming) = async_channel::bounded(1);
        let (_stop, cancel) = oneshot::channel();
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            let connected = events.recv().await.unwrap();
            assert!(matches!(connected, Event::McpConnected(true)), "{connected:?}");
            let ready = events.recv().await.unwrap();
            assert!(matches!(ready, Event::Ready(_)), "{ready:?}");
            input.send(Command::Prompt(Prompt { text:"test".into(), cancel, calls })).await.unwrap();
            let permission = incoming.recv().await.unwrap();
            assert!(matches!(&permission.operation, mcp::Operation::AgentPermission(operation) if operation.need().0 == "query_sql"));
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
    async fn history_is_project_scoped_and_restores_models_and_messages() {
        let agent = r#"
import json
def send(**msg):
    print(json.dumps(dict(jsonrpc="2.0", **msg)), flush=True)
def take(method):
    request = json.loads(input())
    assert request["method"] == method, request
    return request
def reply(request, **result):
    send(id=request["id"], result=result)
reply(take("initialize"), protocolVersion=1, agentCapabilities=dict(loadSession=True,sessionCapabilities=dict(list={})))
page = take("session/list")
assert page["params"]["cwd"] == "/tmp"
reply(page, sessions=[dict(sessionId="other",cwd="/elsewhere")],nextCursor="next")
page = take("session/list")
assert page["params"]["cursor"] == "next"
reply(page, sessions=[dict(sessionId="previous",cwd="/tmp",title="Query help")])
load = take("session/load")
assert load["params"]["sessionId"] == "previous"
assert load["params"]["cwd"] == "/tmp" and not load["params"]["mcpServers"]
for role,text in [("user","SQL?"),("agent","SELECT 1;")]:
    send(method="session/update", params=dict(sessionId="previous",update=dict(
        sessionUpdate=role+"_message_chunk",content=dict(type="text",text=text))))
models = dict(id="llm",name="Model",category="model",type="select",currentValue="a",
    options=[dict(group="provider",name="Local",options=[dict(value="a",name="A"), dict(value="b", name="B")])])
mode = dict(id="mode",name="Mode",category="mode",type="select",currentValue="chat",
            options=[dict(value="chat",name="Chat")])
thought = dict(id="level",name="Level",category="thought_level",type="select",currentValue="low",
            options=[dict(value="low",name="Low")])
reply(load, configOptions=[models,mode,thought])
change = take("session/set_config_option")
assert change["params"]["configId"] == "llm" and change["params"]["value"] == "b"
assert change["params"]["sessionId"] == "previous"
models["currentValue"] = "b"
reply(change,configOptions=[models])
bad = take("session/set_config_option")
send(id=bad["id"],error=dict(code=-32602,message="Unavailable"))
prompt=take("session/prompt")
assert prompt["params"]["sessionId"] == "previous"
reply(prompt, stopReason="end_turn")
input()
"#;
        let command = serde_json::json!({"command":"python3","args":["-c",agent]}).to_string();
        let (input, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(16);
        let worker = tokio::spawn(run(
            command,
            "/tmp".into(),
            requests,
            output,
            Options {
                history: true,
                ..Default::default()
            },
        ));
        let next = || async {
            tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                .await
                .unwrap()
                .unwrap()
        };
        let page = next().await;
        assert!(
            matches!(&page, Event::History(list, true) if list.is_empty()),
            "{page:?}"
        );
        input.send(Command::More).await.unwrap();
        let Event::History(list, false) = next().await else {
            panic!()
        };
        assert_eq!(list[0].title.as_deref(), Some("Query help"));
        input
            .send(Command::Resume(list[0].session_id.clone()))
            .await
            .unwrap();
        assert!(matches!(next().await,Event::UserText(text) if text=="SQL?"));
        assert!(matches!(next().await,Event::Text(text) if text=="SELECT 1;"));
        let Event::Selectors(mut settings) = next().await else {
            panic!()
        };
        assert_eq!(
            settings.iter().map(|s| s.label).collect::<Vec<_>>(),
            ["Model", "Mode", "Reasoning"]
        );
        let models = settings.remove(0);
        assert_eq!(models.choices[1].1, "Local · B");
        assert!(matches!(next().await, Event::Ready(_)));
        input
            .send(Command::Configure(
                models.config.clone(),
                models.choices[1].0.clone(),
            ))
            .await
            .unwrap();
        let result = next().await;
        assert!(
            matches!(&result,Event::Configured(Ok(m)) if m[0].current.0.as_ref()=="b"),
            "{result:?}"
        );
        input
            .send(Command::Configure(models.config, "a".into()))
            .await
            .unwrap();
        assert!(matches!(next().await, Event::Configured(Err(_))));
        let (_stop, cancel) = oneshot::channel();
        input
            .send(Command::Prompt(Prompt {
                text: "Continue".into(),
                cancel,
                calls: async_channel::bounded(1).0,
            }))
            .await
            .unwrap();
        assert!(matches!(next().await, Event::Finished(StopReason::EndTurn)));
        worker.abort();
    }

    #[tokio::test]
    async fn acp_streams_one_session_denies_permissions_and_cancels() {
        let command = serde_json::json!({"command": "python3", "args": ["-c", AGENT]}).to_string();
        let (input, requests) = async_channel::bounded(1);
        let (output, events) = async_channel::bounded(16);
        let worker = tokio::spawn(run(
            command,
            "/tmp".into(),
            requests,
            output,
            Options::default(),
        ));
        let next = || async {
            tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                .await
                .unwrap()
                .unwrap()
        };
        let ask = |text: &str| {
            let (stop, cancel) = oneshot::channel();
            input
                .try_send(Command::Prompt(Prompt {
                    text: text.into(),
                    cancel,
                    calls: async_channel::bounded(1).0,
                }))
                .unwrap();
            stop
        };
        assert!(matches!(next().await,Event::LegacyMode(mode) if mode.choices.len()==2));
        let ready = next().await;
        assert!(
            matches!(&ready, Event::Ready(name) if name == "demo"),
            "{ready:?}"
        );
        input
            .send(Command::Configure(None, "plan".into()))
            .await
            .unwrap();
        assert!(matches!(next().await,Event::LegacyConfigured(Ok(mode)) if &*mode.0=="plan"));
        let _first = ask("SQL?");
        assert!(matches!(next().await,Event::Plan(plan) if plan.entries.len()==1));
        assert!(
            matches!(next().await,Event::Tool(call) if call.fields.raw_input.as_ref().unwrap()["table"]=="orders")
        );
        assert!(
            matches!(next().await,Event::Tool(call) if call.fields.raw_output.as_ref().unwrap()["rows"]==2)
        );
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

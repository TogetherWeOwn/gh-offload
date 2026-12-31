use std::io::{self, BufRead, Read, Write};

use serde::Deserialize;
use serde_json::{Map, Value, json, value::RawValue};

use super::Task;
use crate::output::Record;

const MAX_FRAME: usize = 64 * 1024;
const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

enum Session {
    New,
    Negotiated,
    Ready,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    jsonrpc: String,
    #[serde(default, deserialize_with = "present")]
    id: Option<Value>,
    method: String,
    #[serde(default, borrow, deserialize_with = "present")]
    params: Option<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Initialize {
    protocol_version: String,
    #[serde(rename = "capabilities")]
    _capabilities: Map<String, Value>,
    #[serde(rename = "clientInfo")]
    _client_info: ClientInfo,
}

#[derive(Deserialize)]
struct ClientInfo {
    #[serde(rename = "name")]
    _name: String,
    #[serde(rename = "version")]
    _version: String,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyParams {
    #[serde(default, rename = "_meta")]
    _meta: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    name: String,
    #[serde(default)]
    arguments: Map<String, Value>,
    #[serde(default, rename = "_meta")]
    _meta: Map<String, Value>,
}

enum Tool {
    Start,
    Status,
    Wait,
}

impl Tool {
    const ALL: [Self; 3] = [Self::Start, Self::Status, Self::Wait];

    fn name(&self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Status => "status",
            Self::Wait => "wait",
        }
    }

    fn describe(&self) -> Value {
        let description = match self {
            Self::Start => {
                "Submit the approved disposable public command. An existing request ID only reconnects."
            }
            Self::Status => {
                "Check the saved Actions attempt or recover a missing binding. Does not dispatch."
            }
            Self::Wait => {
                "Wait up to 30 seconds for the saved Actions attempt and verify its result. Does not dispatch."
            }
        };
        json!({
            "name": self.name(),
            "description": description,
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {
                "readOnlyHint": !matches!(self, Self::Start),
                "idempotentHint": true,
                "openWorldHint": true
            }
        })
    }

    fn run(self, task: &Task) -> io::Result<Record> {
        match self {
            Self::Start => Ok(task.start()),
            Self::Status => Ok(task.status()),
            Self::Wait => task.wait(),
        }
    }
}

pub(crate) fn serve(
    input: &mut impl BufRead,
    output: &mut impl Write,
    task: &Task,
) -> io::Result<()> {
    let mut session = Session::New;
    let mut frame = Vec::new();
    loop {
        frame.clear();
        let size = input
            .take((MAX_FRAME + 1) as u64)
            .read_until(b'\n', &mut frame)?;
        if size == 0 {
            return Ok(());
        }
        let complete = size <= MAX_FRAME && frame.ends_with(b"\n");
        let reply = if complete {
            session.handle(&frame, task)?
        } else {
            Some(rpc_error(Value::Null, -32700, "Invalid stdio frame"))
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut *output, &reply)?;
            writeln!(output)?;
            output.flush()?;
        }
        if !complete {
            return Ok(());
        }
    }
}

impl Session {
    fn handle(&mut self, frame: &[u8], task: &Task) -> io::Result<Option<Value>> {
        let Ok(frame) = std::str::from_utf8(frame) else {
            return Ok(Some(rpc_error(Value::Null, -32700, "Parse error")));
        };
        let request = match object::<Request<'_>>(frame) {
            Some(request) if request.jsonrpc == "2.0" => request,
            _ => {
                let (code, message) = if serde_json::from_str::<&RawValue>(frame).is_ok() {
                    (-32600, "Invalid request")
                } else {
                    (-32700, "Parse error")
                };
                return Ok(Some(rpc_error(Value::Null, code, message)));
            }
        };
        let params = request.params.map_or("{}", RawValue::get);
        let Some(id) = request.id else {
            if matches!(self, Self::Negotiated)
                && request.method == "notifications/initialized"
                && object::<EmptyParams>(params).is_some()
            {
                *self = Self::Ready;
            }
            return Ok(None);
        };
        if !(id.is_string() || id.is_i64() || id.is_u64()) {
            return Ok(Some(rpc_error(Value::Null, -32600, "Invalid request ID")));
        }
        let invalid_params = || rpc_error(id.clone(), -32602, "Invalid params");
        let result = match request.method.as_str() {
            "initialize" if matches!(self, Self::New) => {
                let Some(init) = object::<Initialize>(params) else {
                    return Ok(Some(invalid_params()));
                };
                let protocol = PROTOCOLS
                    .iter()
                    .copied()
                    .find(|version| *version == init.protocol_version)
                    .unwrap_or(PROTOCOLS[0]);
                *self = Self::Negotiated;
                json!({
                    "protocolVersion": protocol,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "gh-offload", "version": env!("CARGO_PKG_VERSION")}
                })
            }
            "ping" if object::<EmptyParams>(params).is_some() => json!({}),
            "tools/list" if matches!(self, Self::Ready) => {
                if object::<EmptyParams>(params).is_none() {
                    return Ok(Some(invalid_params()));
                }
                json!({"tools": Tool::ALL.iter().map(Tool::describe).collect::<Vec<_>>()})
            }
            "tools/call" if matches!(self, Self::Ready) => {
                let Some(call) = object::<Call>(params) else {
                    return Ok(Some(invalid_params()));
                };
                let Some(tool) = Tool::ALL.into_iter().find(|tool| tool.name() == call.name) else {
                    return Ok(Some(rpc_error(id, -32602, "Unknown tool")));
                };
                if !call.arguments.is_empty() {
                    return Ok(Some(invalid_params()));
                }
                let record = tool.run(task)?;
                let is_error = record.code() != 0;
                let output = json!({"task": task.identity(), "result": record});
                json!({
                    "content": [{"type": "text", "text": output.to_string()}],
                    "isError": is_error
                })
            }
            "tools/call" | "tools/list" => {
                return Ok(Some(rpc_error(id, -32002, "Server not initialized")));
            }
            _ => return Ok(Some(rpc_error(id, -32601, "Method not found"))),
        };
        Ok(Some(json!({"jsonrpc": "2.0", "id": id, "result": result})))
    }
}

fn object<'a, T: Deserialize<'a>>(json: &'a str) -> Option<T> {
    if !json.trim_start().starts_with('{') {
        return None;
    }
    serde_json::from_str(json).ok()
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    de: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

fn rpc_error(id: Value, code: i32, message: &'static str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

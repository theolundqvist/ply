use ply::{Result, hub};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    thread,
};

fn respond(mut msg: Value) -> Value {
    let id = msg["id"].take();
    let mut response = json!({"jsonrpc":"2.0","id":id});
    let value = match msg["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let version = msg["params"]["protocolVersion"]
                .as_str()
                .filter(|v| {
                    matches!(
                        *v,
                        "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                    )
                })
                .unwrap_or("2025-11-25");
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"Ply","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => {
            json!({"tools":[{"name":"mcp","description":"Ply MCP hub. No arguments lists services. A service lists its tools. Add tool and op=schema to inspect arguments, or tool, op=call and args to run it.","inputSchema":{"type":"object","properties":{"service":{"type":"string"},"tool":{"type":"string"},"op":{"type":"string","enum":["schema","call"]},"args":{"type":"object"}}}}]})
        }
        "tools/call" if msg["params"]["name"] == "mcp" => {
            hub::adapter(msg["params"]["arguments"].take()).unwrap_or_else(
                |e| json!({"isError":true,"content":[{"type":"text","text":e.to_string()}]}),
            )
        }
        _ => {
            response["error"] = json!({"code":-32601,"message":"Method not found"});
            return response;
        }
    };
    response["result"] = value;
    response
}

fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--cli") {
        let result = hub::cli(std::env::args().skip(2).collect(), hub::handle)?;
        if let Some(text) = result.as_str() {
            println!("{text}");
        } else {
            println!("{result}");
        }
        return Ok(());
    }
    let mut workers = Vec::new();
    for line in io::stdin().lock().lines() {
        let msg: Value = serde_json::from_str(&line?)?;
        if msg.get("id").is_none() {
            continue;
        }
        workers.retain(|w: &thread::JoinHandle<()>| !w.is_finished());
        if workers.len() >= 32 {
            let _ = workers.swap_remove(0).join();
        }
        workers.push(thread::Builder::new().spawn(move || {
            let response = respond(msg);
            let _ = writeln!(io::stdout().lock(), "{response}");
        })?);
    }
    for worker in workers {
        let _ = worker.join();
    }
    hub::shutdown();
    Ok(())
}

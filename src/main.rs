use anyhow::{Result, ensure};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Stdin},
    time::{Duration, Instant, timeout_at},
};

fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(4 * 1024 * 1024)
        .build()?;
    let handle = std::thread::Builder::new()
        .stack_size(4 * 1024 * 1024)
        .spawn(move || runtime.block_on(async_main()))?;
    handle
        .join()
        .map_err(|_| anyhow::anyhow!("main_thread_panicked"))?
}

async fn async_main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--render-worker") => return drj::render_worker(),
        Some("--pdf-worker") => return drj::pdf_worker(),
        Some("--help" | "-h") => {
            println!(
                "drj \"one natural-language request\"\ndrj - reads one request from stdin\nNo argument starts MCP stdio."
            );
            return Ok(());
        }
        Some(request) => {
            ensure!(
                args.next().is_none(),
                "quote the whole request as one shell argument"
            );
            let mut stdin = String::new();
            let request = if request == "-" {
                tokio::io::stdin()
                    .take(6_401)
                    .read_to_string(&mut stdin)
                    .await?;
                ensure!(stdin.len() <= 6_400, "request exceeds 6400 UTF-8 bytes");
                stdin.trim()
            } else {
                request
            };
            let result = drj::Engine::for_user()?
                .call("web_task", json!({"request":request}))
                .await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            return Ok(());
        }
        None => {}
    }
    tokio::task::spawn_blocking(drj::warmup_net);
    let engine = drj::Engine::for_user()?;
    let mut input = BufReader::new(tokio::io::stdin());
    let mut output = tokio::io::stdout();
    let mut initialized = false;
    let mut broker = false;
    let mut next_id = 1u64;
    let mut line = Vec::new();
    loop {
        let Some(request) = read(&mut input, &mut line).await? else {
            return Ok(());
        };
        let request = match request {
            Ok(value) => value,
            Err(_) => {
                write(&mut output, error(&Value::Null, -32700, "Parse error")).await?;
                continue;
            }
        };
        if request.get("method").is_none()
            && request["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("drj-host-"))
        {
            continue;
        }
        let Some(method) = request["method"]
            .as_str()
            .filter(|_| request["jsonrpc"] == "2.0")
        else {
            write(
                &mut output,
                error(&request["id"], -32600, "Invalid request"),
            )
            .await?;
            continue;
        };
        let Some(id) = request.get("id") else {
            continue;
        };
        if !(id.is_string() || id.is_number()) {
            write(&mut output, error(&Value::Null, -32600, "Invalid ID")).await?;
            continue;
        }
        let params = &request["params"];
        let result = match method {
            "initialize" => {
                initialized = true;
                broker = params["capabilities"]["experimental"][drj::HOST_CAPABILITIES_EXTENSION]["version"]
                    == 1;
                let requested = params["protocolVersion"].as_str().unwrap_or_default();
                let protocol = match requested {
                    "2025-03-26" | "2025-06-18" | "2025-11-25" => requested,
                    _ => "2025-11-25",
                };
                json!({"protocolVersion":protocol,"serverInfo":{"name":"drj","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"tools":{}}})
            }
            "ping" => json!({}),
            _ if !initialized => {
                write(&mut output, error(id, -32002, "Initialize first")).await?;
                continue;
            }
            "tools/list" => json!({"tools":drj::tool_definitions()}),
            "tools/call" => {
                let tool = params["name"].as_str().unwrap_or_default();
                if !drj::TOOL_NAMES.contains(&tool) {
                    write(&mut output, error(id, -32602, "Unknown tool")).await?;
                    continue;
                }
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = if broker {
                    let (host, mut requests) = drj::Host::channel();
                    let call = host.scope(engine.call(tool, arguments));
                    tokio::pin!(call);
                    loop {
                        tokio::select! {
                            result = &mut call => break result,
                            Some(request) = requests.recv() => {
                                let result = if broker {
                                    let id = format!("drj-host-{next_id}");
                                    next_id += 1;
                                    let frame = json!({"jsonrpc":"2.0","id":id,"method":request.method,"params":request.params});
                                    let result = if write(&mut output, frame).await.is_err() {
                                        Err("host_protocol_error")
                                    } else {
                                        // Continue polling the tool so its own deadline still applies while the host responds.
                                        tokio::select! {
                                            result = &mut call => break result,
                                            result = receive(&mut input, &mut line, &id, &request.params) => result,
                                        }
                                    };
                                    if matches!(result, Err("host_transport_timeout" | "host_protocol_error")) {
                                        broker = false;
                                    }
                                    result
                                } else {
                                    Err("host_unavailable")
                                };
                                let _ = request.reply.send(result);
                            }
                        }
                    }
                } else {
                    engine.call(tool, arguments).await
                };
                let data = match result {
                    Ok(value) => value,
                    Err(problem) if problem.to_string().starts_with("invalid_arguments") => {
                        write(&mut output, error(id, -32602, &format!("{problem:#}"))).await?;
                        continue;
                    }
                    Err(problem) => json!({"status":"unavailable","reason":problem.to_string()}),
                };
                let data = if serde_json::to_vec(&data)?.len() <= 40 * 1024 {
                    data
                } else {
                    json!({"status":"unavailable","reason":"tool_result_too_large"})
                };
                json!({"content":[{"type":"text","text":data.to_string()}],"structuredContent":data})
            }
            _ => {
                write(&mut output, error(id, -32601, "Method not found")).await?;
                continue;
            }
        };
        write(
            &mut output,
            json!({"jsonrpc":"2.0","id":id,"result":result}),
        )
        .await?;
    }
}

async fn read(
    input: &mut BufReader<Stdin>,
    line: &mut Vec<u8>,
) -> Result<Option<serde_json::Result<Value>>> {
    let remaining = 65_537usize.saturating_sub(line.len());
    let count = input.take(remaining as u64).read_until(b'\n', line).await?;
    ensure!(line.len() <= 65_536, "MCP input exceeds 64 KiB");
    if count == 0 && line.is_empty() {
        return Ok(None);
    }
    let request = serde_json::from_slice(line);
    line.clear();
    Ok(Some(request))
}

async fn receive(
    input: &mut BufReader<Stdin>,
    line: &mut Vec<u8>,
    id: &str,
    params: &Value,
) -> Result<Value, &'static str> {
    let arguments = &params["arguments"];
    let limit = if arguments["url"].is_string() || arguments["evidence"].is_array() {
        20
    } else {
        8
    };
    let deadline = Instant::now() + Duration::from_secs(limit);
    loop {
        let mut reply = match timeout_at(deadline, read(input, line)).await {
            Ok(Ok(Some(Ok(reply)))) if reply["jsonrpc"] == "2.0" => reply,
            Ok(_) => return Err("host_protocol_error"),
            Err(_) => return Err("host_transport_timeout"),
        };
        if reply.get("method").is_some()
            || !reply["id"]
                .as_str()
                .is_some_and(|value| value.starts_with("drj-host-"))
        {
            return Err("host_protocol_error");
        }
        if reply["id"] != id {
            continue; // Reply to an earlier callback cancelled by its tool deadline.
        }
        if let Some(error) = reply.get("error") {
            return Err(match error["code"].as_i64() {
                Some(-32041) => "host_permission_denied",
                Some(-32042) => "host_timeout",
                _ => "host_unavailable",
            });
        }
        return reply
            .as_object_mut()
            .and_then(|reply| reply.remove("result"))
            .ok_or("host_protocol_error");
    }
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

async fn write(output: &mut tokio::io::Stdout, frame: Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(&frame)?;
    bytes.push(b'\n');
    output.write_all(&bytes).await?;
    output.flush().await?;
    Ok(())
}

use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

use anyhow::Result;
use serde_json::{Value, json};

#[test]
fn packaged_stdio_manifest_and_static_worker() -> Result<()> {
    #[cfg(feature = "blitz")]
    {
        let mut render = Command::new(env!("CARGO_BIN_EXE_drj"))
            .arg("--render-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        render
            .stdin
            .take()
            .unwrap()
            .write_all(include_bytes!("fixtures/visible.html"))?;
        let rendered = render.wait_with_output()?;
        assert!(rendered.status.success());
        let html = String::from_utf8(rendered.stdout)?;
        assert!(html.contains("可逐字核对"));
        assert!(!html.contains("INVISIBLE DECOY"));
    }
    let manifest: toml::Value = toml::from_str(include_str!("../plugin.toml"))?;
    let expected: Vec<_> = manifest["mcp_server"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert_eq!(manifest["version"].as_integer(), Some(1));
    assert_eq!(manifest["kind"].as_str(), Some("prompt"));
    assert_eq!(expected, vec!["web_task"]);
    let mut process = Command::new(env!("CARGO_BIN_EXE_drj"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut writer = process.stdin.take().unwrap();
    let mut reader = BufReader::new(process.stdout.take().unwrap());
    let mut exchange = |frame: Value| -> Result<Value> {
        writeln!(writer, "{frame}")?;
        writer.flush()?;
        let mut line = String::new();
        reader.read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    };
    let initialized = exchange(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"Mocon contract test","version":"1"},"capabilities":{}}}))?;
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
    let list = exchange(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))?;
    let names: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, drj::TOOL_NAMES);
    let task = &list["result"]["tools"][0];
    assert_eq!(task["inputSchema"]["required"], json!(["request"]));
    assert_eq!(
        task["inputSchema"]["properties"].as_object().unwrap().len(),
        1
    );
    let invalid = exchange(json!({"jsonrpc":"2.0","id":4,"method":"tools/call",
        "params":{"name":"web_task","arguments":{"request":"读取 http://127.0.0.1/"}}}))?;
    assert_eq!(invalid["error"]["code"], -32602);
    let blocked = exchange(json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"web_fetch","arguments":{"url":"http://[::ffff:127.0.0.1]/"}}}))?;
    assert_eq!(
        blocked["result"]["structuredContent"]["reason"],
        "blocked_address"
    );
    drop(writer);
    assert!(process.wait()?.success());

    let mut bench = Command::new(env!("CARGO_BIN_EXE_direnjie-bench"))
        .arg("extract-html")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    bench.stdin.take().unwrap().write_all(
        br#"<!DOCTYPE html><html><head><title>Test</title><script src="/embed.js"></script>
        <style>#hidden { display: none; }</style></head><body>
        <main id="article" id="duplicate" data-note="&quot; with &amp;"><p>Public paragraph survives rendering. The HTML contains an external script, but the article is visible on its own. <code>&lt;value&gt;</code></p>
        <p id="hidden">INVISIBLE DECOY</p></main></body></html>"#,
    )?;
    let extraction = bench.wait_with_output()?;
    assert!(extraction.status.success());
    let result: Value = serde_json::from_slice(&extraction.stdout)?;
    let markdown = result["markdown"].as_str().unwrap();
    #[cfg(feature = "blitz")]
    assert_eq!(result["method"], "blitz_static");
    #[cfg(not(feature = "blitz"))]
    assert_eq!(result["method"], "http_markdown");
    assert!(markdown.contains("Public paragraph survives rendering."));
    assert!(markdown.contains("`<value>`"));
    assert!(!markdown.contains("INVISIBLE DECOY") && !markdown.contains("ERROR:"));
    Ok(())
}

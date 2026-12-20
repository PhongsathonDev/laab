//! Integration test for the MCP server over a Windows named pipe.

#[cfg(windows)]
#[tokio::test]
async fn mcp_named_pipe_round_trip() {
    use laab_core::mcp::{self, Access, Levels, Settings};
    use laab_core::paths::Paths;
    use laab_core::service::LaabService;
    use serde_json::{Value, json};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::windows::named_pipe::ClientOptions;

    let tmp = tempfile::tempdir().expect("create tempdir");
    let paths = Paths {
        root: tmp.path().to_path_buf(),
    };
    let service = LaabService::with_paths(paths, true).expect("init demo service");
    service.boot().await.expect("boot demo service");

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let pipe = format!(r"\\.\pipe\laab-mcp-test-{}-{nonce}", std::process::id());
    mcp::set_pipe_name(Some(pipe.clone()));
    mcp::set_settings(
        &service.state,
        Settings {
            enabled: true,
            defaults: Levels {
                read: Access::On,
                send: Access::Ask,
                manage: Access::Ask,
                account: Access::Off,
                liff: Access::Off,
            },
            rules: vec![],
        },
    )
    .expect("enable mcp server");

    // Wait briefly for the named pipe listener to be created.
    let client = {
        let mut connected = None;
        for _ in 0..40 {
            match ClientOptions::new().open(&pipe) {
                Ok(c) => {
                    connected = Some(c);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
        connected.expect("connect to MCP named pipe")
    };

    let (read, mut write) = tokio::io::split(client);
    let mut lines = BufReader::new(read).lines();

    async fn rpc(
        write: &mut tokio::io::WriteHalf<tokio::net::windows::named_pipe::NamedPipeClient>,
        lines: &mut tokio::io::Lines<
            BufReader<tokio::io::ReadHalf<tokio::net::windows::named_pipe::NamedPipeClient>>,
        >,
        req: Value,
    ) -> Value {
        let mut line = req.to_string();
        line.push('\n');
        write.write_all(line.as_bytes()).await.expect("write req");
        write.flush().await.expect("flush req");
        let reply = lines
            .next_line()
            .await
            .expect("read reply")
            .expect("reply not eof");
        serde_json::from_str(&reply).expect("valid json-rpc reply")
    }

    let init = rpc(
        &mut write,
        &mut lines,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "clientInfo": { "name": "test-client" }
            }
        }),
    )
    .await;
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "laab");

    let ping = rpc(
        &mut write,
        &mut lines,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    )
    .await;
    assert_eq!(ping["id"], 2);
    assert!(ping.get("error").is_none());

    let tools = rpc(
        &mut write,
        &mut lines,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
    )
    .await;
    let tool_list = tools["result"]["tools"]
        .as_array()
        .expect("tools array present");
    assert!(tool_list.iter().any(|t| t["name"] == "list_chats"));
    assert!(tool_list.iter().any(|t| t["name"] == "get_status"));

    let status = rpc(
        &mut write,
        &mut lines,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "get_status", "arguments": {} }
        }),
    )
    .await;
    assert_eq!(status["result"]["isError"], Value::Null);
    let status_text = status["result"]["content"][0]["text"]
        .as_str()
        .expect("status text");
    assert!(status_text.contains("\"demo\": true"));

    let chats = rpc(
        &mut write,
        &mut lines,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "list_chats", "arguments": {} }
        }),
    )
    .await;
    assert_eq!(chats["result"]["isError"], Value::Null);
    let chats_json: Value =
        serde_json::from_str(chats["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(
        chats_json["total"].as_u64().unwrap_or(0) > 0,
        "expected demo chats in MCP list_chats"
    );

    mcp::shutdown(&service.state);
    mcp::set_pipe_name(None);
}

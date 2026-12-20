//! `laab.exe mcp`: what an AI app runs to reach LAAB. It pipes stdin and stdout
//! to the Windows named pipe the running app listens on (`mcp.rs`), opening
//! LAAB in the background first if it isn't running.

use std::io::{BufRead, BufReader, Write};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(30);

pub fn run(args: &[String]) -> i32 {
    let demo = args.iter().any(|a| a == "--demo") || std::env::var_os("LAAB_DEMO").is_some();
    let pipe = crate::paths::mcp_pipe_name(demo);
    let mut input = BufReader::new(std::io::stdin());
    // Connect on the first message, so an error can answer it.
    let mut first = String::new();
    match input.read_line(&mut first) {
        Ok(0) | Err(_) => return 0,
        Ok(_) => {}
    }

    #[cfg(windows)]
    {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("LAAB: {e}");
                return 1;
            }
        };
        let stream = match rt.block_on(connect_windows(&pipe, demo)) {
            Ok(s) => s,
            Err(message) => {
                eprintln!("LAAB: {message}");
                let id = serde_json::from_str::<serde_json::Value>(&first)
                    .ok()
                    .and_then(|v| v.get("id").cloned())
                    .unwrap_or(serde_json::Value::Null);
                let reply = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32000, "message": message }
                });
                let mut out = std::io::stdout();
                let _ = writeln!(out, "{reply}");
                let _ = out.flush();
                return 1;
            }
        };
        rt.block_on(pump_stdio(stream, first, input))
    }

    #[cfg(not(windows))]
    {
        let _ = (pipe, first, input);
        eprintln!("LAAB: MCP named pipe bridge is only supported on Windows in laab-core");
        1
    }
}

#[cfg(windows)]
async fn connect_windows(
    pipe: &str,
    demo: bool,
) -> Result<tokio::net::windows::named_pipe::NamedPipeClient, String> {
    if let Ok(client) = try_open_pipe(pipe).await {
        return Ok(client);
    }

    // Try launching the GUI executable in the background if it isn't running.
    let launched = std::env::current_exe().ok().is_some_and(|exe| {
        let mut cmd = std::process::Command::new(exe);
        if demo {
            cmd.arg("--demo");
        }
        cmd.spawn().is_ok()
    });
    if launched {
        let start = Instant::now();
        while start.elapsed() < WAIT {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if let Ok(client) = try_open_pipe(pipe).await {
                return Ok(client);
            }
        }
    }
    Err("เชื่อมต่อ LAAB ไม่ได้: เปิด LAAB แล้วเปิด MCP ที่เมนู ⋯ > MCP (Can't reach LAAB: open it and turn on MCP in ⋯ > MCP.)".into())
}

#[cfg(windows)]
async fn try_open_pipe(
    pipe: &str,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;

    // ERROR_PIPE_BUSY (231): server exists, all instances are momentarily busy.
    const ERROR_PIPE_BUSY: i32 = 231;
    let start = Instant::now();
    loop {
        match ClientOptions::new().open(pipe) {
            Ok(client) => return Ok(client),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && start.elapsed() < Duration::from_secs(2) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(windows)]
async fn pump_stdio(
    stream: tokio::net::windows::named_pipe::NamedPipeClient,
    first: String,
    mut input: BufReader<std::io::Stdin>,
) -> i32 {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let (read, mut write) = tokio::io::split(stream);
    let (in_tx, mut in_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let _ = in_tx.send(first);
    std::thread::spawn(move || {
        loop {
            let mut line = String::new();
            match input.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if in_tx.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let writer = tokio::spawn(async move {
        while let Some(line) = in_rx.recv().await {
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if write.flush().await.is_err() {
                break;
            }
        }
    });

    let mut lines = tokio::io::BufReader::new(read).lines();
    let mut out = std::io::stdout();
    while let Ok(Some(line)) = lines.next_line().await {
        if writeln!(out, "{line}").is_err() || out.flush().is_err() {
            break;
        }
    }
    writer.abort();
    0
}

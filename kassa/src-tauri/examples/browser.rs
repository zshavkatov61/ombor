//! Касса в обычном браузере, для разработки экрана и автотестов:
//! cargo run --example browser -- <папка для базы> [порт]
//! Интерфейс тот же, команды выполняет настоящий код кассы. Слушает только этот компьютер.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;

const SHIM: &str = r#"<script>
window.__TAURI__ = {
  core: { invoke: async (cmd, args = {}) => {
    const r = await (await fetch("/invoke", { method: "POST", body: JSON.stringify({ cmd, args }) })).json();
    if ("error" in r) throw r.error;
    // Для проверки экранов: window.__statusPatch = { update: {...} } подменяет часть состояния.
    if (cmd === "status" && window.__statusPatch) Object.assign(r.ok, window.__statusPatch);
    return r.ok;
  } },
  // Состояние перечитывается раз в секунду; «transfers» перерисовал бы вкладку, поэтому его нет.
  event: { listen: async (name, callback) => name === "transfers" ? 0 : setInterval(callback, 1000) },
};
</script>"#;

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("укажите папку для базы");
    let port = args.next().unwrap_or("8031".into());
    kassa_tauri::share_runtime();
    let app = kassa_tauri::commands(mock_builder()).build(mock_context(noop_assets())).unwrap();
    kassa_tauri::start(app.handle(), Path::new(&dir), false).unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default()).build().unwrap();
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui");
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).unwrap();
    println!("http://127.0.0.1:{port}");
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let (mut first, mut length) = (String::new(), 0);
        let _ = reader.read_line(&mut first);
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) < 3 {
                break;
            }
            if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let path = first.split(' ').nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
        let (kind, body) = if path == "/invoke" {
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            let call: Value = serde_json::from_slice(&body).unwrap_or_default();
            let request = InvokeRequest {
                cmd: call["cmd"].as_str().unwrap_or_default().into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: if cfg!(windows) { "http://tauri.localhost" } else { "tauri://localhost" }.parse().unwrap(),
                body: InvokeBody::Json(call["args"].clone()),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            };
            let answer = match get_ipc_response(&window, request) {
                Ok(body) => json!({"ok": body.deserialize::<Value>().unwrap_or_default()}),
                Err(error) => json!({"error": error}),
            };
            ("application/json", answer.to_string().into_bytes())
        } else {
            let name = if path == "/" { "index.html" } else { path.trim_start_matches('/') };
            let file = if name.contains("..") { None } else { std::fs::read(ui.join(name)).ok() };
            let kind = match name.rsplit('.').next() {
                Some("html") => "text/html; charset=utf-8",
                Some("css") => "text/css",
                Some("js") => "text/javascript",
                _ => "application/octet-stream",
            };
            let mut body = file.unwrap_or_default();
            if name == "index.html" {
                body = String::from_utf8(body).unwrap().replace("<script src", &format!("{SHIM}<script src")).into();
            }
            (kind, body)
        };
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        let _ = stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(&body));
    }
}

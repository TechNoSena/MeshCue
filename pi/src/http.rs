//! A small HTTP server: serves the dashboard and upgrades /ws.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::hub::Hub;
use crate::ws;

pub struct Config {
    pub http: String,
    pub udp: String,
    pub web_dir: PathBuf,
    pub period: Duration,
}

pub fn serve(cfg: Config, hub: Arc<Mutex<Hub>>) -> std::io::Result<()> {
    let listener = TcpListener::bind(&cfg.http)?;
    println!("dashboard on http://{}/  (ws at /ws)", cfg.http);
    let web_dir = Arc::new(cfg.web_dir);
    let period = cfg.period;
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let hub = hub.clone();
        let web_dir = web_dir.clone();
        thread::spawn(move || {
            if let Err(e) = handle(stream, hub, &web_dir, period) {
                if e.kind() != std::io::ErrorKind::BrokenPipe {
                    eprintln!("connection ended: {e}");
                }
            }
        });
    }
    Ok(())
}

fn handle(stream: TcpStream, hub: Arc<Mutex<Hub>>, web_dir: &Path, period: Duration) -> std::io::Result<()> {
    stream.set_nodelay(true).ok();
    let mut reader = BufReader::new(stream.try_clone()?);

    let mut request = String::new();
    reader.read_line(&mut request)?;
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();

    let mut ws_key = None;
    let mut upgrade = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let line = line.trim_end().to_string();
        if line.is_empty() {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("sec-websocket-key:") {
            ws_key = Some(line[line.find(':').unwrap() + 1..].trim().to_string());
            let _ = v;
        } else if lower.starts_with("upgrade:") && lower.contains("websocket") {
            upgrade = true;
        }
    }

    if method != "GET" {
        return respond(stream, 405, "text/plain", b"method not allowed");
    }

    let route = path.split('?').next().unwrap_or("/");
    if route == "/ws" {
        if let (true, Some(key)) = (upgrade, ws_key) {
            return websocket(stream, reader, hub, &key, period);
        }
        return respond(stream, 400, "text/plain", b"expected a websocket upgrade");
    }

    serve_file(stream, web_dir, route)
}

fn serve_file(stream: TcpStream, web_dir: &Path, route: &str) -> std::io::Result<()> {
    let rel = if route == "/" { "index.html" } else { route.trim_start_matches('/') };
    // keep the request inside web_dir
    let candidate = Path::new(rel);
    if candidate
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return respond(stream, 403, "text/plain", b"nope");
    }
    let full = web_dir.join(candidate);
    match std::fs::read(&full) {
        Ok(body) => {
            let ct = match full.extension().and_then(|e| e.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("js") => "text/javascript",
                Some("css") => "text/css",
                Some("json") => "application/json",
                Some("svg") => "image/svg+xml",
                Some("png") => "image/png",
                _ => "application/octet-stream",
            };
            respond(stream, 200, ct, &body)
        }
        Err(_) => respond(
            stream,
            404,
            "text/plain",
            format!("{} not found — is --web pointing at the right folder?", full.display()).as_bytes(),
        ),
    }
}

fn respond(mut stream: TcpStream, code: u16, content_type: &str, body: &[u8]) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn websocket<R: Read + Send + 'static>(
    mut stream: TcpStream,
    mut reader: R,
    hub: Arc<Mutex<Hub>>,
    key: &str,
    period: Duration,
) -> std::io::Result<()> {
    let accept = ws::accept_key(key);
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    stream.flush()?;
    println!("dashboard connected");

    // commands from the page (currently only "calibrate")
    let cmd_hub = hub.clone();
    let mut pong_stream = stream.try_clone()?;
    thread::spawn(move || {
        while let Some(frame) = ws::read_frame(&mut reader) {
            match frame.opcode {
                0x1 => {
                    let text = String::from_utf8_lossy(&frame.payload);
                    if text.contains("calibrate") {
                        cmd_hub.lock().unwrap().start_calibration();
                    }
                }
                0x9 => {
                    let _ = ws::send_frame(&mut pong_stream, 0xA, &frame.payload);
                }
                0x8 => break,
                _ => {}
            }
        }
    });

    loop {
        let frame = { hub.lock().unwrap().frame_json() };
        if ws::send_text(&mut stream, &frame).is_err() {
            println!("dashboard disconnected");
            return Ok(());
        }
        thread::sleep(period);
    }
}

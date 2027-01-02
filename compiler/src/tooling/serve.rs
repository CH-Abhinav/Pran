use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;

pub fn cmd_serve(dir: &str, port: u16) -> Result<(), String> {
    let root = Path::new(dir)
        .canonicalize()
        .map_err(|e| format!("failed to open serve directory '{}': {}", dir, e))?;
    let addr = format!("127.0.0.1:{}", port);
    let listener = TcpListener::bind(&addr)
        .map_err(|e| format!("failed to bind {}: {}", addr, e))?;
    println!("pran serve: http://{} -> {}", addr, root.display());

    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let mut buf = [0u8; 4096];
        let n = match stream.read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => continue,
        };
        let req = String::from_utf8_lossy(&buf[..n]);
        let req_path = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/")
            .split('?')
            .next()
            .unwrap_or("/");
        let rel = if req_path == "/" {
            "index.html"
        } else {
            req_path.trim_start_matches('/')
        };
        if rel.contains("..") {
            let _ = stream
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\n\r\nForbidden");
            continue;
        }
        let target = root.join(rel);
        let Ok(canon) = target.canonicalize() else {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nNot Found");
            continue;
        };
        if !canon.starts_with(&root) || !canon.is_file() {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nNot Found");
            continue;
        }
        let Ok(body) = fs::read(&canon) else {
            let _ = stream.write_all(
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 5\r\n\r\nError",
            );
            continue;
        };
        let ctype = match canon.extension().and_then(|e| e.to_str()).unwrap_or("") {
            "html" | "htm" => "text/html; charset=utf-8",
            "wasm" => "application/wasm",
            "js" => "application/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "json" => "application/json",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "sh" => "text/x-shellscript; charset=utf-8",
            "ps1" => "text/plain; charset=utf-8",
            "txt" => "text/plain; charset=utf-8",
            _ => "application/octet-stream",
        };
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            ctype,
            body.len()
        );
        let _ = stream.write_all(hdr.as_bytes());
        let _ = stream.write_all(&body);
    }
    Ok(())
}

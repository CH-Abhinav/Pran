//! Zero-dependency Language Server Protocol (LSP) server over stdin/stdout JSON-RPC.
//!
//! Supports `initialize`, `initialized`, `textDocument/didOpen`, `textDocument/didChange`,
//! `textDocument/didSave`, `shutdown`, and `exit`, publishing live `E0101`–`E0112` diagnostics.

use std::io::{self, BufRead, Read, Write};
use std::path::Path;

use crate::check_source_to_diag;
use crate::diag::Diagnostic;

pub struct LspServer {
    pub shutdown_requested: bool,
    pub should_exit: bool,
}

impl Default for LspServer {
    fn default() -> Self {
        Self::new()
    }
}

impl LspServer {
    pub fn new() -> Self {
        Self {
            shutdown_requested: false,
            should_exit: false,
        }
    }

    /// Processes a single JSON-RPC message body and returns 0 or more JSON-RPC response/notification bodies.
    pub fn handle_message(&mut self, msg: &str) -> Vec<String> {
        let method = json_get_string(msg, "method").unwrap_or_default();
        let id = json_get_id(msg);
        match method.as_str() {
            "initialize" => {
                let id_str = id.unwrap_or_else(|| "null".to_string());
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"capabilities\":{{\"textDocumentSync\":1}},\"serverInfo\":{{\"name\":\"pran-lsp\",\"version\":\"0.2.0\"}}}}}}",
                    id_str
                )]
            }
            "initialized" => Vec::new(),
            "shutdown" => {
                self.shutdown_requested = true;
                let id_str = id.unwrap_or_else(|| "null".to_string());
                vec![format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                    id_str
                )]
            }
            "exit" => {
                self.should_exit = true;
                Vec::new()
            }
            "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didSave" => {
                let uri = json_get_string(msg, "uri").unwrap_or_default();
                let text = if method == "textDocument/didChange" {
                    // Extract last contentChanges[].text or fall back to "text"
                    json_get_last_string(msg, "text").unwrap_or_default()
                } else {
                    json_get_string(msg, "text").unwrap_or_default()
                };
                if uri.is_empty() {
                    return Vec::new();
                }
                let file_path = uri_to_path(&uri);
                let src = if text.is_empty() && Path::new(&file_path).exists() {
                    std::fs::read_to_string(&file_path).unwrap_or_default()
                } else {
                    text
                };
                let source_dir = Path::new(&file_path)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| ".".to_string());
                let diags: Vec<Diagnostic> =
                    match check_source_to_diag(&file_path, &src, false, true, &source_dir) {
                        Ok(_) => Vec::new(),
                        Err(d) => vec![d],
                    };
                vec![build_publish_diagnostics(&uri, &diags)]
            }
            _ => {
                if let Some(id_str) = id {
                    vec![format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                        id_str
                    )]
                } else {
                    Vec::new()
                }
            }
        }
    }
}

pub fn run_stdio_server() -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut server = LspServer::new();

    while !server.should_exit {
        let mut content_len: usize = 0;
        let mut got_header = false;
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
            if n == 0 {
                return Ok(());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            got_header = true;
            if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
                content_len = rest.trim().parse::<usize>().unwrap_or(0);
            }
        }
        if !got_header || content_len == 0 {
            continue;
        }
        let mut body = vec![0u8; content_len];
        reader.read_exact(&mut body).map_err(|e| e.to_string())?;
        let msg = String::from_utf8_lossy(&body);
        for resp in server.handle_message(&msg) {
            let frame = format!("Content-Length: {}\r\n\r\n{}", resp.len(), resp);
            writer
                .write_all(frame.as_bytes())
                .map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn build_publish_diagnostics(uri: &str, diags: &[Diagnostic]) -> String {
    let items: Vec<String> = diags
        .iter()
        .map(|d| {
            let line0 = d.line.saturating_sub(1);
            let col0 = d.col.saturating_sub(1);
            let end_col = col0 + 1;
            let full_msg = if d.why.is_empty() && d.fix.is_empty() {
                d.message.clone()
            } else {
                format!("{}\nwhy: {}\nfix: {}", d.message, d.why, d.fix)
            };
            format!(
                "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":1,\"code\":\"{}\",\"source\":\"pran\",\"message\":\"{}\"}}",
                line0,
                col0,
                line0,
                end_col,
                json_escape(&d.code),
                json_escape(&full_msg),
            )
        })
        .collect();
    format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{{\"uri\":\"{}\",\"diagnostics\":[{}]}}}}",
        json_escape(uri),
        items.join(",")
    )
}

fn uri_to_path(uri: &str) -> String {
    uri.strip_prefix("file:///")
        .map(|s| s.to_string())
        .or_else(|| uri.strip_prefix("file://").map(|s| s.to_string()))
        .unwrap_or_else(|| uri.to_string())
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn parse_json_string_at(s: &str, start_quote: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start_quote).copied() != Some(b'"') {
        return None;
    }
    let mut i = start_quote + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            let esc = bytes[i + 1];
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' if i + 5 < bytes.len() => {
                    if let Ok(code) = u32::from_str_radix(&s[i + 2..i + 6], 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    i += 6;
                    continue;
                }
                other => out.push(other as char),
            }
            i += 2;
            continue;
        }
        if b == b'"' {
            return Some((out, i + 1));
        }
        let ch = s[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

fn json_get_string(s: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let mut search = 0usize;
    while let Some(rel) = s[search..].find(&pat) {
        let pos = search + rel + pat.len();
        let rest = s[pos..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val_trim = after_colon.trim_start();
            if val_trim.starts_with('"') {
                let abs_quote = s.len() - val_trim.len();
                return parse_json_string_at(s, abs_quote).map(|(v, _)| v);
            }
        }
        search = pos;
    }
    None
}

fn json_get_last_string(s: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let mut search = 0usize;
    let mut last = None;
    while let Some(rel) = s[search..].find(&pat) {
        let pos = search + rel + pat.len();
        let rest = s[pos..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val_trim = after_colon.trim_start();
            if val_trim.starts_with('"') {
                let abs_quote = s.len() - val_trim.len();
                if let Some((v, next_i)) = parse_json_string_at(s, abs_quote) {
                    last = Some(v);
                    search = next_i;
                    continue;
                }
            }
        }
        search = pos;
    }
    last
}

fn json_get_id(s: &str) -> Option<String> {
    let pat = "\"id\"";
    let rel = s.find(pat)?;
    let rest = s[rel + pat.len()..].trim_start().strip_prefix(':')?.trim_start();
    if rest.starts_with('"') {
        let abs = s.len() - rest.len();
        parse_json_string_at(s, abs).map(|(v, _)| format!("\"{}\"", json_escape(&v)))
    } else {
        let tok: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        if tok.is_empty() {
            None
        } else {
            Some(tok)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lsp_initialize_and_publish_diagnostics() {
        let mut srv = LspServer::new();
        let init_res = srv.handle_message(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
        assert_eq!(init_res.len(), 1);
        assert!(init_res[0].contains("\"textDocumentSync\":1"));
        assert!(init_res[0].contains("\"pran-lsp\""));

        // Valid document -> empty diagnostics
        let valid_msg = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///tmp/ok.pran","text":"pfun add(a: i64, b: i64) -> i64 { a + b }\n"}}}"#;
        let ok_res = srv.handle_message(valid_msg);
        assert_eq!(ok_res.len(), 1);
        assert!(ok_res[0].contains("textDocument/publishDiagnostics"));
        assert!(ok_res[0].contains("\"diagnostics\":[]"));

        // Invalid document (tests/negative/err_alias.pran) -> E0104 diagnostic with why & fix
        let bad_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tests/negative/err_alias.pran");
        let bad_src = std::fs::read_to_string(&bad_path).unwrap();
        let did_open_bad = format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":\"file:///tests/negative/err_alias.pran\",\"text\":\"{}\"}}}}}}",
            json_escape(&bad_src)
        );
        let bad_res = srv.handle_message(&did_open_bad);
        assert_eq!(bad_res.len(), 1);
        assert!(bad_res[0].contains("textDocument/publishDiagnostics"));
        assert!(bad_res[0].contains("\"code\":\"E0104\""));
        assert!(bad_res[0].contains("why:"));
        assert!(bad_res[0].contains("fix:"));

        let shut = srv.handle_message(r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#);
        assert_eq!(shut.len(), 1);
        assert!(srv.shutdown_requested);
        srv.handle_message(r#"{"jsonrpc":"2.0","method":"exit"}"#);
        assert!(srv.should_exit);
    }
}

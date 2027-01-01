//! Structured Rust-grade source diagnostics + JSON serialization (zero extra dependencies).

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    #[allow(dead_code)]
    Warning,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub snippet: String,
    pub why: String,
    pub fix: String,
}

impl Diagnostic {
    pub fn error(
        code: impl Into<String>,
        message: impl Into<String>,
        file: impl Into<String>,
        source: &str,
        line: usize,
        col: usize,
        why: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        let line = line.max(1);
        let col = col.max(1);
        let snippet = source
            .lines()
            .nth(line.saturating_sub(1))
            .unwrap_or("")
            .to_string();
        Self {
            code: code.into(),
            severity: Severity::Error,
            message: message.into(),
            file: file.into(),
            line,
            col,
            snippet,
            why: why.into(),
            fix: fix.into(),
        }
    }

    /// Renders a Rust-grade diagnostic with ANSI colors when `use_color` is true.
    pub fn render(&self, use_color: bool) -> String {
        let (red, bold, cyan, green, reset) = if use_color {
            ("\x1b[31m", "\x1b[1m", "\x1b[36m", "\x1b[32m", "\x1b[0m")
        } else {
            ("", "", "", "", "")
        };
        let mut out = String::new();
        out.push_str(&format!(
            "{}{}[{}]{}: {}{}{}\n",
            red,
            bold,
            self.code,
            reset,
            bold,
            self.message,
            reset
        ));
        let line_str = self.line.to_string();
        let pad = " ".repeat(line_str.len());
        out.push_str(&format!(
            " {}-->{} {}:{}:{}\n",
            cyan, reset, self.file, self.line, self.col
        ));
        out.push_str(&format!(" {} {}{}|{}\n", pad, cyan, "", reset));
        if !self.snippet.is_empty() {
            out.push_str(&format!(
                " {}{}{} {}|{} {}\n",
                cyan, line_str, reset, cyan, reset, self.snippet
            ));
            let caret_pad = " ".repeat(self.col.saturating_sub(1));
            out.push_str(&format!(
                " {} {}|{} {}{}^{}\n",
                pad, cyan, reset, caret_pad, red, reset
            ));
        }
        if !self.why.is_empty() {
            out.push_str(&format!(" {} {}why:{} {}\n", pad, cyan, reset, self.why));
        }
        if !self.fix.is_empty() {
            out.push_str(&format!(" {} {}fix:{} {}\n", pad, green, reset, self.fix));
        }
        out
    }

    pub fn to_json_object(&self) -> String {
        format!(
            "{{\"code\":\"{}\",\"severity\":\"{}\",\"message\":\"{}\",\"file\":\"{}\",\"line\":{},\"col\":{},\"snippet\":\"{}\",\"why\":\"{}\",\"fix\":\"{}\"}}",
            json_escape(&self.code),
            self.severity.as_str(),
            json_escape(&self.message),
            json_escape(&self.file),
            self.line,
            self.col,
            json_escape(&self.snippet),
            json_escape(&self.why),
            json_escape(&self.fix),
        )
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.render(false))
    }
}

pub fn diagnostics_to_json(diags: &[Diagnostic]) -> String {
    let items: Vec<String> = diags.iter().map(|d| d.to_json_object()).collect();
    format!("[{}]", items.join(","))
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

/// Converts a raw legacy error string from parser/mono/sema/jvm_lift into a structured `Diagnostic`.
pub fn from_error_message(msg: &str, file: &str, source: &str) -> Diagnostic {
    let (code, why, fix) = classify_error(msg);
    let (line, col) = extract_line_col(msg).unwrap_or((1, 1));
    Diagnostic::error(code, msg, file, source, line, col, why, fix)
}

fn extract_line_col(msg: &str) -> Option<(usize, usize)> {
    // Matches "... at LINE:COL ..." or "... line LINE col COL ..."
    if let Some(pos) = msg.find(" at ") {
        let rest = &msg[pos + 4..];
        let mut parts = rest.split(|c: char| !c.is_ascii_digit());
        let l: usize = parts.next()?.parse().ok()?;
        let c: usize = parts.next()?.parse().ok()?;
        return Some((l, c));
    }
    // Also match leading "LINE:COL:"
    let mut chars = msg.chars().peekable();
    if chars.peek().is_some_and(|c| c.is_ascii_digit()) {
        let mut parts = msg.split(':');
        if let (Some(ls), Some(cs)) = (parts.next(), parts.next()) {
            if let (Ok(l), Ok(c)) = (ls.trim().parse::<usize>(), cs.trim().parse::<usize>()) {
                return Some((l, c));
            }
        }
    }
    None
}

fn classify_error(msg: &str) -> (&'static str, &'static str, &'static str) {
    let lower = msg.to_ascii_lowercase();
    if let Some(idx) = msg.find("[E01") {
        let code_slice = msg.get(idx + 1..idx + 6).unwrap_or("");
        match code_slice {
            "E0101" => return ("E0101", "Plain pfun code must stay 100% free of GC heap allocations and managed fun calls.", "Move the GC call to a caller 'fun' or pass a preallocated Slab/Bucket buffer."),
            "E0102" => return ("E0102", "Buckets and Slabs hold raw unmanaged memory with no GC tracing or destructors.", "Store only POD types (scalars, fixed arrays, or structs composed solely of POD fields)."),
            "E0103" => return ("E0103", "Bucket arenas reset in O(1) on pfun exit, so escaping pointers would dangle.", "Copy scalar/POD values out via return/leftover[T], or allocate long-lived output in a Slab[T]."),
            "E0104" => return ("E0104", "Rule 4 enforces disjoint mutability so pfun slices can lower to LLVM noalias safely.", "Pass two distinct buffers or remove 'mut' if both parameters are read-only."),
            "E0105" => return ("E0105", "A static Bucket[T](N) allocation exceeds the function's declared pfun(budget: ...) cap.", "Shrink the bucket element count N or increase 'pfun(budget: ...)'."),
            "E0106" => return ("E0106", "Plain pfun functions must be pure with respect to OS I/O for deterministic replay and inlining.", "Mark the function 'pfun(io)' or lift I/O into the enclosing 'fun'."),
            "E0107" => return ("E0107", "Under --bundle=nogc no garbage collector runtime is linked, so main() cannot be a GC 'fun'.", "Declare 'pfun(io) main()' (or 'pfun main()') when building with --bundle=nogc."),
            "E0108" => return ("E0108", "@checkfree removes runtime bounds checks and requires a static proof that every index is in-bounds.", "Loop with 'for i in 0..arr.len' or guard with 'if a.len == b.len' before indexing."),
            "E0109" => return ("E0109", "@gpu kernels run on SIMT hardware without GC, OS I/O, dynamic Bucket arenas, or recursion.", "Keep @gpu bodies as pure non-recursive scalar/buffer 'pfun' functions."),
            "E0110" => return ("E0110", "Pure-leaf JVM lifting rejects bytecode that allocates heap objects, throws, locks, or dispatches virtually.", "Lift only static pure arithmetic/numeric Java methods."),
            "E0111" => return ("E0111", "Handles passed to pran_thread_spawn_owned are linearly moved to prevent cross-thread use-after-free.", "Remove the post-spawn use of the handle in the parent scope."),
            "E0112" => return ("E0112", "Type, visibility, match-exhaustiveness, or '?' return-type contract was violated.", "Fix the field visibility, add the missing match variant/arity, or change the return type to Option/Result."),
            _ => {}
        }
    }
    if lower.contains("gc call") || lower.contains("cannot call gc fun") || lower.contains("missing guarantee(no_gc)") {
        ("E0101", "Plain pfun code must stay 100% free of GC heap allocations and managed fun calls.", "Move the GC call to a caller 'fun' or add guarantee(no_gc) to verified C externs.")
    } else if lower.contains("non-pod") {
        ("E0102", "Buckets and Slabs hold raw unmanaged memory with no GC tracing or destructors.", "Store only POD types (scalars or POD structs).")
    } else if lower.contains("bucket escape") {
        ("E0103", "Bucket arenas reset in O(1) on pfun exit, so escaping pointers would dangle.", "Return a scalar/POD copy or write results into a caller-owned Slab[T].")
    } else if lower.contains("aliasing") {
        ("E0104", "Rule 4 enforces disjoint mutability so pfun slices can lower to LLVM noalias safely.", "Pass two distinct buffers or make both parameters read-only.")
    } else if lower.contains("budget") {
        ("E0105", "A static Bucket[T](N) allocation exceeds the declared pfun(budget: ...) limit.", "Reduce the bucket size or raise pfun(budget: ...).")
    } else if lower.contains("pfun(io)") || lower.contains("missing guarantee(no_io)") {
        ("E0106", "Plain pfun functions cannot perform implicit OS I/O.", "Use 'pfun(io)' or move I/O into a calling 'fun'.")
    } else if lower.contains("--bundle=nogc") {
        ("E0107", "Under --bundle=nogc no GC runtime is linked.", "Change 'fun main()' to 'pfun(io) main()'.")
    } else if lower.contains("checkfree") {
        ("E0108", "@checkfree requires a static in-bounds proof for every slice/array index.", "Index only with loop variable 'i' bounded by 'for i in 0..arr.len' (or 'if a.len == b.len').")
    } else if lower.contains("@gpu") {
        ("E0109", "@gpu kernels must be pure non-recursive pfun without I/O or dynamic Bucket allocations.", "Remove the illegal construct from the @gpu kernel.")
    } else if lower.contains("0xbb new") || lower.contains("jvm") {
        ("E0110", "Pure-leaf JVM lifting rejects allocating, throwing, or virtual bytecodes.", "Target only pure static numeric JVM methods.")
    } else if lower.contains("cross-thread ownership violation") {
        ("E0111", "Handles moved via pran_thread_spawn_owned cannot be used again in the parent scope.", "Do not touch the handle after spawning the worker thread.")
    } else if lower.contains("pub(read)") || lower.contains("non-exhaustive") || lower.contains("arity") || lower.contains("try operator") {
        ("E0112", "Visibility, match-exhaustiveness, arity, or '?' return-type check failed.", "Check the offending declaration or add missing match arms/bindings.")
    } else {
        ("E0100", "Compiler check failed.", "Inspect the reported source location and syntax.")
    }
}

//! Canonical Pran v0.1 source formatter (4-space indent, clean operator spacing, comment-preserving).

/// Formats a Pran source string canonically and idempotently.
pub fn format_source(src: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut indent: usize = 0;
    let mut prev_blank = false;
    let mut in_block_comment = false;

    for raw_line in src.replace("\r\n", "\n").split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !prev_blank && !out_lines.is_empty() {
                out_lines.push(String::new());
            }
            prev_blank = true;
            continue;
        }
        prev_blank = false;

        // Pass block comment interior lines cleanly with current indent
        if in_block_comment {
            out_lines.push(format!("{}{}", "    ".repeat(indent), trimmed));
            if trimmed.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }

        if trimmed.starts_with("//") {
            out_lines.push(format!("{}{}", "    ".repeat(indent), trimmed));
            continue;
        }
        if trimmed.starts_with("/*") {
            out_lines.push(format!("{}{}", "    ".repeat(indent), trimmed));
            if !trimmed.contains("*/") {
                in_block_comment = true;
            }
            continue;
        }

        let leading_closes = trimmed.chars().take_while(|&c| c == '}').count();
        let line_indent = indent.saturating_sub(leading_closes);
        let formatted_line = format_code_line(trimmed);
        out_lines.push(format!("{}{}", "    ".repeat(line_indent), formatted_line));

        // Update brace depth outside strings/comments
        let (opens, closes, ends_in_comment) = count_braces_outside_literals(trimmed);
        if ends_in_comment {
            in_block_comment = true;
        }
        indent = indent.saturating_add(opens).saturating_sub(closes);
    }

    // Trim trailing blank lines, always end with single '\n'
    while out_lines.last().is_some_and(|l| l.is_empty()) {
        out_lines.pop();
    }
    if out_lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", out_lines.join("\n"))
    }
}

fn count_braces_outside_literals(line: &str) -> (usize, usize, bool) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut opens = 0usize;
    let mut closes = 0usize;
    let mut in_str = false;
    let mut in_char = false;
    let mut in_block = false;
    while i < bytes.len() {
        let b = bytes[i];
        let next = bytes.get(i + 1).copied().unwrap_or(0);
        if in_block {
            if b == b'*' && next == b'/' {
                in_block = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_str {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if in_char {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'\'' {
                in_char = false;
            }
            i += 1;
            continue;
        }
        if b == b'/' && next == b'/' {
            break;
        }
        if b == b'/' && next == b'*' {
            in_block = true;
            i += 2;
            continue;
        }
        if b == b'"' {
            in_str = true;
            i += 1;
            continue;
        }
        if b == b'\'' {
            in_char = true;
            i += 1;
            continue;
        }
        if b == b'{' {
            opens += 1;
        } else if b == b'}' {
            closes += 1;
        }
        i += 1;
    }
    (opens, closes, in_block)
}

/// Formats a single trimmed code line while preserving string/char literals and trailing comments.
fn format_code_line(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len() + 8);
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let next = bytes.get(i + 1).copied().unwrap_or(0);

        // Preserve trailing line comment verbatim
        if b == b'/' && next == b'/' {
            let trimmed_out = out.trim_end();
            if !trimmed_out.is_empty() {
                out.truncate(trimmed_out.len());
                out.push(' ');
            }
            out.push_str(&line[i..]);
            break;
        }
        // Preserve raw string literal r"..." verbatim
        if b == b'r' && next == b'"' && !prev_is_ident_byte(&out) {
            out.push_str("r\"");
            i += 2;
            while i < bytes.len() && bytes[i] != b'"' {
                out.push(bytes[i] as char);
                i += 1;
            }
            if i < bytes.len() {
                out.push('"');
                i += 1;
            }
            continue;
        }
        // Preserve string literal verbatim
        if b == b'"' {
            out.push('"');
            i += 1;
            while i < bytes.len() {
                let c = bytes[i];
                out.push(c as char);
                i += 1;
                if c == b'\\' && i < bytes.len() {
                    out.push(bytes[i] as char);
                    i += 1;
                    continue;
                }
                if c == b'"' {
                    break;
                }
            }
            continue;
        }
        // Preserve char literal verbatim
        if b == b'\'' {
            out.push('\'');
            i += 1;
            while i < bytes.len() {
                let c = bytes[i];
                out.push(c as char);
                i += 1;
                if c == b'\\' && i < bytes.len() {
                    out.push(bytes[i] as char);
                    i += 1;
                    continue;
                }
                if c == b'\'' {
                    break;
                }
            }
            continue;
        }
        // Collapse runs of whitespace to single space
        if b == b' ' || b == b'\t' {
            if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('(') && !out.ends_with('[') {
                out.push(' ');
            }
            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            continue;
        }
        // Remove space before ',' ';' ')' ']'
        if matches!(b, b',' | b';' | b')' | b']') {
            while out.ends_with(' ') {
                out.pop();
            }
            out.push(b as char);
            if b == b',' && next != 0 && next != b' ' && next != b'\t' && next != b')' && next != b']' {
                out.push(' ');
            }
            i += 1;
            continue;
        }
        // Preserve ranges '..' and '..=' without spaces
        if b == b'.' && next == b'.' {
            if bytes.get(i + 2).copied() == Some(b'=') {
                out.push_str("..=");
                i += 3;
            } else {
                out.push_str("..");
                i += 2;
            }
            continue;
        }
        // Multi-char spaced operators
        let two = [b, next];
        if matches!(two, [b'-', b'>'] | [b'=', b'>'] | [b'=', b'='] | [b'!', b'='] | [b'<', b'='] | [b'>', b'='] | [b'&', b'&'] | [b'|', b'|'] | [b'+', b'='] | [b'-', b'='] | [b'*', b'='] | [b'/', b'='] | [b'%', b'=']) {
            while out.ends_with(' ') {
                out.pop();
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push(b as char);
            out.push(next as char);
            if i + 2 < bytes.len() && bytes[i + 2] != b' ' && bytes[i + 2] != b'\t' {
                out.push(' ');
            }
            i += 2;
            continue;
        }
        // Single '=' spacing
        if b == b'=' {
            while out.ends_with(' ') {
                out.pop();
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push('=');
            if next != 0 && next != b' ' && next != b'\t' {
                out.push(' ');
            }
            i += 1;
            continue;
        }
        // Single '{' gets a leading space unless start of line or after '('
        if b == b'{' {
            if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('(') {
                out.push(' ');
            }
            out.push('{');
            i += 1;
            continue;
        }
        out.push(b as char);
        i += 1;
    }
    out.trim_end().to_string()
}

fn prev_is_ident_byte(out: &str) -> bool {
    out.bytes()
        .last()
        .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fmt_idempotent_and_preserves_comments_and_strings() {
        let messy = "pfun add(a: i64,b: i64)->i64{\n  // keep comment\n\n\nlet s=r\"a=b,c->d\"\nlet x=a+b\nreturn x\n}\n";
        let once = format_source(messy);
        let twice = format_source(&once);
        assert_eq!(once, twice, "formatter must be idempotent");
        assert!(once.contains("    // keep comment"));
        assert!(once.contains("r\"a=b,c->d\""));
        assert!(once.contains("pfun add(a: i64, b: i64) -> i64 {"));
        assert!(once.contains("let s = r\"a=b,c->d\""));
    }
}

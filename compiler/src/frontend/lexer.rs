#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StrPart {
    Lit(String),
    Expr(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Literals & Identifiers
    Ident(String),
    Int(i64, Option<String>),
    Float(f64, Option<String>),
    Str(String),
    InterpStr(Vec<StrPart>),
    Char(char),

    // Keywords
    Fun,
    Pfun,
    Struct,
    Enum,
    Impl,
    Let,
    Var,
    Const,
    Type,
    Use,
    Pub,
    In,
    Mut,
    Contract,
    Leftover,
    Emit,
    Unsafe,
    Extern,
    Guarantee,
    Defer,
    If,
    Else,
    Match,
    For,
    While,
    Loop,
    Break,
    Continue,
    Return,
    As,
    True,
    False,
    Void,

    // Punctuation & Delimiters
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    ColonColon,
    Semi,
    Dot,
    DotDot,
    DotDotEq,
    Arrow,
    FatArrow,
    Question,
    At,

    // Operators
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    EqEq,
    Bang,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Amp,
    AmpAmp,
    Pipe,
    PipePipe,
    Caret,
    Tilde,
    Shl,
    Shr,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,

    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        Self {
            src: src.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<u8> {
        self.src.get(self.pos + 1).copied()
    }

    fn advance(&mut self) -> Option<u8> {
        let b = self.src.get(self.pos).copied()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(b)
    }

    fn span(&self) -> Span {
        Span {
            line: self.line,
            col: self.col,
        }
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => {
                    self.advance();
                }
                Some(b'/') if self.peek_next() == Some(b'/') => {
                    while let Some(c) = self.advance() {
                        if c == b'\n' {
                            break;
                        }
                    }
                }
                Some(b'/') if self.peek_next() == Some(b'*') => {
                    self.advance();
                    self.advance();
                    let mut depth = 1usize;
                    while depth > 0 {
                        match self.advance() {
                            Some(b'/') if self.peek() == Some(b'*') => {
                                self.advance();
                                depth += 1;
                            }
                            Some(b'*') if self.peek() == Some(b'/') => {
                                self.advance();
                                depth -= 1;
                            }
                            Some(_) => {}
                            None => break,
                        }
                    }
                }
                _ => break,
            }
        }
    }

    fn read_escape(&mut self) -> Result<char, String> {
        match self.advance() {
            Some(b'n') => Ok('\n'),
            Some(b'r') => Ok('\r'),
            Some(b't') => Ok('\t'),
            Some(b'\\') => Ok('\\'),
            Some(b'"') => Ok('"'),
            Some(b'\'') => Ok('\''),
            Some(b'0') => Ok('\0'),
            Some(b'{') => Ok('{'),
            Some(b'}') => Ok('}'),
            Some(c) => Err(format!("unknown escape sequence '\\{}' at {}:{}", c as char, self.line, self.col)),
            None => Err(format!("unterminated escape sequence at {}:{}", self.line, self.col)),
        }
    }

    fn lex_string(&mut self, raw: bool) -> Result<TokenKind, String> {
        self.advance(); // opening '"'
        let mut parts: Vec<StrPart> = Vec::new();
        let mut cur = String::new();
        let mut has_interp = false;

        loop {
            match self.peek() {
                Some(b'"') => {
                    self.advance();
                    break;
                }
                Some(b'\\') if !raw => {
                    self.advance();
                    cur.push(self.read_escape()?);
                }
                Some(b'{') if !raw => {
                    if self.peek_next() == Some(b'{') {
                        self.advance();
                        self.advance();
                        cur.push('{');
                    } else {
                        self.advance();
                        if !cur.is_empty() {
                            parts.push(StrPart::Lit(std::mem::take(&mut cur)));
                        }
                        let mut depth = 1usize;
                        let mut expr = String::new();
                        while depth > 0 {
                            match self.advance() {
                                Some(b'{') => {
                                    depth += 1;
                                    expr.push('{');
                                }
                                Some(b'}') => {
                                    depth -= 1;
                                    if depth > 0 {
                                        expr.push('}');
                                    }
                                }
                                Some(c) => expr.push(c as char),
                                None => {
                                    return Err(format!(
                                        "unterminated string interpolation at {}:{}",
                                        self.line, self.col
                                    ));
                                }
                            }
                        }
                        has_interp = true;
                        parts.push(StrPart::Expr(expr));
                    }
                }
                Some(c) => {
                    self.advance();
                    cur.push(c as char);
                }
                None => {
                    return Err(format!(
                        "unterminated string literal at {}:{}",
                        self.line, self.col
                    ));
                }
            }
        }

        if has_interp {
            if !cur.is_empty() {
                parts.push(StrPart::Lit(cur));
            }
            Ok(TokenKind::InterpStr(parts))
        } else {
            Ok(TokenKind::Str(cur))
        }
    }

    fn lex_char(&mut self) -> Result<TokenKind, String> {
        self.advance(); // opening '\''
        let ch = match self.peek() {
            Some(b'\\') => {
                self.advance();
                self.read_escape()?
            }
            Some(c) => {
                self.advance();
                c as char
            }
            None => return Err(format!("unterminated char literal at {}:{}", self.line, self.col)),
        };
        if self.advance() != Some(b'\'') {
            return Err(format!("expected closing quote for char literal at {}:{}", self.line, self.col));
        }
        Ok(TokenKind::Char(ch))
    }

    fn lex_number(&mut self) -> Result<TokenKind, String> {
        let start = self.pos;
        let first = self.advance().unwrap();
        let mut is_float = false;
        let mut base = 10u32;

        if first == b'0' {
            match self.peek() {
                Some(b'x' | b'X') => {
                    self.advance();
                    base = 16;
                }
                Some(b'b' | b'B') => {
                    self.advance();
                    base = 2;
                }
                Some(b'o' | b'O') => {
                    self.advance();
                    base = 8;
                }
                _ => {}
            }
        }

        while let Some(c) = self.peek() {
            let valid = match base {
                16 => c.is_ascii_hexdigit() || c == b'_',
                2 => c == b'0' || c == b'1' || c == b'_',
                8 => (b'0'..=b'7').contains(&c) || c == b'_',
                _ => c.is_ascii_digit() || c == b'_',
            };
            if valid {
                self.advance();
            } else {
                break;
            }
        }

        if base == 10 && self.peek() == Some(b'.') {
            if let Some(n) = self.peek_next() {
                if n.is_ascii_digit() {
                    is_float = true;
                    self.advance(); // '.'
                    while let Some(c) = self.peek() {
                        if c.is_ascii_digit() || c == b'_' {
                            self.advance();
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        if base == 10 && matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.advance();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.advance();
            }
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() || c == b'_' {
                    self.advance();
                } else {
                    break;
                }
            }
        }

        let num_end = self.pos;
        let suffix = if matches!(self.peek(), Some(b'i' | b'u' | b'f')) {
            let s_start = self.pos;
            while let Some(c) = self.peek() {
                if c.is_ascii_alphanumeric() {
                    self.advance();
                } else {
                    break;
                }
            }
            Some(std::str::from_utf8(&self.src[s_start..self.pos]).unwrap().to_string())
        } else {
            None
        };

        let raw = std::str::from_utf8(&self.src[start..num_end])
            .unwrap()
            .replace('_', "");

        if is_float || matches!(suffix.as_deref(), Some("f32" | "f64")) {
            let val = raw
                .parse::<f64>()
                .map_err(|e| format!("invalid float literal '{}': {}", raw, e))?;
            Ok(TokenKind::Float(val, suffix))
        } else {
            let digits = if base == 10 { &raw } else { &raw[2..] };
            let val = i64::from_str_radix(digits, base)
                .or_else(|_| u64::from_str_radix(digits, base).map(|u| u as i64))
                .map_err(|e| format!("invalid int literal '{}': {}", raw, e))?;
            Ok(TokenKind::Int(val, suffix))
        }
    }

    fn lex_ident(&mut self) -> TokenKind {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == b'_' {
                self.advance();
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.src[start..self.pos]).unwrap();
        match s {
            "fun" => TokenKind::Fun,
            "pfun" => TokenKind::Pfun,
            "struct" => TokenKind::Struct,
            "enum" => TokenKind::Enum,
            "impl" => TokenKind::Impl,
            "let" => TokenKind::Let,
            "var" => TokenKind::Var,
            "const" => TokenKind::Const,
            "type" => TokenKind::Type,
            "use" => TokenKind::Use,
            "pub" => TokenKind::Pub,
            "in" => TokenKind::In,
            "mut" => TokenKind::Mut,
            "contract" => TokenKind::Contract,
            "leftover" => TokenKind::Leftover,
            "emit" => TokenKind::Emit,
            "unsafe" => TokenKind::Unsafe,
            "extern" => TokenKind::Extern,
            "guarantee" => TokenKind::Guarantee,
            "defer" => TokenKind::Defer,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "match" => TokenKind::Match,
            "for" => TokenKind::For,
            "while" => TokenKind::While,
            "loop" => TokenKind::Loop,
            "break" => TokenKind::Break,
            "continue" => TokenKind::Continue,
            "return" => TokenKind::Return,
            "as" => TokenKind::As,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "void" => TokenKind::Void,
            _ => TokenKind::Ident(s.to_string()),
        }
    }

    pub fn tokenize(&mut self) -> Result<Vec<Token>, String> {
        let mut tokens = Vec::new();
        loop {
            self.skip_ws_and_comments();
            let span = self.span();
            let b = match self.peek() {
                Some(c) => c,
                None => {
                    tokens.push(Token {
                        kind: TokenKind::Eof,
                        span,
                    });
                    break;
                }
            };

            let kind = match b {
                b'"' => self.lex_string(false)?,
                b'r' if self.peek_next() == Some(b'"') => {
                    self.advance();
                    self.lex_string(true)?
                }
                b'b' if self.peek_next() == Some(b'\'') => {
                    self.advance();
                    self.lex_char()?
                }
                b'\'' => self.lex_char()?,
                b'0'..=b'9' => self.lex_number()?,
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.lex_ident(),
                b'(' => { self.advance(); TokenKind::LParen }
                b')' => { self.advance(); TokenKind::RParen }
                b'[' => { self.advance(); TokenKind::LBracket }
                b']' => { self.advance(); TokenKind::RBracket }
                b'{' => { self.advance(); TokenKind::LBrace }
                b'}' => { self.advance(); TokenKind::RBrace }
                b',' => { self.advance(); TokenKind::Comma }
                b';' => { self.advance(); TokenKind::Semi }
                b'?' => { self.advance(); TokenKind::Question }
                b'@' => { self.advance(); TokenKind::At }
                b'~' => { self.advance(); TokenKind::Tilde }
                b':' => {
                    self.advance();
                    if self.peek() == Some(b':') {
                        self.advance();
                        TokenKind::ColonColon
                    } else {
                        TokenKind::Colon
                    }
                }
                b'.' => {
                    self.advance();
                    if self.peek() == Some(b'.') {
                        self.advance();
                        if self.peek() == Some(b'=') {
                            self.advance();
                            TokenKind::DotDotEq
                        } else {
                            TokenKind::DotDot
                        }
                    } else {
                        TokenKind::Dot
                    }
                }
                b'+' => {
                    self.advance();
                    if self.peek() == Some(b'=') { self.advance(); TokenKind::PlusEq } else { TokenKind::Plus }
                }
                b'-' => {
                    self.advance();
                    if self.peek() == Some(b'>') { self.advance(); TokenKind::Arrow }
                    else if self.peek() == Some(b'=') { self.advance(); TokenKind::MinusEq }
                    else { TokenKind::Minus }
                }
                b'*' => {
                    self.advance();
                    if self.peek() == Some(b'=') { self.advance(); TokenKind::StarEq } else { TokenKind::Star }
                }
                b'/' => {
                    self.advance();
                    if self.peek() == Some(b'=') { self.advance(); TokenKind::SlashEq } else { TokenKind::Slash }
                }
                b'%' => {
                    self.advance();
                    if self.peek() == Some(b'=') { self.advance(); TokenKind::PercentEq } else { TokenKind::Percent }
                }
                b'=' => {
                    self.advance();
                    if self.peek() == Some(b'=') { self.advance(); TokenKind::EqEq }
                    else if self.peek() == Some(b'>') { self.advance(); TokenKind::FatArrow }
                    else { TokenKind::Eq }
                }
                b'!' => {
                    self.advance();
                    if self.peek() == Some(b'=') { self.advance(); TokenKind::BangEq } else { TokenKind::Bang }
                }
                b'<' => {
                    self.advance();
                    if self.peek() == Some(b'=') { self.advance(); TokenKind::LtEq }
                    else if self.peek() == Some(b'<') { self.advance(); TokenKind::Shl }
                    else { TokenKind::Lt }
                }
                b'>' => {
                    self.advance();
                    if self.peek() == Some(b'=') { self.advance(); TokenKind::GtEq }
                    else if self.peek() == Some(b'>') { self.advance(); TokenKind::Shr }
                    else { TokenKind::Gt }
                }
                b'&' => {
                    self.advance();
                    if self.peek() == Some(b'&') { self.advance(); TokenKind::AmpAmp }
                    else if self.peek() == Some(b'=') { self.advance(); TokenKind::AmpEq }
                    else { TokenKind::Amp }
                }
                b'|' => {
                    self.advance();
                    if self.peek() == Some(b'|') { self.advance(); TokenKind::PipePipe }
                    else if self.peek() == Some(b'=') { self.advance(); TokenKind::PipeEq }
                    else { TokenKind::Pipe }
                }
                b'^' => {
                    self.advance();
                    if self.peek() == Some(b'=') { self.advance(); TokenKind::CaretEq } else { TokenKind::Caret }
                }
                _ => {
                    return Err(format!(
                        "unexpected character '{}' at {}:{}",
                        b as char, span.line, span.col
                    ));
                }
            };
            tokens.push(Token { kind, span });
        }
        Ok(tokens)
    }
}

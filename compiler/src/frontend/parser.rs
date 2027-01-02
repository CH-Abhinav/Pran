use crate::ast::*;
use crate::lexer::{Lexer, Span, StrPart, Token, TokenKind};

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    allow_struct_lit: bool,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            allow_struct_lit: true,
        }
    }

    pub fn parse_str(src: &str) -> Result<Program, String> {
        let mut lex = Lexer::new(src);
        let tokens = lex.tokenize()?;
        let mut p = Parser::new(tokens);
        p.parse_program()
    }

    pub fn parse_expr_str(src: &str) -> Result<Expr, String> {
        let mut lex = Lexer::new(src);
        let tokens = lex.tokenize()?;
        let mut p = Parser::new(tokens);
        p.parse_expr()
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn peek_n(&self, n: usize) -> &TokenKind {
        self.tokens
            .get(self.pos + n)
            .map(|t| &t.kind)
            .unwrap_or(&TokenKind::Eof)
    }

    fn span(&self) -> Span {
        self.peek().span
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len().saturating_sub(1) {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.peek_kind() == kind {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, what: &str) -> Result<Token, String> {
        if self.peek_kind() == kind {
            Ok(self.advance())
        } else {
            let s = self.span();
            Err(format!(
                "parse error at {}:{}: expected {}, got {:?}",
                s.line, s.col, what, self.peek_kind()
            ))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<String, String> {
        match self.advance().kind {
            TokenKind::Ident(s) => Ok(s),
            TokenKind::Void => Ok("void".to_string()),
            TokenKind::In => Ok("in".to_string()),
            TokenKind::Emit => Ok("emit".to_string()),
            TokenKind::Leftover => Ok("leftover".to_string()),
            TokenKind::Unsafe => Ok("unsafe".to_string()),
            other => {
                let s = self.span();
                Err(format!(
                    "parse error at {}:{}: expected {}, got {:?}",
                    s.line, s.col, what, other
                ))
            }
        }
    }

    fn eat_semis(&mut self) {
        while self.eat(&TokenKind::Semi) {}
    }

    pub fn parse_program(&mut self) -> Result<Program, String> {
        let mut items = Vec::new();
        while self.peek_kind() != &TokenKind::Eof {
            self.eat_semis();
            if self.peek_kind() == &TokenKind::Eof {
                break;
            }
            items.push(self.parse_top_item()?);
        }
        Ok(Program { items })
    }

    fn parse_attrs(&mut self) -> Result<Vec<(String, Vec<String>)>, String> {
        let mut attrs = Vec::new();
        while self.eat(&TokenKind::At) {
            let name = self.expect_ident("attribute name")?;
            let mut args = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while self.peek_kind() != &TokenKind::RParen && self.peek_kind() != &TokenKind::Eof {
                    if self.eat(&TokenKind::At) {
                        args.push(self.expect_ident("attribute arg")?);
                    } else {
                        match self.advance().kind {
                            TokenKind::Ident(s) => args.push(s),
                            TokenKind::Int(n, _) => args.push(n.to_string()),
                            TokenKind::Str(s) => args.push(s),
                            TokenKind::Colon | TokenKind::Eq => continue,
                            other => {
                                return Err(format!("unexpected attr arg {:?}", other));
                            }
                        }
                    }
                    self.eat(&TokenKind::Comma);
                }
                self.expect(&TokenKind::RParen, ")")?;
            }
            attrs.push((name, args));
        }
        Ok(attrs)
    }

    fn apply_fn_attrs(raw: &[(String, Vec<String>)]) -> FnAttrs {
        let mut a = FnAttrs::default();
        for (name, _) in raw {
            match name.as_str() {
                "checkfree" => a.is_checkfree = true,
                "fastmath" | "fast_math" | "reassoc" => a.is_fastmath = true,
                "replay" => a.is_replay = true,
                "gpu" => a.is_gpu = true,
                "inline" => a.is_inline = true,
                "export_c" => a.is_export_c = true,
                "wasm" => a.is_wasm = true,
                _ => {}
            }
        }
        a
    }

    fn parse_top_item(&mut self) -> Result<TopItem, String> {
        let raw_attrs = self.parse_attrs()?;
        let is_pub = self.eat(&TokenKind::Pub);

        match self.peek_kind() {
            TokenKind::Use => Ok(TopItem::Use(self.parse_use()?)),
            TokenKind::Struct => Ok(TopItem::Struct(self.parse_struct(is_pub, false)?)),
            TokenKind::Ident(s) if s == "soa" && self.peek_n(1) == &TokenKind::Struct => {
                self.advance();
                Ok(TopItem::Struct(self.parse_struct(is_pub, true)?))
            }
            TokenKind::Enum => Ok(TopItem::Enum(self.parse_enum(is_pub)?)),
            TokenKind::Impl => Ok(TopItem::Impl(self.parse_impl()?)),
            TokenKind::Extern => Ok(TopItem::Extern(self.parse_extern()?)),
            TokenKind::Const => Ok(TopItem::Const(self.parse_const(is_pub)?)),
            TokenKind::Fun | TokenKind::Pfun => {
                let attrs = Self::apply_fn_attrs(&raw_attrs);
                Ok(TopItem::Fn(self.parse_fn(is_pub, attrs, None)?))
            }
            other => {
                let s = self.span();
                Err(format!(
                    "parse error at {}:{}: unexpected top-level token {:?}",
                    s.line, s.col, other
                ))
            }
        }
    }

    fn parse_use(&mut self) -> Result<UseDecl, String> {
        let span = self.span();
        self.expect(&TokenKind::Use, "use")?;
        if let TokenKind::Ident(s) = self.peek_kind().clone() {
            if s == "c" && matches!(self.peek_n(1), TokenKind::Str(_)) {
                self.advance();
                if let TokenKind::Str(h) = self.advance().kind {
                    self.eat_semis();
                    return Ok(UseDecl {
                        path: vec![],
                        kind: UseKind::C(h),
                        span,
                    });
                }
            }
            if s == "jar" && matches!(self.peek_n(1), TokenKind::Str(_)) {
                self.advance();
                if let TokenKind::Str(j) = self.advance().kind {
                    self.eat_semis();
                    return Ok(UseDecl {
                        path: vec![],
                        kind: UseKind::Jar(j),
                        span,
                    });
                }
            }
        }
        let mut path = vec![self.expect_ident("module path")?];
        let mut kind = UseKind::Module;
        while self.eat(&TokenKind::Dot) {
            if self.eat(&TokenKind::LBrace) {
                let mut items = Vec::new();
                while self.peek_kind() != &TokenKind::RBrace && self.peek_kind() != &TokenKind::Eof {
                    items.push(self.expect_ident("import item")?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace, "}")?;
                kind = UseKind::Items(items);
                break;
            }
            path.push(self.expect_ident("module segment")?);
        }
        if self.eat(&TokenKind::As) {
            let alias = self.expect_ident("alias")?;
            kind = UseKind::Alias(alias);
        }
        self.eat_semis();
        Ok(UseDecl { path, kind, span })
    }

    fn parse_type_params(&mut self) -> Result<Vec<String>, String> {
        let mut tps = Vec::new();
        if self.eat(&TokenKind::LBracket) {
            while self.peek_kind() != &TokenKind::RBracket && self.peek_kind() != &TokenKind::Eof {
                tps.push(self.expect_ident("type param")?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBracket, "]")?;
        }
        Ok(tps)
    }

    fn parse_struct(&mut self, is_pub: bool, is_soa: bool) -> Result<StructDecl, String> {
        let span = self.span();
        self.expect(&TokenKind::Struct, "struct")?;
        let name = self.expect_ident("struct name")?;
        let type_params = self.parse_type_params()?;
        self.expect(&TokenKind::LBrace, "{")?;
        let mut fields = Vec::new();
        while self.peek_kind() != &TokenKind::RBrace && self.peek_kind() != &TokenKind::Eof {
            self.eat_semis();
            if self.peek_kind() == &TokenKind::RBrace {
                break;
            }
            let fspan = self.span();
            let vis = if self.eat(&TokenKind::Pub) {
                if self.eat(&TokenKind::LParen) {
                    let mode = self.expect_ident("visibility modifier")?;
                    self.expect(&TokenKind::RParen, ")")?;
                    if mode == "read" {
                        FieldVis::PubRead
                    } else {
                        FieldVis::Pub
                    }
                } else {
                    FieldVis::Pub
                }
            } else {
                FieldVis::Private
            };
            let fname = self.expect_ident("field name")?;
            self.expect(&TokenKind::Colon, ":")?;
            let fty = self.parse_type()?;
            fields.push(FieldDecl {
                vis,
                name: fname,
                ty: fty,
                span: fspan,
            });
            self.eat(&TokenKind::Comma);
            self.eat_semis();
        }
        self.expect(&TokenKind::RBrace, "}")?;
        Ok(StructDecl {
            is_pub,
            is_soa,
            name,
            type_params,
            fields,
            span,
        })
    }

    fn parse_enum(&mut self, is_pub: bool) -> Result<EnumDecl, String> {
        let span = self.span();
        self.expect(&TokenKind::Enum, "enum")?;
        let name = self.expect_ident("enum name")?;
        let type_params = self.parse_type_params()?;
        self.expect(&TokenKind::LBrace, "{")?;
        let mut variants = Vec::new();
        while self.peek_kind() != &TokenKind::RBrace && self.peek_kind() != &TokenKind::Eof {
            self.eat_semis();
            if self.peek_kind() == &TokenKind::RBrace {
                break;
            }
            let vspan = self.span();
            let vname = self.expect_ident("variant name")?;
            let mut fields = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while self.peek_kind() != &TokenKind::RParen && self.peek_kind() != &TokenKind::Eof {
                    fields.push(self.parse_type()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, ")")?;
            }
            variants.push(VariantDecl {
                name: vname,
                fields,
                span: vspan,
            });
            self.eat(&TokenKind::Comma);
            self.eat_semis();
        }
        self.expect(&TokenKind::RBrace, "}")?;
        Ok(EnumDecl {
            is_pub,
            name,
            type_params,
            variants,
            span,
        })
    }

    fn parse_impl(&mut self) -> Result<ImplBlock, String> {
        let span = self.span();
        self.expect(&TokenKind::Impl, "impl")?;
        let type_params = self.parse_type_params()?;
        let target_name = self.expect_ident("impl target type")?;
        if self.peek_kind() == &TokenKind::LBracket {
            let _ = self.parse_type_params()?;
        }
        self.expect(&TokenKind::LBrace, "{")?;
        let mut methods = Vec::new();
        while self.peek_kind() != &TokenKind::RBrace && self.peek_kind() != &TokenKind::Eof {
            self.eat_semis();
            if self.peek_kind() == &TokenKind::RBrace {
                break;
            }
            let raw_attrs = self.parse_attrs()?;
            let is_pub = self.eat(&TokenKind::Pub);
            let attrs = Self::apply_fn_attrs(&raw_attrs);
            if matches!(self.peek_kind(), TokenKind::Ident(s) if s == "new")
                && self.peek_n(1) == &TokenKind::LParen
            {
                let cspan = self.span();
                self.advance(); // new
                let params = self.parse_param_list()?;
                let ret_ty = if self.eat(&TokenKind::Arrow) {
                    self.parse_type()?
                } else {
                    Type::Named(target_name.clone(), vec![])
                };
                let body = self.parse_block()?;
                methods.push(FnDecl {
                    is_pub,
                    kind: FnKind::Fun,
                    pfun_mod: PfunMod::default(),
                    attrs,
                    name: format!("{}__new", target_name),
                    owner_type: Some(target_name.clone()),
                    is_ctor: true,
                    type_params: type_params.clone(),
                    params,
                    ret_ty,
                    body,
                    span: cspan,
                });
            } else {
                let mut m = self.parse_fn(is_pub, attrs, Some(target_name.clone()))?;
                m.name = format!("{}__{}", target_name, m.name);
                methods.push(m);
            }
        }
        self.expect(&TokenKind::RBrace, "}")?;
        Ok(ImplBlock {
            type_params,
            target_name,
            methods,
            span,
        })
    }

    fn parse_extern(&mut self) -> Result<ExternBlock, String> {
        let span = self.span();
        self.expect(&TokenKind::Extern, "extern")?;
        let abi = match self.advance().kind {
            TokenKind::Str(s) => s,
            other => {
                return Err(format!("expected extern ABI string, got {:?}", other));
            }
        };
        let lib_path = if let TokenKind::Str(p) = self.peek_kind().clone() {
            self.advance();
            Some(p)
        } else {
            None
        };
        self.expect(&TokenKind::LBrace, "{")?;
        let mut fns = Vec::new();
        while self.peek_kind() != &TokenKind::RBrace && self.peek_kind() != &TokenKind::Eof {
            self.eat_semis();
            if self.peek_kind() == &TokenKind::RBrace {
                break;
            }
            let fspan = self.span();
            let mut guarantees = Vec::new();
            let _raw_attrs = self.parse_attrs()?;
            for (an, _) in &_raw_attrs {
                guarantees.push(an.clone());
            }
            if self.eat(&TokenKind::Guarantee) {
                self.expect(&TokenKind::LParen, "(")?;
                while self.peek_kind() != &TokenKind::RParen && self.peek_kind() != &TokenKind::Eof {
                    self.eat(&TokenKind::At);
                    guarantees.push(self.expect_ident("guarantee flag")?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, ")")?;
            }
            let kind = if self.eat(&TokenKind::Pfun) {
                FnKind::Pfun
            } else {
                self.expect(&TokenKind::Fun, "fun or pfun")?;
                FnKind::Fun
            };
            let first = self.expect_ident("extern function name")?;
            let (jvm_class, jvm_method, name) = if self.eat(&TokenKind::Dot) {
                let m = self.expect_ident("JVM method name")?;
                let mangled = format!("{}_{}", first.replace('.', "_"), m);
                (Some(first), Some(m), mangled)
            } else {
                (None, None, first)
            };
            let params = self.parse_param_list()?;
            let ret_ty = if self.eat(&TokenKind::Arrow) {
                self.parse_type()?
            } else {
                Type::void()
            };
            self.eat_semis();
            fns.push(ExternFn {
                kind,
                guarantees,
                name,
                jvm_class,
                jvm_method,
                params,
                ret_ty,
                span: fspan,
            });
        }
        self.expect(&TokenKind::RBrace, "}")?;
        Ok(ExternBlock {
            abi,
            lib_path,
            fns,
            span,
        })
    }

    fn parse_const(&mut self, is_pub: bool) -> Result<ConstDecl, String> {
        let span = self.span();
        self.expect(&TokenKind::Const, "const")?;
        let name = self.expect_ident("const name")?;
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "=")?;
        let expr = self.parse_expr()?;
        self.eat_semis();
        Ok(ConstDecl {
            is_pub,
            name,
            ty,
            expr,
            span,
        })
    }

    fn parse_pfun_mod(&mut self) -> Result<PfunMod, String> {
        let mut pm = PfunMod::default();
        if !self.eat(&TokenKind::LParen) {
            return Ok(pm);
        }
        while self.peek_kind() != &TokenKind::RParen && self.peek_kind() != &TokenKind::Eof {
            if self.eat(&TokenKind::Unsafe) {
                pm.allow_unsafe = true;
            } else {
                let opt = self.expect_ident("pfun modifier")?;
                match opt.as_str() {
                    "io" => pm.allow_io = true,
                    "unsafe" => pm.allow_unsafe = true,
                    "budget" => {
                        self.expect(&TokenKind::Colon, ":")?;
                        if let TokenKind::Int(n, _) = self.advance().kind {
                            let mut bytes = n as u64;
                            if self.eat(&TokenKind::Dot) {
                                let unit = self.expect_ident("size unit")?;
                                bytes *= match unit.as_str() {
                                    "kb" | "KB" => 1024,
                                    "mb" | "MB" => 1024 * 1024,
                                    "gb" | "GB" => 1024 * 1024 * 1024,
                                    _ => 1,
                                };
                            }
                            pm.budget_bytes = Some(bytes);
                        }
                    }
                    _ => {}
                }
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, ")")?;
        Ok(pm)
    }

    fn parse_fn(
        &mut self,
        is_pub: bool,
        attrs: FnAttrs,
        owner_type: Option<String>,
    ) -> Result<FnDecl, String> {
        let span = self.span();
        let (kind, pfun_mod) = if self.eat(&TokenKind::Pfun) {
            let pm = self.parse_pfun_mod()?;
            (FnKind::Pfun, pm)
        } else {
            self.expect(&TokenKind::Fun, "fun")?;
            (FnKind::Fun, PfunMod::default())
        };
        let name = self.expect_ident("function name")?;
        let type_params = self.parse_type_params()?;
        let params = self.parse_param_list()?;
        let ret_ty = if self.eat(&TokenKind::Arrow) {
            self.parse_type()?
        } else {
            Type::void()
        };
        let body = self.parse_block()?;
        Ok(FnDecl {
            is_pub,
            kind,
            pfun_mod,
            attrs,
            name,
            owner_type,
            is_ctor: false,
            type_params,
            params,
            ret_ty,
            body,
            span,
        })
    }

    fn parse_param_list(&mut self) -> Result<Vec<Param>, String> {
        self.expect(&TokenKind::LParen, "(")?;
        let mut params = Vec::new();
        while self.peek_kind() != &TokenKind::RParen && self.peek_kind() != &TokenKind::Eof {
            let pspan = self.span();
            let raw_attrs = self.parse_attrs()?;
            let pattrs: Vec<String> = raw_attrs.into_iter().map(|(k, _)| k).collect();
            let contract = if self.eat(&TokenKind::Contract) {
                if self.eat(&TokenKind::In) {
                    ContractMode::In
                } else if self.eat(&TokenKind::Emit) {
                    ContractMode::Emit
                } else {
                    ContractMode::In
                }
            } else {
                ContractMode::None
            };
            let mode = if self.eat(&TokenKind::Mut) {
                ParamMode::Mut
            } else {
                let _ = self.eat(&TokenKind::In);
                ParamMode::In
            };
            let name = self.expect_ident("parameter name")?;
            let ty = if name == "self" && self.peek_kind() != &TokenKind::Colon {
                Type::Named("Self".to_string(), vec![])
            } else {
                self.expect(&TokenKind::Colon, ":")?;
                self.parse_type()?
            };
            let default = if self.eat(&TokenKind::Eq) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            params.push(Param {
                mode,
                contract,
                attrs: pattrs,
                name,
                ty,
                default,
                span: pspan,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, ")")?;
        Ok(params)
    }

    fn parse_type(&mut self) -> Result<Type, String> {
        if self.eat(&TokenKind::Leftover) {
            self.expect(&TokenKind::LBracket, "[")?;
            let inner = self.parse_type()?;
            self.expect(&TokenKind::RBracket, "]")?;
            let mut ty = Type::Leftover(Box::new(inner));
            if self.eat(&TokenKind::Bang) {
                let err = self.parse_base_type()?;
                ty = Type::Result(Box::new(ty), Box::new(err));
            }
            return Ok(ty);
        }
        let mut ty = self.parse_base_type()?;
        if self.eat(&TokenKind::Question) {
            ty = Type::Option(Box::new(ty));
        }
        if self.eat(&TokenKind::Bang) {
            let err = self.parse_base_type()?;
            ty = Type::Result(Box::new(ty), Box::new(err));
        }
        Ok(ty)
    }

    fn parse_base_type(&mut self) -> Result<Type, String> {
        if self.eat(&TokenKind::LBracket) {
            let elem = self.parse_type()?;
            self.expect(&TokenKind::Semi, ";")?;
            let len = match self.advance().kind {
                TokenKind::Int(n, _) if n >= 0 => n as usize,
                other => return Err(format!("expected array length integer, got {:?}", other)),
            };
            self.expect(&TokenKind::RBracket, "]")?;
            return Ok(Type::Array(Box::new(elem), len));
        }
        if self.eat(&TokenKind::Void) {
            return Ok(Type::void());
        }
        let mut name = self.expect_ident("type name")?;
        while self.eat(&TokenKind::Dot) {
            let seg = self.expect_ident("type segment")?;
            name.push('.');
            name.push_str(&seg);
        }
        let mut args = Vec::new();
        if self.eat(&TokenKind::LBracket) {
            while self.peek_kind() != &TokenKind::RBracket && self.peek_kind() != &TokenKind::Eof {
                args.push(self.parse_type()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBracket, "]")?;
        }
        if name == "Option" && args.len() == 1 {
            return Ok(Type::Option(Box::new(args.remove(0))));
        }
        if name == "Result" && args.len() == 2 {
            let ok = args.remove(0);
            let err = args.remove(0);
            return Ok(Type::Result(Box::new(ok), Box::new(err)));
        }
        Ok(Type::Named(name, args))
    }

    fn parse_block(&mut self) -> Result<Block, String> {
        let span = self.span();
        self.expect(&TokenKind::LBrace, "{")?;
        let mut stmts = Vec::new();
        let mut tail: Option<Box<Expr>> = None;

        while self.peek_kind() != &TokenKind::RBrace && self.peek_kind() != &TokenKind::Eof {
            self.eat_semis();
            if self.peek_kind() == &TokenKind::RBrace {
                break;
            }
            let stmt = self.parse_stmt()?;
            if self.peek_kind() == &TokenKind::RBrace {
                if let Stmt::Expr {
                    expr,
                    has_semi: false,
                    ..
                } = stmt
                {
                    tail = Some(Box::new(expr));
                    break;
                }
            }
            stmts.push(stmt);
        }
        self.expect(&TokenKind::RBrace, "}")?;
        Ok(Block { stmts, tail, span })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        let span = self.span();
        match self.peek_kind() {
            TokenKind::Let => {
                self.advance();
                let name = self.expect_ident("variable name")?;
                let ty = if self.eat(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(&TokenKind::Eq, "=")?;
                let expr = self.parse_expr()?;
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Let { name, ty, expr, span })
            }
            TokenKind::Var => {
                self.advance();
                let name = self.expect_ident("variable name")?;
                let ty = if self.eat(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(&TokenKind::Eq, "=")?;
                let expr = self.parse_expr()?;
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Var { name, ty, expr, span })
            }
            TokenKind::Defer => {
                self.advance();
                let expr = if self.peek_kind() == &TokenKind::LBrace {
                    Expr::Block(self.parse_block()?)
                } else {
                    self.parse_expr()?
                };
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Defer { expr, span })
            }
            TokenKind::Return => {
                self.advance();
                let has_val = !matches!(
                    self.peek_kind(),
                    TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof
                ) && self.peek().span.line == span.line;
                let expr = if has_val {
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Return { expr, span })
            }
            TokenKind::Break => {
                self.advance();
                let has_val = !matches!(
                    self.peek_kind(),
                    TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof
                ) && self.peek().span.line == span.line;
                let expr = if has_val {
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Break { expr, span })
            }
            TokenKind::Continue => {
                self.advance();
                self.eat(&TokenKind::Semi);
                Ok(Stmt::Continue { span })
            }
            _ => {
                let expr = self.parse_expr()?;
                let has_semi = self.eat(&TokenKind::Semi);
                Ok(Stmt::Expr {
                    expr,
                    has_semi,
                    span,
                })
            }
        }
    }

    fn parse_expr(&mut self) -> Result<Expr, String> {
        self.parse_assign()
    }

    fn parse_assign(&mut self) -> Result<Expr, String> {
        let lhs = self.parse_binary(0)?;
        let op = match self.peek_kind() {
            TokenKind::Eq => Some(AssignOp::Assign),
            TokenKind::PlusEq => Some(AssignOp::AddAssign),
            TokenKind::MinusEq => Some(AssignOp::SubAssign),
            TokenKind::StarEq => Some(AssignOp::MulAssign),
            TokenKind::SlashEq => Some(AssignOp::DivAssign),
            TokenKind::PercentEq => Some(AssignOp::RemAssign),
            TokenKind::AmpEq => Some(AssignOp::AndAssign),
            TokenKind::PipeEq => Some(AssignOp::OrAssign),
            TokenKind::CaretEq => Some(AssignOp::XorAssign),
            _ => None,
        };
        if let Some(op) = op {
            let span = self.span();
            self.advance();
            let rhs = self.parse_assign()?;
            return Ok(Expr::Assign {
                op,
                target: Box::new(lhs),
                value: Box::new(rhs),
                span,
            });
        }
        Ok(lhs)
    }

    fn binop_info(kind: &TokenKind) -> Option<(u8, BinOp)> {
        match kind {
            TokenKind::PipePipe => Some((1, BinOp::Or)),
            TokenKind::AmpAmp => Some((2, BinOp::And)),
            TokenKind::Pipe => Some((3, BinOp::BitOr)),
            TokenKind::Caret => Some( (4, BinOp::BitXor)),
            TokenKind::Amp => Some((5, BinOp::BitAnd)),
            TokenKind::EqEq => Some((6, BinOp::Eq)),
            TokenKind::BangEq => Some((6, BinOp::Ne)),
            TokenKind::Lt => Some((7, BinOp::Lt)),
            TokenKind::LtEq => Some((7, BinOp::Le)),
            TokenKind::Gt => Some((7, BinOp::Gt)),
            TokenKind::GtEq => Some((7, BinOp::Ge)),
            TokenKind::Shl => Some((8, BinOp::Shl)),
            TokenKind::Shr => Some((8, BinOp::Shr)),
            TokenKind::Plus => Some((9, BinOp::Add)),
            TokenKind::Minus => Some((9, BinOp::Sub)),
            TokenKind::Star => Some((10, BinOp::Mul)),
            TokenKind::Slash => Some((10, BinOp::Div)),
            TokenKind::Percent => Some((10, BinOp::Rem)),
            _ => None,
        }
    }

    fn parse_binary(&mut self, min_prec: u8) -> Result<Expr, String> {
        let mut lhs = self.parse_cast()?;
        loop {
            let Some((prec, op)) = Self::binop_info(self.peek_kind()) else {
                break;
            };
            if prec < min_prec {
                break;
            }
            let span = self.span();
            self.advance();
            let rhs = self.parse_binary(prec + 1)?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_cast(&mut self) -> Result<Expr, String> {
        let mut expr = self.parse_unary()?;
        while self.eat(&TokenKind::As) {
            let span = self.span();
            let ty = self.parse_base_type()?;
            expr = Expr::Cast {
                expr: Box::new(expr),
                ty,
                span,
            };
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        let span = self.span();
        match self.peek_kind() {
            TokenKind::Minus => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::Neg,
                    expr: Box::new(e),
                    span,
                })
            }
            TokenKind::Bang => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::Not,
                    expr: Box::new(e),
                    span,
                })
            }
            TokenKind::Tilde => {
                self.advance();
                let e = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnOp::BitNot,
                    expr: Box::new(e),
                    span,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn is_type_name_hint(s: &str) -> bool {
        matches!(
            s,
            "i8" | "i16"
                | "i32"
                | "i64"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "usize"
                | "f32"
                | "f64"
                | "bool"
                | "char"
                | "str"
                | "void"
                | "Slice"
                | "Slab"
                | "Bucket"
                | "Option"
                | "Result"
                | "String"
        ) || s.chars().next().is_some_and(|c| c.is_ascii_uppercase())
    }

    fn try_parse_type_args(&mut self) -> Option<Vec<Type>> {
        if self.peek_kind() != &TokenKind::LBracket {
            return None;
        }
        let saved = self.pos;
        // Peek first token after '['
        match self.peek_n(1) {
            TokenKind::Ident(s) if Self::is_type_name_hint(s) => {}
            TokenKind::Void => {}
            _ => return None,
        }
        self.advance(); // '['
        let mut args = Vec::new();
        while self.peek_kind() != &TokenKind::RBracket && self.peek_kind() != &TokenKind::Eof {
            match self.parse_type() {
                Ok(t) => args.push(t),
                Err(_) => {
                    self.pos = saved;
                    return None;
                }
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        if !self.eat(&TokenKind::RBracket) {
            self.pos = saved;
            return None;
        }
        // Must be followed by '(' or '{' to be unambiguous generic call/struct lit
        if matches!(self.peek_kind(), TokenKind::LParen | TokenKind::LBrace) {
            Some(args)
        } else {
            self.pos = saved;
            None
        }
    }

    fn prev_span(&self) -> Span {
        if self.pos > 0 {
            self.tokens[self.pos - 1].span
        } else {
            self.span()
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, String> {
        let mut expr = self.parse_primary()?;
        loop {
            let prev_line = self.prev_span().line;
            match self.peek_kind() {
                TokenKind::LParen => {
                    let span = self.span();
                    // Never treat `(` on a new line as a postfix call (e.g. after `if c { return 0 }\n(a + b) * 2`)
                    if span.line > prev_line {
                        break;
                    }
                    let args = self.parse_call_args()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        type_args: vec![],
                        args,
                        span,
                    };
                }
                TokenKind::LBracket => {
                    let span = self.span();
                    // Never treat `[` on a new line as a postfix index or generic call
                    if span.line > prev_line {
                        break;
                    }
                    if let Some(targs) = self.try_parse_type_args() {
                        let span = self.span();
                        if self.peek_kind() == &TokenKind::LParen {
                            let args = self.parse_call_args()?;
                            expr = Expr::Call {
                                callee: Box::new(expr),
                                type_args: targs,
                                args,
                                span,
                            };
                        } else if self.allow_struct_lit && self.peek_kind() == &TokenKind::LBrace {
                            let name = match expr {
                                Expr::Ident(n, _) => n,
                                Expr::Path(p, _) => p.join("."),
                                _ => return Err("invalid struct literal name".to_string()),
                            };
                            let fields = self.parse_struct_lit_fields()?;
                            expr = Expr::StructLit {
                                name,
                                type_args: targs,
                                fields,
                                span,
                            };
                        }
                    } else {
                        self.advance(); // '['
                        let idx = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket, "]")?;
                        expr = Expr::Index {
                            target: Box::new(expr),
                            index: Box::new(idx),
                            span,
                        };
                    }
                }
                TokenKind::Dot => {
                    let span = self.span();
                    self.advance();
                    let field = self.expect_ident("field or method name")?;
                    expr = Expr::Field {
                        target: Box::new(expr),
                        field,
                        span,
                    };
                }
                TokenKind::ColonColon => {
                    let span = self.span();
                    self.advance();
                    let seg = self.expect_ident("path segment")?;
                    expr = match expr {
                        Expr::Ident(a, _) => Expr::Path(vec![a, seg], span),
                        Expr::Path(mut p, _) => {
                            p.push(seg);
                            Expr::Path(p, span)
                        }
                        _ => return Err("invalid '::' path target".to_string()),
                    };
                }
                TokenKind::Question => {
                    let span = self.span();
                    self.advance();
                    expr = Expr::Try {
                        expr: Box::new(expr),
                        span,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, String> {
        self.expect(&TokenKind::LParen, "(")?;
        let mut args = Vec::new();
        while self.peek_kind() != &TokenKind::RParen && self.peek_kind() != &TokenKind::Eof {
            let is_contract = if self.eat(&TokenKind::Contract) {
                self.expect(&TokenKind::LParen, "(")?;
                true
            } else {
                false
            };
            let is_mut = self.eat(&TokenKind::Mut);
            if !is_mut {
                let _ = self.eat(&TokenKind::In);
            }
            let expr = self.parse_expr()?;
            if is_contract {
                self.expect(&TokenKind::RParen, ")")?;
            }
            args.push(CallArg {
                is_mut,
                is_contract,
                expr,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, ")")?;
        Ok(args)
    }

    fn parse_struct_lit_fields(&mut self) -> Result<Vec<(String, Expr)>, String> {
        self.expect(&TokenKind::LBrace, "{")?;
        let mut fields = Vec::new();
        while self.peek_kind() != &TokenKind::RBrace && self.peek_kind() != &TokenKind::Eof {
            let fname = self.expect_ident("field name")?;
            self.expect(&TokenKind::Colon, ":")?;
            let fval = self.parse_expr()?;
            fields.push((fname, fval));
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "}")?;
        Ok(fields)
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        let span = self.span();
        match self.peek_kind().clone() {
            TokenKind::Int(n, suf) => {
                self.advance();
                Ok(Expr::Int(n, suf, span))
            }
            TokenKind::Float(f, suf) => {
                self.advance();
                Ok(Expr::Float(f, suf, span))
            }
            TokenKind::True => {
                self.advance();
                Ok(Expr::Bool(true, span))
            }
            TokenKind::False => {
                self.advance();
                Ok(Expr::Bool(false, span))
            }
            TokenKind::Char(c) => {
                self.advance();
                Ok(Expr::Char(c, span))
            }
            TokenKind::Str(s) => {
                self.advance();
                Ok(Expr::Str(s, span))
            }
            TokenKind::InterpStr(parts) => {
                self.advance();
                let mut out = Vec::new();
                for part in parts {
                    match part {
                        StrPart::Lit(s) => out.push(InterpPart::Lit(s)),
                        StrPart::Expr(es) => {
                            let e = Parser::parse_expr_str(&es)?;
                            out.push(InterpPart::Expr(Box::new(e)));
                        }
                    }
                }
                Ok(Expr::InterpStr(out, span))
            }
            TokenKind::LParen => {
                self.advance();
                let prev = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let e = self.parse_expr()?;
                self.allow_struct_lit = prev;
                self.expect(&TokenKind::RParen, ")")?;
                Ok(e)
            }
            TokenKind::LBracket => {
                self.advance();
                let mut elems = Vec::new();
                while self.peek_kind() != &TokenKind::RBracket && self.peek_kind() != &TokenKind::Eof {
                    elems.push(self.parse_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket, "]")?;
                Ok(Expr::ArrayLit { elems, span })
            }
            TokenKind::LBrace => Ok(Expr::Block(self.parse_block()?)),
            TokenKind::If => self.parse_if(),
            TokenKind::Match => self.parse_match(),
            TokenKind::Loop => {
                self.advance();
                let body = self.parse_block()?;
                Ok(Expr::Loop { body, span })
            }
            TokenKind::While => {
                self.advance();
                let prev = self.allow_struct_lit;
                self.allow_struct_lit = false;
                let cond = self.parse_expr()?;
                self.allow_struct_lit = prev;
                let body = self.parse_block()?;
                Ok(Expr::While {
                    cond: Box::new(cond),
                    body,
                    span,
                })
            }
            TokenKind::For => self.parse_for(false),
            TokenKind::Const => {
                self.advance();
                self.parse_for(true)
            }
            TokenKind::Ident(name) => {
                self.advance();
                if self.allow_struct_lit
                    && name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    && self.peek_kind() == &TokenKind::LBrace
                {
                    let fields = self.parse_struct_lit_fields()?;
                    return Ok(Expr::StructLit {
                        name,
                        type_args: vec![],
                        fields,
                        span,
                    });
                }
                Ok(Expr::Ident(name, span))
            }
            other => Err(format!(
                "parse error at {}:{}: unexpected expression token {:?}",
                span.line, span.col, other
            )),
        }
    }

    fn parse_if(&mut self) -> Result<Expr, String> {
        let span = self.span();
        self.expect(&TokenKind::If, "if")?;
        let prev = self.allow_struct_lit;
        self.allow_struct_lit = false;
        let cond = self.parse_expr()?;
        self.allow_struct_lit = prev;
        let then_blk = self.parse_block()?;
        let else_expr = if self.eat(&TokenKind::Else) {
            if self.peek_kind() == &TokenKind::If {
                Some(Box::new(self.parse_if()?))
            } else {
                Some(Box::new(Expr::Block(self.parse_block()?)))
            }
        } else {
            None
        };
        Ok(Expr::If {
            cond: Box::new(cond),
            then_blk,
            else_expr,
            span,
        })
    }

    fn parse_for(&mut self, is_const: bool) -> Result<Expr, String> {
        let span = self.span();
        self.expect(&TokenKind::For, "for")?;
        let var = self.expect_ident("loop variable")?;
        self.expect(&TokenKind::In, "in")?;
        let prev = self.allow_struct_lit;
        self.allow_struct_lit = false;
        let start = self.parse_expr()?;
        let inclusive = if self.eat(&TokenKind::DotDotEq) {
            true
        } else {
            self.expect(&TokenKind::DotDot, ".. or ..=")?;
            false
        };
        let end = self.parse_expr()?;
        self.allow_struct_lit = prev;
        let body = self.parse_block()?;
        if is_const {
            Ok(Expr::ConstFor {
                var,
                start: Box::new(start),
                end: Box::new(end),
                inclusive,
                body,
                span,
            })
        } else {
            Ok(Expr::For {
                var,
                start: Box::new(start),
                end: Box::new(end),
                inclusive,
                body,
                span,
            })
        }
    }

    fn parse_match(&mut self) -> Result<Expr, String> {
        let span = self.span();
        self.expect(&TokenKind::Match, "match")?;
        let prev = self.allow_struct_lit;
        self.allow_struct_lit = false;
        let expr = self.parse_expr()?;
        self.allow_struct_lit = prev;
        self.expect(&TokenKind::LBrace, "{")?;
        let mut arms = Vec::new();
        while self.peek_kind() != &TokenKind::RBrace && self.peek_kind() != &TokenKind::Eof {
            let aspan = self.span();
            let pattern = self.parse_pattern()?;
            self.expect(&TokenKind::FatArrow, "=>")?;
            let body = if self.peek_kind() == &TokenKind::LBrace {
                Expr::Block(self.parse_block()?)
            } else {
                self.parse_expr()?
            };
            arms.push(MatchArm {
                pattern,
                body,
                span: aspan,
            });
            self.eat(&TokenKind::Comma);
            self.eat_semis();
        }
        self.expect(&TokenKind::RBrace, "}")?;
        Ok(Expr::Match {
            expr: Box::new(expr),
            arms,
            span,
        })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, String> {
        match self.peek_kind().clone() {
            TokenKind::Int(n, _) => {
                self.advance();
                Ok(Pattern::Int(n))
            }
            TokenKind::Minus => {
                self.advance();
                if let TokenKind::Int(n, _) = self.advance().kind {
                    Ok(Pattern::Int(-n))
                } else {
                    Err("expected integer after '-' in pattern".to_string())
                }
            }
            TokenKind::True => {
                self.advance();
                Ok(Pattern::Bool(true))
            }
            TokenKind::False => {
                self.advance();
                Ok(Pattern::Bool(false))
            }
            TokenKind::Str(s) => {
                self.advance();
                Ok(Pattern::Str(s))
            }
            TokenKind::Ident(s) => {
                self.advance();
                if s == "_" {
                    return Ok(Pattern::Wildcard);
                }
                let (enum_name, variant) = if self.eat(&TokenKind::ColonColon) {
                    let v = self.expect_ident("variant name")?;
                    (Some(s), v)
                } else if self.eat(&TokenKind::Dot) {
                    let v = self.expect_ident("variant name")?;
                    (Some(s), v)
                } else {
                    (None, s)
                };
                if self.eat(&TokenKind::LParen) {
                    let mut bindings = Vec::new();
                    while self.peek_kind() != &TokenKind::RParen
                        && self.peek_kind() != &TokenKind::Eof
                    {
                        bindings.push(self.expect_ident("pattern binding")?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RParen, ")")?;
                    Ok(Pattern::Variant {
                        enum_name,
                        variant,
                        bindings,
                    })
                } else if enum_name.is_some()
                    || matches!(variant.as_str(), "None" | "Some" | "Ok" | "Err")
                    || variant.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                {
                    Ok(Pattern::Variant {
                        enum_name,
                        variant,
                        bindings: vec![],
                    })
                } else {
                    Ok(Pattern::Ident(variant))
                }
            }
            other => Err(format!("unexpected pattern token {:?}", other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cross_line_paren_and_bracket_not_postfix() {
        let src = r#"
pfun test_newline_paren(a: i64, b: i64) -> i64 {
    if a == 0 { return 0 }
    (a + b) * 2
}

pfun(io) main() {
    let r0 = test_newline_paren(0, 7)
    let r1 = test_newline_paren(3, 7)
    println("r0={r0} r1={r1}")
}
"#;
        let prog = Parser::parse_str(src).expect("parse should succeed");
        let prog = crate::frontend::modules::resolve_program(prog, ".").expect("modules");
        let mono = crate::frontend::mono::monomorphize(prog).expect("mono");
        crate::frontend::sema::check_program(
            &mono,
            &crate::frontend::sema::SemaOptions {
                no_gc: true,
                target_gpu: false,
                source_dir: ".".to_string(),
            },
        )
        .expect("sema");
        let pir = crate::pir::lower::lower_program(&mono, false).expect("pir lower");
        crate::pir::verify::verify_module(&pir).expect("pir verify");
        let encoded = crate::pir::codec::encode_pir(&pir);
        let decoded = crate::pir::codec::decode_pir(&encoded).expect("pir decode");
        crate::pir::verify::verify_module(&decoded).expect("decoded pir verify");

        // Ensure `test_newline_paren` has NO bogus Call instruction
        let f = decoded
            .functions
            .iter()
            .find(|f| f.name == "test_newline_paren")
            .expect("function present");
        for b in &f.blocks {
            for inst in &b.insts {
                assert!(
                    !matches!(inst, crate::pir::ir::PirInst::Call { .. }),
                    "unexpected Call emitted for cross-line paren: {:?}",
                    inst
                );
            }
        }
    }
}

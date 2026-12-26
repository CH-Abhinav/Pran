use crate::lexer::Span;

#[derive(Debug, Clone)]
pub struct Program {
    pub items: Vec<TopItem>,
}

#[derive(Debug, Clone)]
pub enum TopItem {
    Use(UseDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Impl(ImplBlock),
    Extern(ExternBlock),
    Const(ConstDecl),
    Fn(FnDecl),
}

#[derive(Debug, Clone)]
pub struct UseDecl {
    pub path: Vec<String>,
    pub kind: UseKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum UseKind {
    Module,
    Alias(String),
    Items(Vec<String>),
    C(String),
    Jar(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldVis {
    Private,
    PubRead,
    Pub,
}

#[derive(Debug, Clone)]
pub struct FieldDecl {
    pub vis: FieldVis,
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct StructDecl {
    pub is_pub: bool,
    pub is_soa: bool,
    pub name: String,
    pub type_params: Vec<String>,
    pub fields: Vec<FieldDecl>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct VariantDecl {
    pub name: String,
    pub fields: Vec<Type>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<String>,
    pub variants: Vec<VariantDecl>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ImplBlock {
    pub type_params: Vec<String>,
    pub target_name: String,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ConstDecl {
    pub is_pub: bool,
    pub name: String,
    pub ty: Option<Type>,
    pub expr: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FnKind {
    Fun,
    Pfun,
}

#[derive(Debug, Clone, Default)]
pub struct PfunMod {
    pub allow_io: bool,
    pub allow_unsafe: bool,
    pub budget_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct FnAttrs {
    pub is_checkfree: bool,
    pub is_fastmath: bool,
    pub is_replay: bool,
    pub is_gpu: bool,
    pub is_inline: bool,
    pub is_export_c: bool,
    pub is_wasm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamMode {
    In,
    Mut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractMode {
    None,
    In,
    Emit,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub mode: ParamMode,
    pub contract: ContractMode,
    pub attrs: Vec<String>,
    pub name: String,
    pub ty: Type,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub is_pub: bool,
    pub kind: FnKind,
    pub pfun_mod: PfunMod,
    pub attrs: FnAttrs,
    pub name: String,
    pub owner_type: Option<String>,
    pub is_ctor: bool,
    pub type_params: Vec<String>,
    pub params: Vec<Param>,
    pub ret_ty: Type,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ExternBlock {
    pub abi: String,
    pub lib_path: Option<String>,
    pub fns: Vec<ExternFn>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ExternFn {
    pub kind: FnKind,
    pub guarantees: Vec<String>,
    pub name: String,
    pub jvm_class: Option<String>,
    pub jvm_method: Option<String>,
    pub params: Vec<Param>,
    pub ret_ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Named(String, Vec<Type>),
    Array(Box<Type>, usize),
    Option(Box<Type>),
    Result(Box<Type>, Box<Type>),
    Leftover(Box<Type>),
}

impl Type {
    pub fn void() -> Self {
        Type::Named("void".to_string(), vec![])
    }

    pub fn i64() -> Self {
        Type::Named("i64".to_string(), vec![])
    }

    pub fn i32() -> Self {
        Type::Named("i32".to_string(), vec![])
    }

    pub fn f32() -> Self {
        Type::Named("f32".to_string(), vec![])
    }

    pub fn f64() -> Self {
        Type::Named("f64".to_string(), vec![])
    }

    pub fn bool_ty() -> Self {
        Type::Named("bool".to_string(), vec![])
    }

    pub fn str_ty() -> Self {
        Type::Named("str".to_string(), vec![])
    }

    pub fn is_void(&self) -> bool {
        matches!(self, Type::Named(n, a) if n == "void" && a.is_empty())
    }

    pub fn base_name(&self) -> Option<&str> {
        match self {
            Type::Named(n, _) => Some(n.as_str()),
            Type::Leftover(inner) => inner.base_name(),
            _ => None,
        }
    }

    pub fn mangle(&self) -> String {
        match self {
            Type::Named(n, args) if args.is_empty() => n.replace('.', "_"),
            Type::Named(n, args) => {
                let joined: Vec<String> = args.iter().map(|a| a.mangle()).collect();
                format!("{}__{}", n.replace('.', "_"), joined.join("_"))
            }
            Type::Array(t, n) => format!("arr_{}_{}", t.mangle(), n),
            Type::Option(t) => format!("opt_{}", t.mangle()),
            Type::Result(ok, err) => format!("res_{}_{}", ok.mangle(), err.mangle()),
            Type::Leftover(t) => t.mangle(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        name: String,
        ty: Option<Type>,
        expr: Expr,
        span: Span,
    },
    Var {
        name: String,
        ty: Option<Type>,
        expr: Expr,
        span: Span,
    },
    Defer {
        expr: Expr,
        span: Span,
    },
    Return {
        expr: Option<Expr>,
        span: Span,
    },
    Break {
        expr: Option<Expr>,
        span: Span,
    },
    Continue {
        span: Span,
    },
    Expr {
        expr: Expr,
        has_semi: bool,
        span: Span,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    RemAssign,
    AndAssign,
    OrAssign,
    XorAssign,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Debug, Clone)]
pub struct CallArg {
    pub is_mut: bool,
    pub is_contract: bool,
    pub expr: Expr,
}

#[derive(Debug, Clone)]
pub enum Pattern {
    Wildcard,
    Ident(String),
    Int(i64),
    Bool(bool),
    Str(String),
    Variant {
        enum_name: Option<String>,
        variant: String,
        bindings: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Expr {
    Int(i64, Option<String>, Span),
    Float(f64, Option<String>, Span),
    Bool(bool, Span),
    Char(char, Span),
    Str(String, Span),
    InterpStr(Vec<InterpPart>, Span),
    Ident(String, Span),
    Path(Vec<String>, Span),
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    Unary {
        op: UnOp,
        expr: Box<Expr>,
        span: Span,
    },
    Assign {
        op: AssignOp,
        target: Box<Expr>,
        value: Box<Expr>,
        span: Span,
    },
    Cast {
        expr: Box<Expr>,
        ty: Type,
        span: Span,
    },
    Call {
        callee: Box<Expr>,
        type_args: Vec<Type>,
        args: Vec<CallArg>,
        span: Span,
    },
    Index {
        target: Box<Expr>,
        index: Box<Expr>,
        span: Span,
    },
    Field {
        target: Box<Expr>,
        field: String,
        span: Span,
    },
    StructLit {
        name: String,
        type_args: Vec<Type>,
        fields: Vec<(String, Expr)>,
        span: Span,
    },
    ArrayLit {
        elems: Vec<Expr>,
        span: Span,
    },
    Block(Block),
    If {
        cond: Box<Expr>,
        then_blk: Block,
        else_expr: Option<Box<Expr>>,
        span: Span,
    },
    Match {
        expr: Box<Expr>,
        arms: Vec<MatchArm>,
        span: Span,
    },
    Loop {
        body: Block,
        span: Span,
    },
    While {
        cond: Box<Expr>,
        body: Block,
        span: Span,
    },
    For {
        var: String,
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
        body: Block,
        span: Span,
    },
    ConstFor {
        var: String,
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
        body: Block,
        span: Span,
    },
    Try {
        expr: Box<Expr>,
        span: Span,
    },
}

#[derive(Debug, Clone)]
pub enum InterpPart {
    Lit(String),
    Expr(Box<Expr>),
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Expr::Int(_, _, s)
            | Expr::Float(_, _, s)
            | Expr::Bool(_, s)
            | Expr::Char(_, s)
            | Expr::Str(_, s)
            | Expr::InterpStr(_, s)
            | Expr::Ident(_, s)
            | Expr::Path(_, s)
            | Expr::Binary { span: s, .. }
            | Expr::Unary { span: s, .. }
            | Expr::Assign { span: s, .. }
            | Expr::Cast { span: s, .. }
            | Expr::Call { span: s, .. }
            | Expr::Index { span: s, .. }
            | Expr::Field { span: s, .. }
            | Expr::StructLit { span: s, .. }
            | Expr::ArrayLit { span: s, .. }
            | Expr::If { span: s, .. }
            | Expr::Match { span: s, .. }
            | Expr::Loop { span: s, .. }
            | Expr::While { span: s, .. }
            | Expr::For { span: s, .. }
            | Expr::ConstFor { span: s, .. }
            | Expr::Try { span: s, .. } => *s,
            Expr::Block(b) => b.span,
        }
    }
}

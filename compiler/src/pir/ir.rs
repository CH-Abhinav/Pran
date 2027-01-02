use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValueId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PirType {
    Void,
    I1,
    I32,
    I64,
    F32,
    F64,
    Ptr,
    Struct(String),
    Enum(String),
    Slice(Box<PirType>),
    SoaSlab(String),
    Opt(Box<PirType>),
    Res(Box<PirType>),
}

impl PirType {
    pub fn is_void(&self) -> bool {
        matches!(self, PirType::Void)
    }

    pub fn is_float(&self) -> bool {
        matches!(self, PirType::F32 | PirType::F64)
    }

    pub fn is_int(&self) -> bool {
        matches!(self, PirType::I1 | PirType::I32 | PirType::I64)
    }

    pub fn is_agg(&self) -> bool {
        matches!(
            self,
            PirType::Struct(_)
                | PirType::Enum(_)
                | PirType::Slice(_)
                | PirType::SoaSlab(_)
                | PirType::Opt(_)
                | PirType::Res(_)
        )
    }

    pub fn byte_size(
        &self,
        structs: &HashMap<String, PirStructDef>,
        enums: &HashMap<String, PirEnumDef>,
    ) -> u64 {
        match self {
            PirType::Void => 0,
            PirType::I1 => 1,
            PirType::I32 | PirType::F32 => 4,
            PirType::I64 | PirType::F64 | PirType::Ptr => 8,
            PirType::Slice(_) => 16,
            PirType::SoaSlab(name) => {
                let nfields = structs
                    .get(name)
                    .map(|s| s.fields.len().max(1))
                    .unwrap_or(1);
                (nfields as u64) * 8 + 8 // col ptrs + len
            }
            PirType::Struct(name) => structs
                .get(name)
                .map(|s| {
                    let mut off = 0u64;
                    for (_, ft) in &s.fields {
                        let fs = ft.byte_size(structs, enums).max(1);
                        let align = fs.min(8);
                        off = (off + align - 1) & !(align - 1);
                        off += fs;
                    }
                    ((off + 7) & !7).max(8)
                })
                .unwrap_or(8),
            PirType::Enum(name) => {
                let max_payload = enums
                    .get(name)
                    .map(|e| {
                        e.variants
                            .iter()
                            .map(|(_, fts)| {
                                fts.iter()
                                    .map(|ft| ((ft.byte_size(structs, enums) + 7) & !7).max(8))
                                    .sum::<u64>()
                            })
                            .max()
                            .unwrap_or(0)
                    })
                    .unwrap_or(8);
                8 + max_payload.max(8)
            }
            PirType::Opt(inner) | PirType::Res(inner) => {
                8 + ((inner.byte_size(structs, enums) + 7) & !7).max(8)
            }
        }
    }

    pub fn field_offset(
        struct_def: &PirStructDef,
        field_idx: usize,
        structs: &HashMap<String, PirStructDef>,
        enums: &HashMap<String, PirEnumDef>,
    ) -> u64 {
        let mut off = 0u64;
        for (i, (_, ft)) in struct_def.fields.iter().enumerate() {
            let fs = ft.byte_size(structs, enums).max(1);
            let align = fs.min(8);
            off = (off + align - 1) & !(align - 1);
            if i == field_idx {
                return off;
            }
            off += fs;
        }
        off
    }
}

impl fmt::Display for PirType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PirType::Void => write!(f, "void"),
            PirType::I1 => write!(f, "i1"),
            PirType::I32 => write!(f, "i32"),
            PirType::I64 => write!(f, "i64"),
            PirType::F32 => write!(f, "f32"),
            PirType::F64 => write!(f, "f64"),
            PirType::Ptr => write!(f, "ptr"),
            PirType::Struct(n) => write!(f, "struct:{}", n),
            PirType::Enum(n) => write!(f, "enum:{}", n),
            PirType::Slice(t) => write!(f, "slice<{}>", t),
            PirType::SoaSlab(n) => write!(f, "soa:{}", n),
            PirType::Opt(t) => write!(f, "opt<{}>", t),
            PirType::Res(t) => write!(f, "res<{}>", t),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PirStructDef {
    pub name: String,
    pub is_soa: bool,
    pub fields: Vec<(String, PirType)>,
}

#[derive(Debug, Clone)]
pub struct PirEnumDef {
    pub name: String,
    pub variants: Vec<(String, Vec<PirType>)>,
}

#[derive(Debug, Clone)]
pub struct PirExternDef {
    pub name: String,
    pub params: Vec<PirType>,
    pub ret_ty: PirType,
    pub guarantees: Vec<String>,
    pub is_jvm: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PirFnMeta {
    pub is_pfun: bool,
    pub allow_io: bool,
    pub is_checkfree: bool,
    pub is_fastmath: bool,
    pub is_replay: bool,
    pub is_gpu: bool,
    pub is_wasm: bool,
    pub is_export_c: bool,
    pub is_inline: bool,
    pub is_pub: bool,
    pub is_ctor: bool,
    pub owner_type: Option<String>,
    pub budget_bytes: Option<u64>,
    pub uses_bucket: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PirBinOp {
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
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl PirBinOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            PirBinOp::Add => "add",
            PirBinOp::Sub => "sub",
            PirBinOp::Mul => "mul",
            PirBinOp::Div => "div",
            PirBinOp::Rem => "rem",
            PirBinOp::Eq => "eq",
            PirBinOp::Ne => "ne",
            PirBinOp::Lt => "lt",
            PirBinOp::Le => "le",
            PirBinOp::Gt => "gt",
            PirBinOp::Ge => "ge",
            PirBinOp::BitAnd => "band",
            PirBinOp::BitOr => "bor",
            PirBinOp::BitXor => "bxor",
            PirBinOp::Shl => "shl",
            PirBinOp::Shr => "shr",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "add" => PirBinOp::Add,
            "sub" => PirBinOp::Sub,
            "mul" => PirBinOp::Mul,
            "div" => PirBinOp::Div,
            "rem" => PirBinOp::Rem,
            "eq" => PirBinOp::Eq,
            "ne" => PirBinOp::Ne,
            "lt" => PirBinOp::Lt,
            "le" => PirBinOp::Le,
            "gt" => PirBinOp::Gt,
            "ge" => PirBinOp::Ge,
            "band" => PirBinOp::BitAnd,
            "bor" => PirBinOp::BitOr,
            "bxor" => PirBinOp::BitXor,
            "shl" => PirBinOp::Shl,
            "shr" => PirBinOp::Shr,
            _ => return None,
        })
    }

    pub fn is_cmp(&self) -> bool {
        matches!(
            self,
            PirBinOp::Eq
                | PirBinOp::Ne
                | PirBinOp::Lt
                | PirBinOp::Le
                | PirBinOp::Gt
                | PirBinOp::Ge
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PirUnOp {
    Neg,
    Not,
    BitNot,
}

impl PirUnOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            PirUnOp::Neg => "neg",
            PirUnOp::Not => "not",
            PirUnOp::BitNot => "bnot",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "neg" => PirUnOp::Neg,
            "not" => PirUnOp::Not,
            "bnot" => PirUnOp::BitNot,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct PirSlot {
    pub id: SlotId,
    pub name: String,
    pub ty: PirType,
    pub is_gc_root: bool,
    pub is_bucket: bool,
}

#[derive(Debug, Clone)]
pub enum PirInst {
    ConstInt { dst: ValueId, val: i64, ty: PirType },
    ConstFloat { dst: ValueId, val: f64, ty: PirType },
    ConstBool { dst: ValueId, val: bool },
    ConstStr { dst: ValueId, str_id: u32 },

    SlotLoad { dst: ValueId, slot: SlotId, ty: PirType },
    SlotStore { slot: SlotId, val: ValueId },
    SlotAddr { dst: ValueId, slot: SlotId },

    BinOp { dst: ValueId, op: PirBinOp, lhs: ValueId, rhs: ValueId, ty: PirType },
    UnOp { dst: ValueId, op: PirUnOp, val: ValueId, ty: PirType },
    Cast { dst: ValueId, val: ValueId, from: PirType, to: PirType },

    StructInit { dst: ValueId, name: String, fields: Vec<ValueId> },
    FieldGet { dst: ValueId, base: ValueId, struct_name: String, field_idx: u32, ty: PirType },
    FieldSet { base_slot: SlotId, struct_name: String, field_idx: u32, val: ValueId },

    EnumInit { dst: ValueId, enum_name: String, tag: u32, payloads: Vec<ValueId> },
    EnumTag { dst: ValueId, val: ValueId },
    EnumPayload { dst: ValueId, val: ValueId, enum_name: String, tag: u32, field_idx: u32, ty: PirType },

    OptSome { dst: ValueId, inner: ValueId, inner_ty: PirType },
    OptNone { dst: ValueId, inner_ty: PirType },
    ResOk { dst: ValueId, inner: ValueId, inner_ty: PirType },
    ResErr { dst: ValueId, err: ValueId, inner_ty: PirType },
    TagIsOk { dst: ValueId, val: ValueId },
    TagPayload { dst: ValueId, val: ValueId, inner_ty: PirType },

    ArrayAlloc { dst: ValueId, elem_ty: PirType, elems: Vec<ValueId> },
    PtrLoad { dst: ValueId, base: ValueId, index: ValueId, elem_ty: PirType },
    PtrStore { base: ValueId, index: ValueId, val: ValueId, elem_ty: PirType },
    SliceNew { dst: ValueId, ptr: ValueId, len: ValueId, elem_ty: PirType },
    SlicePtr { dst: ValueId, slice: ValueId },
    SliceLen { dst: ValueId, slice: ValueId },
    SliceLoad { dst: ValueId, slice: ValueId, index: ValueId, elem_ty: PirType },
    SliceStore { slice: ValueId, index: ValueId, val: ValueId, elem_ty: PirType },
    BoundsCheck { idx: ValueId, len: ValueId },
    SoaAlloc { dst: ValueId, struct_name: String, len: ValueId, is_bucket: bool },
    SoaColPtr { dst: ValueId, slab: ValueId, struct_name: String, field_idx: u32 },
    SoaLen { dst: ValueId, slab: ValueId, struct_name: String },

    BucketMark { dst: ValueId },
    BucketReset { mark: ValueId },
    BucketAlloc { dst: ValueId, bytes: ValueId, static_bytes: Option<u64> },
    SlabAlloc { dst: ValueId, elem_bytes: u64, count: ValueId },
    GcPushRoot { slot: SlotId },
    GcPopRoots { count: u64 },

    Call { dst: Option<ValueId>, callee: String, args: Vec<ValueId>, ret_ty: PirType },
    CallIndirect { dst: Option<ValueId>, fn_ptr: ValueId, args: Vec<ValueId>, ret_ty: PirType },
    FnAddr { dst: ValueId, fn_name: String },

    PrintVal { val: ValueId, ty: PirType },
    PrintStr { str_id: u32 },
    PrintNl,

    AtomicLoadAcq { dst: ValueId, addr: ValueId },
    AtomicStoreRel { addr: ValueId, val: ValueId },
    GpuIntrinsic { dst: ValueId, name: String },
    ReplayAssert { cond: ValueId, fn_name: String, code: i64, arg0: ValueId },
    DevHashBytes { dst: ValueId, ptr: ValueId, len: ValueId },
    DevCheckReadonly { fn_name: String, ptr: ValueId, len: ValueId, hash: ValueId },
    DevCheckNoAlias { fn_name: String, a: ValueId, a_bytes: ValueId, b: ValueId, b_bytes: ValueId },
}

#[derive(Debug, Clone)]
pub enum PirTerm {
    Br { target: BlockId },
    CondBr { cond: ValueId, then_blk: BlockId, else_blk: BlockId },
    Ret { val: Option<ValueId> },
    Unreachable,
}

#[derive(Debug, Clone)]
pub struct PirBlock {
    pub id: BlockId,
    pub insts: Vec<PirInst>,
    pub term: PirTerm,
}

#[derive(Debug, Clone)]
pub struct PirParam {
    pub name: String,
    pub ty: PirType,
    pub is_mut: bool,
}

#[derive(Debug, Clone)]
pub struct PirFunc {
    pub name: String,
    pub params: Vec<PirParam>,
    pub ret_ty: PirType,
    pub meta: PirFnMeta,
    pub slots: Vec<PirSlot>,
    pub blocks: Vec<PirBlock>,
    pub value_types: Vec<PirType>,
}

#[derive(Debug, Clone, Default)]
pub struct PirModule {
    pub structs: HashMap<String, PirStructDef>,
    pub enums: HashMap<String, PirEnumDef>,
    pub externs: HashMap<String, PirExternDef>,
    pub strings: Vec<String>,
    pub functions: Vec<PirFunc>,
}

impl PirModule {
    pub fn intern_str(&mut self, s: &str) -> u32 {
        if let Some(pos) = self.strings.iter().position(|x| x == s) {
            return pos as u32;
        }
        let id = self.strings.len() as u32;
        self.strings.push(s.to_string());
        id
    }

    pub fn get_fn(&self, name: &str) -> Option<&PirFunc> {
        self.functions.iter().find(|f| f.name == name)
    }
}

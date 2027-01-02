use std::collections::HashMap;
use std::fmt::Write;

use super::ir::*;

const PIR_MAGIC: &str = "PRAN_PIR_V1";

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn esc_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out
}

fn unesc_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => out.push(other),
                None => break,
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn fmt_type(t: &PirType) -> String {
    t.to_string()
}

fn parse_type(s: &str) -> Result<PirType, String> {
    if let Some(inner) = s.strip_prefix("slice<").and_then(|x| x.strip_suffix('>')) {
        return Ok(PirType::Slice(Box::new(parse_type(inner)?)));
    }
    if let Some(inner) = s.strip_prefix("opt<").and_then(|x| x.strip_suffix('>')) {
        return Ok(PirType::Opt(Box::new(parse_type(inner)?)));
    }
    if let Some(inner) = s.strip_prefix("res<").and_then(|x| x.strip_suffix('>')) {
        return Ok(PirType::Res(Box::new(parse_type(inner)?)));
    }
    if let Some(n) = s.strip_prefix("struct:") {
        return Ok(PirType::Struct(n.to_string()));
    }
    if let Some(n) = s.strip_prefix("enum:") {
        return Ok(PirType::Enum(n.to_string()));
    }
    if let Some(n) = s.strip_prefix("soa:") {
        return Ok(PirType::SoaSlab(n.to_string()));
    }
    Ok(match s {
        "void" => PirType::Void,
        "i1" => PirType::I1,
        "i32" => PirType::I32,
        "i64" => PirType::I64,
        "f32" => PirType::F32,
        "f64" => PirType::F64,
        "ptr" => PirType::Ptr,
        other => return Err(format!("unknown PIR type '{}'", other)),
    })
}

fn join_vals(vs: &[ValueId]) -> String {
    vs.iter()
        .map(|v| v.0.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn parse_vals(s: &str) -> Vec<ValueId> {
    if s.is_empty() || s == "-" {
        return vec![];
    }
    s.split(',')
        .filter_map(|p| p.parse::<u32>().ok().map(ValueId))
        .collect()
}

/// Encodes a `PirModule` into the portable, human-readable, checksum-verified
/// `PRAN_PIR_V1` format (`.pir`).
pub fn encode_pir(module: &PirModule) -> String {
    let mut body = String::new();

    for (i, s) in module.strings.iter().enumerate() {
        let _ = writeln!(body, "STR {} \"{}\"", i, esc_str(s));
    }

    let mut snames: Vec<&String> = module.structs.keys().collect();
    snames.sort();
    for sn in snames {
        let sd = &module.structs[sn];
        let fs: Vec<String> = sd
            .fields
            .iter()
            .map(|(n, t)| format!("{}:{}", n, fmt_type(t)))
            .collect();
        let _ = writeln!(
            body,
            "STRUCT {} {} {}",
            sd.name,
            if sd.is_soa { 1 } else { 0 },
            if fs.is_empty() { "-".to_string() } else { fs.join(",") }
        );
    }

    let mut enames: Vec<&String> = module.enums.keys().collect();
    enames.sort();
    for en in enames {
        let ed = &module.enums[en];
        let vs: Vec<String> = ed
            .variants
            .iter()
            .map(|(vn, ts)| {
                let ts_s: Vec<String> = ts.iter().map(fmt_type).collect();
                if ts_s.is_empty() {
                    vn.clone()
                } else {
                    format!("{}({})", vn, ts_s.join(";"))
                }
            })
            .collect();
        let _ = writeln!(
            body,
            "ENUM {} {}",
            ed.name,
            if vs.is_empty() { "-".to_string() } else { vs.join(",") }
        );
    }

    for f in &module.functions {
        let ps: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("{}:{}:{}", p.name, fmt_type(&p.ty), if p.is_mut { 1 } else { 0 }))
            .collect();
        let mut flags = Vec::new();
        if f.meta.is_pfun { flags.push("pfun"); }
        if f.meta.allow_io { flags.push("io"); }
        if f.meta.is_checkfree { flags.push("checkfree"); }
        if f.meta.is_fastmath { flags.push("fastmath"); }
        if f.meta.is_replay { flags.push("replay"); }
        if f.meta.is_gpu { flags.push("gpu"); }
        if f.meta.is_wasm { flags.push("wasm"); }
        if f.meta.is_export_c { flags.push("export_c"); }
        if f.meta.is_inline { flags.push("inline"); }
        if f.meta.is_pub { flags.push("pub"); }
        if f.meta.is_ctor { flags.push("ctor"); }
        if f.meta.uses_bucket { flags.push("bucket"); }
        let flag_s = if flags.is_empty() { "-".to_string() } else { flags.join(",") };
        let budget_s = f.meta.budget_bytes.map(|b| b.to_string()).unwrap_or_else(|| "-".to_string());
        let _ = writeln!(
            body,
            "FN {} {} {} {} {}",
            f.name,
            fmt_type(&f.ret_ty),
            flag_s,
            budget_s,
            if ps.is_empty() { "-".to_string() } else { ps.join(",") }
        );
        let vts: Vec<String> = f.value_types.iter().map(fmt_type).collect();
        let _ = writeln!(
            body,
            "  VTYPES {}",
            if vts.is_empty() { "-".to_string() } else { vts.join(",") }
        );
        for s in &f.slots {
            let _ = writeln!(
                body,
                "  SLOT {} {} {} {} {}",
                s.id.0,
                s.name,
                fmt_type(&s.ty),
                if s.is_gc_root { 1 } else { 0 },
                if s.is_bucket { 1 } else { 0 }
            );
        }
        for b in &f.blocks {
            let _ = writeln!(body, "  BB {}", b.id.0);
            for inst in &b.insts {
                let _ = writeln!(body, "    {}", fmt_inst(inst));
            }
            let _ = writeln!(body, "    TERM {}", fmt_term(&b.term));
        }
        let _ = writeln!(body, "ENDFN");
    }

    let hash = fnv1a_64(body.as_bytes());
    format!("{}\nHASH {:016x}\n{}", PIR_MAGIC, hash, body)
}

fn fmt_inst(inst: &PirInst) -> String {
    match inst {
        PirInst::ConstInt { dst, val, ty } => format!("CI {} {} {}", dst.0, val, fmt_type(ty)),
        PirInst::ConstFloat { dst, val, ty } => format!("CF {} {} {}", dst.0, val.to_bits(), fmt_type(ty)),
        PirInst::ConstBool { dst, val } => format!("CB {} {}", dst.0, if *val { 1 } else { 0 }),
        PirInst::ConstStr { dst, str_id } => format!("CS {} {}", dst.0, str_id),
        PirInst::SlotLoad { dst, slot, ty } => format!("SL {} {} {}", dst.0, slot.0, fmt_type(ty)),
        PirInst::SlotStore { slot, val } => format!("SS {} {}", slot.0, val.0),
        PirInst::SlotAddr { dst, slot } => format!("SA {} {}", dst.0, slot.0),
        PirInst::BinOp { dst, op, lhs, rhs, ty } => format!("BIN {} {} {} {} {}", dst.0, op.as_str(), lhs.0, rhs.0, fmt_type(ty)),
        PirInst::UnOp { dst, op, val, ty } => format!("UN {} {} {} {}", dst.0, op.as_str(), val.0, fmt_type(ty)),
        PirInst::Cast { dst, val, from, to } => format!("CAST {} {} {} {}", dst.0, val.0, fmt_type(from), fmt_type(to)),
        PirInst::StructInit { dst, name, fields } => format!("STINIT {} {} {}", dst.0, name, join_vals(fields)),
        PirInst::FieldGet { dst, base, struct_name, field_idx, ty } => format!("FGET {} {} {} {} {}", dst.0, base.0, struct_name, field_idx, fmt_type(ty)),
        PirInst::FieldSet { base_slot, struct_name, field_idx, val } => format!("FSET {} {} {} {}", base_slot.0, struct_name, field_idx, val.0),
        PirInst::EnumInit { dst, enum_name, tag, payloads } => format!("EINIT {} {} {} {}", dst.0, enum_name, tag, join_vals(payloads)),
        PirInst::EnumTag { dst, val } => format!("ETAG {} {}", dst.0, val.0),
        PirInst::EnumPayload { dst, val, enum_name, tag, field_idx, ty } => format!("EPAY {} {} {} {} {} {}", dst.0, val.0, enum_name, tag, field_idx, fmt_type(ty)),
        PirInst::OptSome { dst, inner, inner_ty } => format!("OSOME {} {} {}", dst.0, inner.0, fmt_type(inner_ty)),
        PirInst::OptNone { dst, inner_ty } => format!("ONONE {} {}", dst.0, fmt_type(inner_ty)),
        PirInst::ResOk { dst, inner, inner_ty } => format!("ROK {} {} {}", dst.0, inner.0, fmt_type(inner_ty)),
        PirInst::ResErr { dst, err, inner_ty } => format!("RERR {} {} {}", dst.0, err.0, fmt_type(inner_ty)),
        PirInst::TagIsOk { dst, val } => format!("TISOK {} {}", dst.0, val.0),
        PirInst::TagPayload { dst, val, inner_ty } => format!("TPAY {} {} {}", dst.0, val.0, fmt_type(inner_ty)),
        PirInst::ArrayAlloc { dst, elem_ty, elems } => format!("ARR {} {} {}", dst.0, fmt_type(elem_ty), join_vals(elems)),
        PirInst::PtrLoad { dst, base, index, elem_ty } => format!("PLOAD {} {} {} {}", dst.0, base.0, index.0, fmt_type(elem_ty)),
        PirInst::PtrStore { base, index, val, elem_ty } => format!("PSTORE {} {} {} {}", base.0, index.0, val.0, fmt_type(elem_ty)),
        PirInst::SliceNew { dst, ptr, len, elem_ty } => format!("SLNEW {} {} {} {}", dst.0, ptr.0, len.0, fmt_type(elem_ty)),
        PirInst::SlicePtr { dst, slice } => format!("SLPTR {} {}", dst.0, slice.0),
        PirInst::SliceLen { dst, slice } => format!("SLLEN {} {}", dst.0, slice.0),
        PirInst::SliceLoad { dst, slice, index, elem_ty } => format!("SLLOAD {} {} {} {}", dst.0, slice.0, index.0, fmt_type(elem_ty)),
        PirInst::SliceStore { slice, index, val, elem_ty } => format!("SLSTORE {} {} {} {}", slice.0, index.0, val.0, fmt_type(elem_ty)),
        PirInst::BoundsCheck { idx, len } => format!("BCHK {} {}", idx.0, len.0),
        PirInst::SoaAlloc { dst, struct_name, len, is_bucket } => format!("SOA {} {} {} {}", dst.0, struct_name, len.0, if *is_bucket { 1 } else { 0 }),
        PirInst::SoaColPtr { dst, slab, struct_name, field_idx } => format!("SOACOL {} {} {} {}", dst.0, slab.0, struct_name, field_idx),
        PirInst::SoaLen { dst, slab, struct_name } => format!("SOALEN {} {} {}", dst.0, slab.0, struct_name),
        PirInst::BucketMark { dst } => format!("BMARK {}", dst.0),
        PirInst::BucketReset { mark } => format!("BRESET {}", mark.0),
        PirInst::BucketAlloc { dst, bytes, static_bytes } => {
            format!("BALLOC {} {} {}", dst.0, bytes.0, static_bytes.map(|b| b.to_string()).unwrap_or_else(|| "-".to_string()))
        }
        PirInst::SlabAlloc { dst, elem_bytes, count } => format!("SLAB {} {} {}", dst.0, elem_bytes, count.0),
        PirInst::GcPushRoot { slot } => format!("GCPUSH {}", slot.0),
        PirInst::GcPopRoots { count } => format!("GCPOP {}", count),
        PirInst::Call { dst, callee, args, ret_ty } => {
            let ds = dst.map(|d| d.0.to_string()).unwrap_or_else(|| "-".to_string());
            format!("CALL {} {} {} {}", ds, callee, fmt_type(ret_ty), join_vals(args))
        }
        PirInst::CallIndirect { dst, fn_ptr, args, ret_ty } => {
            let ds = dst.map(|d| d.0.to_string()).unwrap_or_else(|| "-".to_string());
            format!("ICALL {} {} {} {}", ds, fn_ptr.0, fmt_type(ret_ty), join_vals(args))
        }
        PirInst::FnAddr { dst, fn_name } => format!("FADDR {} {}", dst.0, fn_name),
        PirInst::PrintVal { val, ty } => format!("PVAL {} {}", val.0, fmt_type(ty)),
        PirInst::PrintStr { str_id } => format!("PSTR {}", str_id),
        PirInst::PrintNl => "PNL".to_string(),
        PirInst::AtomicLoadAcq { dst, addr } => format!("ALOAD {} {}", dst.0, addr.0),
        PirInst::AtomicStoreRel { addr, val } => format!("ASTORE {} {}", addr.0, val.0),
        PirInst::GpuIntrinsic { dst, name } => format!("GPU {} {}", dst.0, name),
        PirInst::ReplayAssert { cond, fn_name, code, arg0 } => format!("RPLY {} {} {} {}", cond.0, fn_name, code, arg0.0),
        PirInst::DevHashBytes { dst, ptr, len } => format!("DHASH {} {} {}", dst.0, ptr.0, len.0),
        PirInst::DevCheckReadonly { fn_name, ptr, len, hash } => format!("DRO {} {} {} {}", fn_name, ptr.0, len.0, hash.0),
        PirInst::DevCheckNoAlias { fn_name, a, a_bytes, b, b_bytes } => format!("DNA {} {} {} {} {}", fn_name, a.0, a_bytes.0, b.0, b_bytes.0),
    }
}

fn fmt_term(t: &PirTerm) -> String {
    match t {
        PirTerm::Br { target } => format!("BR {}", target.0),
        PirTerm::CondBr { cond, then_blk, else_blk } => format!("CBR {} {} {}", cond.0, then_blk.0, else_blk.0),
        PirTerm::Ret { val: Some(v) } => format!("RET {}", v.0),
        PirTerm::Ret { val: None } => "RET -".to_string(),
        PirTerm::Unreachable => "UNR".to_string(),
    }
}

/// Decodes and integrity-checks a `PRAN_PIR_V1` `.pir` file.
pub fn decode_pir(text: &str) -> Result<PirModule, String> {
    let mut lines = text.lines();
    let magic = lines.next().unwrap_or("");
    if magic != PIR_MAGIC {
        return Err(format!("invalid PIR magic header '{}' (expected '{}')", magic, PIR_MAGIC));
    }
    let hash_line = lines.next().unwrap_or("");
    let expected_hex = hash_line
        .strip_prefix("HASH ")
        .ok_or("missing HASH header in .pir file")?;
    let body_start = text
        .find(hash_line)
        .map(|i| i + hash_line.len() + 1)
        .unwrap_or(0);
    let body = &text[body_start.min(text.len())..];
    let actual_hash = format!("{:016x}", fnv1a_64(body.as_bytes()));
    if actual_hash != expected_hex.trim() {
        return Err(format!(
            "PIR integrity checksum mismatch: expected {}, got {}",
            expected_hex.trim(),
            actual_hash
        ));
    }

    let mut module = PirModule::default();
    let mut cur_fn: Option<PirFunc> = None;
    let mut cur_blk: Option<PirBlock> = None;

    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("STR ") {
            let mut sp = rest.splitn(2, ' ');
            let _idx = sp.next();
            let q = sp.next().ok_or("malformed STR line")?;
            let inner = q.strip_prefix('"').and_then(|x| x.strip_suffix('"')).ok_or("unquoted STR")?;
            module.strings.push(unesc_str(inner));
        } else if let Some(rest) = line.strip_prefix("STRUCT ") {
            let p: Vec<&str> = rest.split_whitespace().collect();
            if p.len() < 3 {
                return Err("malformed STRUCT line".to_string());
            }
            let mut fields = Vec::new();
            if p[2] != "-" {
                for f in p[2].split(',') {
                    let (fnm, fty) = f.split_once(':').ok_or("malformed STRUCT field")?;
                    fields.push((fnm.to_string(), parse_type(fty)?));
                }
            }
            module.structs.insert(
                p[0].to_string(),
                PirStructDef {
                    name: p[0].to_string(),
                    is_soa: p[1] == "1",
                    fields,
                },
            );
        } else if let Some(rest) = line.strip_prefix("ENUM ") {
            let p: Vec<&str> = rest.split_whitespace().collect();
            if p.len() < 2 {
                return Err("malformed ENUM line".to_string());
            }
            let mut variants = Vec::new();
            if p[1] != "-" {
                for v in p[1].split(',') {
                    if let Some((vn, rest_t)) = v.split_once('(') {
                        let ts_s = rest_t.strip_suffix(')').ok_or("malformed ENUM variant")?;
                        let mut ts = Vec::new();
                        if !ts_s.is_empty() {
                            for t in ts_s.split(';') {
                                ts.push(parse_type(t)?);
                            }
                        }
                        variants.push((vn.to_string(), ts));
                    } else {
                        variants.push((v.to_string(), vec![]));
                    }
                }
            }
            module.enums.insert(
                p[0].to_string(),
                PirEnumDef {
                    name: p[0].to_string(),
                    variants,
                },
            );
        } else if let Some(rest) = line.strip_prefix("FN ") {
            let p: Vec<&str> = rest.split_whitespace().collect();
            if p.len() < 5 {
                return Err("malformed FN line".to_string());
            }
            let ret_ty = parse_type(p[1])?;
            let mut meta = PirFnMeta::default();
            if p[2] != "-" {
                for fl in p[2].split(',') {
                    match fl {
                        "pfun" => meta.is_pfun = true,
                        "io" => meta.allow_io = true,
                        "checkfree" => meta.is_checkfree = true,
                        "fastmath" => meta.is_fastmath = true,
                        "replay" => meta.is_replay = true,
                        "gpu" => meta.is_gpu = true,
                        "wasm" => meta.is_wasm = true,
                        "export_c" => meta.is_export_c = true,
                        "inline" => meta.is_inline = true,
                        "pub" => meta.is_pub = true,
                        "ctor" => meta.is_ctor = true,
                        "bucket" => meta.uses_bucket = true,
                        _ => {}
                    }
                }
            }
            if p[3] != "-" {
                meta.budget_bytes = p[3].parse::<u64>().ok();
            }
            let mut params = Vec::new();
            if p[4] != "-" {
                for ps in p[4].split(',') {
                    let (left, mut_s) = ps.rsplit_once(':').ok_or("malformed param mut flag")?;
                    let (pn, pt_s) = left.split_once(':').ok_or("malformed param name:type")?;
                    let pt = parse_type(pt_s)?;
                    let pm = mut_s == "1";
                    params.push(PirParam {
                        name: pn.to_string(),
                        ty: pt,
                        is_mut: pm,
                    });
                }
            }
            cur_fn = Some(PirFunc {
                name: p[0].to_string(),
                params,
                ret_ty,
                meta,
                slots: Vec::new(),
                blocks: Vec::new(),
                value_types: Vec::new(),
            });
        } else if let Some(rest) = line.strip_prefix("VTYPES ") {
            if let Some(f) = cur_fn.as_mut() {
                if rest != "-" {
                    for t in rest.split(',') {
                        f.value_types.push(parse_type(t)?);
                    }
                }
            }
        } else if let Some(rest) = line.strip_prefix("SLOT ") {
            let p: Vec<&str> = rest.split_whitespace().collect();
            if p.len() < 5 {
                return Err("malformed SLOT line".to_string());
            }
            if let Some(f) = cur_fn.as_mut() {
                f.slots.push(PirSlot {
                    id: SlotId(p[0].parse::<u32>().map_err(|_| "bad slot id")?),
                    name: p[1].to_string(),
                    ty: parse_type(p[2])?,
                    is_gc_root: p[3] == "1",
                    is_bucket: p[4] == "1",
                });
            }
        } else if let Some(rest) = line.strip_prefix("BB ") {
            if let Some(b) = cur_blk.take() {
                if let Some(f) = cur_fn.as_mut() {
                    f.blocks.push(b);
                }
            }
            let bid = rest.parse::<u32>().map_err(|_| "bad block id")?;
            cur_blk = Some(PirBlock {
                id: BlockId(bid),
                insts: Vec::new(),
                term: PirTerm::Unreachable,
            });
        } else if let Some(rest) = line.strip_prefix("TERM ") {
            if let Some(b) = cur_blk.as_mut() {
                b.term = parse_term(rest)?;
            }
        } else if line == "ENDFN" {
            if let Some(b) = cur_blk.take() {
                if let Some(f) = cur_fn.as_mut() {
                    f.blocks.push(b);
                }
            }
            if let Some(f) = cur_fn.take() {
                module.functions.push(f);
            }
        } else if let Some(b) = cur_blk.as_mut() {
            b.insts.push(parse_inst(line)?);
        }
    }
    let _ = HashMap::<String, ()>::new();
    Ok(module)
}

fn pu32(s: &str) -> Result<u32, String> {
    s.parse::<u32>().map_err(|_| format!("expected u32, got '{}'", s))
}

fn parse_term(s: &str) -> Result<PirTerm, String> {
    let p: Vec<&str> = s.split_whitespace().collect();
    match p.first().copied().unwrap_or("") {
        "BR" => Ok(PirTerm::Br { target: BlockId(pu32(p[1])?) }),
        "CBR" => Ok(PirTerm::CondBr {
            cond: ValueId(pu32(p[1])?),
            then_blk: BlockId(pu32(p[2])?),
            else_blk: BlockId(pu32(p[3])?),
        }),
        "RET" => Ok(PirTerm::Ret {
            val: if p.get(1).copied() == Some("-") {
                None
            } else {
                Some(ValueId(pu32(p[1])?))
            },
        }),
        "UNR" => Ok(PirTerm::Unreachable),
        other => Err(format!("unknown PIR terminator '{}'", other)),
    }
}

fn parse_inst(s: &str) -> Result<PirInst, String> {
    let p: Vec<&str> = s.split_whitespace().collect();
    let op = p.first().copied().unwrap_or("");
    let opt_v = |x: &str| -> Result<Option<ValueId>, String> {
        if x == "-" { Ok(None) } else { Ok(Some(ValueId(pu32(x)?))) }
    };
    Ok(match op {
        "CI" => PirInst::ConstInt {
            dst: ValueId(pu32(p[1])?),
            val: p[2].parse::<i64>().map_err(|_| "bad i64")?,
            ty: parse_type(p[3])?,
        },
        "CF" => PirInst::ConstFloat {
            dst: ValueId(pu32(p[1])?),
            val: f64::from_bits(p[2].parse::<u64>().map_err(|_| "bad f64 bits")?),
            ty: parse_type(p[3])?,
        },
        "CB" => PirInst::ConstBool { dst: ValueId(pu32(p[1])?), val: p[2] == "1" },
        "CS" => PirInst::ConstStr { dst: ValueId(pu32(p[1])?), str_id: pu32(p[2])? },
        "SL" => PirInst::SlotLoad { dst: ValueId(pu32(p[1])?), slot: SlotId(pu32(p[2])?), ty: parse_type(p[3])? },
        "SS" => PirInst::SlotStore { slot: SlotId(pu32(p[1])?), val: ValueId(pu32(p[2])?) },
        "SA" => PirInst::SlotAddr { dst: ValueId(pu32(p[1])?), slot: SlotId(pu32(p[2])?) },
        "BIN" => PirInst::BinOp {
            dst: ValueId(pu32(p[1])?),
            op: PirBinOp::from_str(p[2]).ok_or("bad binop")?,
            lhs: ValueId(pu32(p[3])?),
            rhs: ValueId(pu32(p[4])?),
            ty: parse_type(p[5])?,
        },
        "UN" => PirInst::UnOp {
            dst: ValueId(pu32(p[1])?),
            op: PirUnOp::from_str(p[2]).ok_or("bad unop")?,
            val: ValueId(pu32(p[3])?),
            ty: parse_type(p[4])?,
        },
        "CAST" => PirInst::Cast { dst: ValueId(pu32(p[1])?), val: ValueId(pu32(p[2])?), from: parse_type(p[3])?, to: parse_type(p[4])? },
        "STINIT" => PirInst::StructInit { dst: ValueId(pu32(p[1])?), name: p[2].to_string(), fields: parse_vals(p.get(3).copied().unwrap_or("-")) },
        "FGET" => PirInst::FieldGet { dst: ValueId(pu32(p[1])?), base: ValueId(pu32(p[2])?), struct_name: p[3].to_string(), field_idx: pu32(p[4])?, ty: parse_type(p[5])? },
        "FSET" => PirInst::FieldSet { base_slot: SlotId(pu32(p[1])?), struct_name: p[2].to_string(), field_idx: pu32(p[3])?, val: ValueId(pu32(p[4])?) },
        "EINIT" => PirInst::EnumInit { dst: ValueId(pu32(p[1])?), enum_name: p[2].to_string(), tag: pu32(p[3])?, payloads: parse_vals(p.get(4).copied().unwrap_or("-")) },
        "ETAG" => PirInst::EnumTag { dst: ValueId(pu32(p[1])?), val: ValueId(pu32(p[2])?) },
        "EPAY" => PirInst::EnumPayload { dst: ValueId(pu32(p[1])?), val: ValueId(pu32(p[2])?), enum_name: p[3].to_string(), tag: pu32(p[4])?, field_idx: pu32(p[5])?, ty: parse_type(p[6])? },
        "OSOME" => PirInst::OptSome { dst: ValueId(pu32(p[1])?), inner: ValueId(pu32(p[2])?), inner_ty: parse_type(p[3])? },
        "ONONE" => PirInst::OptNone { dst: ValueId(pu32(p[1])?), inner_ty: parse_type(p[2])? },
        "ROK" => PirInst::ResOk { dst: ValueId(pu32(p[1])?), inner: ValueId(pu32(p[2])?), inner_ty: parse_type(p[3])? },
        "RERR" => PirInst::ResErr { dst: ValueId(pu32(p[1])?), err: ValueId(pu32(p[2])?), inner_ty: parse_type(p[3])? },
        "TISOK" => PirInst::TagIsOk { dst: ValueId(pu32(p[1])?), val: ValueId(pu32(p[2])?) },
        "TPAY" => PirInst::TagPayload { dst: ValueId(pu32(p[1])?), val: ValueId(pu32(p[2])?), inner_ty: parse_type(p[3])? },
        "ARR" => PirInst::ArrayAlloc { dst: ValueId(pu32(p[1])?), elem_ty: parse_type(p[2])?, elems: parse_vals(p.get(3).copied().unwrap_or("-")) },
        "PLOAD" => PirInst::PtrLoad { dst: ValueId(pu32(p[1])?), base: ValueId(pu32(p[2])?), index: ValueId(pu32(p[3])?), elem_ty: parse_type(p[4])? },
        "PSTORE" => PirInst::PtrStore { base: ValueId(pu32(p[1])?), index: ValueId(pu32(p[2])?), val: ValueId(pu32(p[3])?), elem_ty: parse_type(p[4])? },
        "SLNEW" => PirInst::SliceNew { dst: ValueId(pu32(p[1])?), ptr: ValueId(pu32(p[2])?), len: ValueId(pu32(p[3])?), elem_ty: parse_type(p[4])? },
        "SLPTR" => PirInst::SlicePtr { dst: ValueId(pu32(p[1])?), slice: ValueId(pu32(p[2])?) },
        "SLLEN" => PirInst::SliceLen { dst: ValueId(pu32(p[1])?), slice: ValueId(pu32(p[2])?) },
        "SLLOAD" => PirInst::SliceLoad { dst: ValueId(pu32(p[1])?), slice: ValueId(pu32(p[2])?), index: ValueId(pu32(p[3])?), elem_ty: parse_type(p[4])? },
        "SLSTORE" => PirInst::SliceStore { slice: ValueId(pu32(p[1])?), index: ValueId(pu32(p[2])?), val: ValueId(pu32(p[3])?), elem_ty: parse_type(p[4])? },
        "BCHK" => PirInst::BoundsCheck { idx: ValueId(pu32(p[1])?), len: ValueId(pu32(p[2])?) },
        "SOA" => PirInst::SoaAlloc { dst: ValueId(pu32(p[1])?), struct_name: p[2].to_string(), len: ValueId(pu32(p[3])?), is_bucket: p[4] == "1" },
        "SOACOL" => PirInst::SoaColPtr { dst: ValueId(pu32(p[1])?), slab: ValueId(pu32(p[2])?), struct_name: p[3].to_string(), field_idx: pu32(p[4])? },
        "SOALEN" => PirInst::SoaLen { dst: ValueId(pu32(p[1])?), slab: ValueId(pu32(p[2])?), struct_name: p[3].to_string() },
        "BMARK" => PirInst::BucketMark { dst: ValueId(pu32(p[1])?) },
        "BRESET" => PirInst::BucketReset { mark: ValueId(pu32(p[1])?) },
        "BALLOC" => PirInst::BucketAlloc {
            dst: ValueId(pu32(p[1])?),
            bytes: ValueId(pu32(p[2])?),
            static_bytes: if p[3] == "-" { None } else { p[3].parse::<u64>().ok() },
        },
        "SLAB" => PirInst::SlabAlloc { dst: ValueId(pu32(p[1])?), elem_bytes: p[2].parse::<u64>().map_err(|_| "bad u64")?, count: ValueId(pu32(p[3])?) },
        "GCPUSH" => PirInst::GcPushRoot { slot: SlotId(pu32(p[1])?) },
        "GCPOP" => PirInst::GcPopRoots { count: p[1].parse::<u64>().map_err(|_| "bad u64")? },
        "CALL" => PirInst::Call {
            dst: opt_v(p[1])?,
            callee: p[2].to_string(),
            ret_ty: parse_type(p[3])?,
            args: parse_vals(p.get(4).copied().unwrap_or("-")),
        },
        "ICALL" => PirInst::CallIndirect {
            dst: opt_v(p[1])?,
            fn_ptr: ValueId(pu32(p[2])?),
            ret_ty: parse_type(p[3])?,
            args: parse_vals(p.get(4).copied().unwrap_or("-")),
        },
        "FADDR" => PirInst::FnAddr { dst: ValueId(pu32(p[1])?), fn_name: p[2].to_string() },
        "PVAL" => PirInst::PrintVal { val: ValueId(pu32(p[1])?), ty: parse_type(p[2])? },
        "PSTR" => PirInst::PrintStr { str_id: pu32(p[1])? },
        "PNL" => PirInst::PrintNl,
        "ALOAD" => PirInst::AtomicLoadAcq { dst: ValueId(pu32(p[1])?), addr: ValueId(pu32(p[2])?) },
        "ASTORE" => PirInst::AtomicStoreRel { addr: ValueId(pu32(p[1])?), val: ValueId(pu32(p[2])?) },
        "GPU" => PirInst::GpuIntrinsic { dst: ValueId(pu32(p[1])?), name: p[2].to_string() },
        "RPLY" => PirInst::ReplayAssert { cond: ValueId(pu32(p[1])?), fn_name: p[2].to_string(), code: p[3].parse::<i64>().map_err(|_| "bad i64")?, arg0: ValueId(pu32(p[4])?) },
        "DHASH" => PirInst::DevHashBytes { dst: ValueId(pu32(p[1])?), ptr: ValueId(pu32(p[2])?), len: ValueId(pu32(p[3])?) },
        "DRO" => PirInst::DevCheckReadonly { fn_name: p[1].to_string(), ptr: ValueId(pu32(p[2])?), len: ValueId(pu32(p[3])?), hash: ValueId(pu32(p[4])?) },
        "DNA" => PirInst::DevCheckNoAlias { fn_name: p[1].to_string(), a: ValueId(pu32(p[2])?), a_bytes: ValueId(pu32(p[3])?), b: ValueId(pu32(p[4])?), b_bytes: ValueId(pu32(p[5])?) },
        other => return Err(format!("unknown PIR op '{}'", other)),
    })
}

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct LiftedJvmMethod {
    pub pran_name: String,
    pub class_name: String,
    pub method_name: String,
    pub params: Vec<JvmType>,
    pub ret: JvmType,
    pub llvm_ir: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JvmType {
    Int,
    Long,
    Float,
    Double,
    Void,
}

impl JvmType {
    pub fn llvm(self) -> &'static str {
        match self {
            JvmType::Int => "i32",
            JvmType::Long => "i64",
            JvmType::Float => "float",
            JvmType::Double => "double",
            JvmType::Void => "void",
        }
    }
}

#[derive(Debug, Clone)]
enum CpEntry {
    Empty,
    Utf8(String),
    Int(i32),
    Float(f32),
    Long(i64),
    Double(f64),
    Class(u16),
    NameAndType(u16, u16),
    MemberRef(u16, u16),
    Other,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn u8(&mut self) -> Result<u8, String> {
        let b = *self.data.get(self.pos).ok_or("unexpected EOF in classfile")?;
        self.pos += 1;
        Ok(b)
    }
    fn u16(&mut self) -> Result<u16, String> {
        let a = self.u8()? as u16;
        let b = self.u8()? as u16;
        Ok((a << 8) | b)
    }
    fn u32(&mut self) -> Result<u32, String> {
        let a = self.u16()? as u32;
        let b = self.u16()? as u32;
        Ok((a << 16) | b)
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.pos + n > self.data.len() {
            return Err("unexpected EOF reading bytes in classfile".to_string());
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
}

/// Loads a `.class` file directly or extracts `<class_name>.class` from a `.jar` archive.
pub fn load_class_bytes(archive_or_class: &Path, class_name: &str) -> Result<Vec<u8>, String> {
    let raw = fs::read(archive_or_class)
        .map_err(|e| format!("failed to read '{}': {}", archive_or_class.display(), e))?;
    if raw.len() >= 4 && &raw[0..4] == b"\xCA\xFE\xBA\xBE" {
        return Ok(raw);
    }
    let want = format!("{}.class", class_name.replace('.', "/"));
    extract_zip_entry(&raw, &want)
}

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn extract_zip_entry(zip: &[u8], target: &str) -> Result<Vec<u8>, String> {
    let mut pos = 0usize;
    while pos + 30 <= zip.len() {
        let sig = le32(zip, pos);
        if sig != 0x04034b50 {
            break;
        }
        let method = le16(zip, pos + 8);
        let flags = le16(zip, pos + 6);
        let mut comp_size = le32(zip, pos + 18) as usize;
        let name_len = le16(zip, pos + 26) as usize;
        let extra_len = le16(zip, pos + 28) as usize;
        let name_start = pos + 30;
        let data_start = name_start + name_len + extra_len;
        if data_start > zip.len() {
            break;
        }
        let name = std::str::from_utf8(&zip[name_start..name_start + name_len]).unwrap_or("");
        if comp_size == 0 && (flags & 0x08) != 0 {
            // Find central directory entry if data descriptor was used
            if let Some((m, off, csz)) = find_in_central_dir(zip, target) {
                if name == target {
                    let lh_name = le16(zip, off + 26) as usize;
                    let lh_extra = le16(zip, off + 28) as usize;
                    let dstart = off + 30 + lh_name + lh_extra;
                    let slice = &zip[dstart..dstart + csz];
                    return match m {
                        0 => Ok(slice.to_vec()),
                        8 => inflate_raw(slice),
                        other => Err(format!("unsupported ZIP compression method {}", other)),
                    };
                }
            }
            break;
        }
        if name == target {
            if data_start + comp_size > zip.len() {
                return Err("truncated ZIP entry".to_string());
            }
            let slice = &zip[data_start..data_start + comp_size];
            return match method {
                0 => Ok(slice.to_vec()),
                8 => inflate_raw(slice),
                other => Err(format!("unsupported ZIP compression method {}", other)),
            };
        }
        pos = data_start + comp_size;
    }
    // Fallback: scan central directory directly
    if let Some((m, off, csz)) = find_in_central_dir(zip, target) {
        let lh_name = le16(zip, off + 26) as usize;
        let lh_extra = le16(zip, off + 28) as usize;
        let dstart = off + 30 + lh_name + lh_extra;
        if dstart + csz <= zip.len() {
            let slice = &zip[dstart..dstart + csz];
            return match m {
                0 => Ok(slice.to_vec()),
                8 => inflate_raw(slice),
                other => Err(format!("unsupported ZIP compression method {}", other)),
            };
        }
    }
    Err(format!("class '{}' not found in jar archive", target))
}

fn find_in_central_dir(zip: &[u8], target: &str) -> Option<(u16, usize, usize)> {
    let mut pos = 0usize;
    while pos + 46 <= zip.len() {
        if le32(zip, pos) == 0x02014b50 {
            let method = le16(zip, pos + 10);
            let comp_size = le32(zip, pos + 20) as usize;
            let name_len = le16(zip, pos + 28) as usize;
            let extra_len = le16(zip, pos + 30) as usize;
            let comment_len = le16(zip, pos + 32) as usize;
            let lh_off = le32(zip, pos + 42) as usize;
            if pos + 46 + name_len <= zip.len() {
                let name = std::str::from_utf8(&zip[pos + 46..pos + 46 + name_len]).unwrap_or("");
                if name == target {
                    return Some((method, lh_off, comp_size));
                }
            }
            pos += 46 + name_len + extra_len + comment_len;
        } else {
            pos += 1;
        }
    }
    None
}

// Compact pure-Rust RFC 1951 raw DEFLATE inflater (handles stored, fixed, and dynamic Huffman blocks)
struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }
    fn read_bits(&mut self, n: usize) -> Result<u32, String> {
        let mut val = 0u32;
        for i in 0..n {
            let byte_idx = self.bit_pos >> 3;
            let bit_idx = self.bit_pos & 7;
            let b = *self.data.get(byte_idx).ok_or("unexpected EOF in deflate stream")?;
            if (b >> bit_idx) & 1 != 0 {
                val |= 1 << i;
            }
            self.bit_pos += 1;
        }
        Ok(val)
    }
    fn align_byte(&mut self) {
        let rem = self.bit_pos & 7;
        if rem != 0 {
            self.bit_pos += 8 - rem;
        }
    }
}

struct HuffTable {
    // canonical: (length, code) -> symbol stored by bit length buckets
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffTable {
    fn build(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l as usize >= 16 {
                return Err("deflate code length overflow".to_string());
            }
            if l > 0 {
                counts[l as usize] += 1;
            }
        }
        let mut offsets = [0usize; 16];
        let mut total = 0usize;
        for len in 1..16 {
            offsets[len] = total;
            total += counts[len] as usize;
        }
        let mut symbols = vec![0u16; total];
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 {
                let idx = offsets[l as usize];
                symbols[idx] = sym as u16;
                offsets[l as usize] += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let mut code = 0u32;
        let mut first = 0u32;
        let mut index = 0usize;
        for len in 1..16 {
            code |= br.read_bits(1)?;
            let count = self.counts[len] as u32;
            if code < first + count {
                return Ok(self.symbols[index + (code - first) as usize]);
            }
            index += count as usize;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid deflate Huffman code".to_string())
    }
}

fn inflate_raw(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut br = BitReader::new(input);
    let mut out = Vec::new();
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                br.align_byte();
                let p = br.bit_pos >> 3;
                if p + 4 > br.data.len() {
                    return Err("truncated stored deflate block".to_string());
                }
                let len = u16::from_le_bytes([br.data[p], br.data[p + 1]]) as usize;
                let start = p + 4;
                if start + len > br.data.len() {
                    return Err("truncated stored deflate payload".to_string());
                }
                out.extend_from_slice(&br.data[start..start + len]);
                br.bit_pos = (start + len) << 3;
            }
            1 | 2 => {
                let (lit_tbl, dist_tbl) = if btype == 1 {
                    let mut ll = vec![8u8; 288];
                    for x in &mut ll[144..256] { *x = 9; }
                    for x in &mut ll[256..280] { *x = 7; }
                    for x in &mut ll[280..288] { *x = 8; }
                    let dl = vec![5u8; 32];
                    (HuffTable::build(&ll)?, HuffTable::build(&dl)?)
                } else {
                    let hlit = br.read_bits(5)? as usize + 257;
                    let hdist = br.read_bits(5)? as usize + 1;
                    let hclen = br.read_bits(4)? as usize + 4;
                    let mut cl_lens = [0u8; 19];
                    for i in 0..hclen {
                        cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
                    }
                    let cl_tbl = HuffTable::build(&cl_lens)?;
                    let total = hlit + hdist;
                    let mut lens = Vec::with_capacity(total);
                    while lens.len() < total {
                        let sym = cl_tbl.decode(&mut br)? as usize;
                        match sym {
                            0..=15 => lens.push(sym as u8),
                            16 => {
                                let rep = br.read_bits(2)? as usize + 3;
                                let last = *lens.last().ok_or("invalid deflate repeat")?;
                                for _ in 0..rep { lens.push(last); }
                            }
                            17 => {
                                let rep = br.read_bits(3)? as usize + 3;
                                for _ in 0..rep { lens.push(0); }
                            }
                            18 => {
                                let rep = br.read_bits(7)? as usize + 11;
                                for _ in 0..rep { lens.push(0); }
                            }
                            _ => return Err("invalid deflate code-length symbol".to_string()),
                        }
                    }
                    (
                        HuffTable::build(&lens[..hlit])?,
                        HuffTable::build(&lens[hlit..])?,
                    )
                };
                loop {
                    let sym = lit_tbl.decode(&mut br)? as usize;
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let li = sym - 257;
                        if li >= 29 {
                            return Err("invalid deflate length symbol".to_string());
                        }
                        let length = LEN_BASE[li] as usize + br.read_bits(LEN_EXTRA[li] as usize)? as usize;
                        let di = dist_tbl.decode(&mut br)? as usize;
                        if di >= 30 {
                            return Err("invalid deflate distance symbol".to_string());
                        }
                        let dist = DIST_BASE[di] as usize + br.read_bits(DIST_EXTRA[di] as usize)? as usize;
                        if dist > out.len() {
                            return Err("deflate distance out of range".to_string());
                        }
                        for _ in 0..length {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    }
                }
            }
            _ => return Err("invalid deflate block type".to_string()),
        }
        if bfinal != 0 {
            break;
        }
    }
    Ok(out)
}

fn parse_descriptor(desc: &str) -> Result<(Vec<JvmType>, JvmType), String> {
    let bytes = desc.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Err(format!("invalid JVM descriptor '{}'", desc));
    }
    let mut i = 1usize;
    let mut params = Vec::new();
    while i < bytes.len() && bytes[i] != b')' {
        match bytes[i] {
            b'I' => params.push(JvmType::Int),
            b'J' => params.push(JvmType::Long),
            b'F' => params.push(JvmType::Float),
            b'D' => params.push(JvmType::Double),
            other => {
                return Err(format!(
                    "JVM pure-leaf lift violation: unsupported param descriptor '{}' in '{}'",
                    other as char, desc
                ));
            }
        }
        i += 1;
    }
    i += 1;
    let ret = match bytes.get(i) {
        Some(b'I') => JvmType::Int,
        Some(b'J') => JvmType::Long,
        Some(b'F') => JvmType::Float,
        Some(b'D') => JvmType::Double,
        Some(b'V') => JvmType::Void,
        _ => {
            return Err(format!(
                "JVM pure-leaf lift violation: unsupported return descriptor in '{}'",
                desc
            ));
        }
    };
    Ok((params, ret))
}

fn parse_class_and_find_method(
    class_bytes: &[u8],
    method_name: &str,
) -> Result<(Vec<CpEntry>, Vec<JvmType>, JvmType, u16, u16, Vec<u8>), String> {
    let mut r = Reader::new(class_bytes);
    let magic = r.u32()?;
    if magic != 0xCAFEBABE {
        return Err("invalid JVM classfile magic".to_string());
    }
    let _minor = r.u16()?;
    let _major = r.u16()?;
    let cp_count = r.u16()? as usize;
    let mut cp = vec![CpEntry::Empty; cp_count];
    let mut i = 1usize;
    while i < cp_count {
        let tag = r.u8()?;
        match tag {
            1 => {
                let len = r.u16()? as usize;
                let s = String::from_utf8_lossy(r.bytes(len)?).to_string();
                cp[i] = CpEntry::Utf8(s);
            }
            3 => cp[i] = CpEntry::Int(r.u32()? as i32),
            4 => cp[i] = CpEntry::Float(f32::from_bits(r.u32()?)),
            5 => {
                let hi = r.u32()? as u64;
                let lo = r.u32()? as u64;
                cp[i] = CpEntry::Long(((hi << 32) | lo) as i64);
                i += 1;
            }
            6 => {
                let hi = r.u32()? as u64;
                let lo = r.u32()? as u64;
                cp[i] = CpEntry::Double(f64::from_bits((hi << 32) | lo));
                i += 1;
            }
            7 => cp[i] = CpEntry::Class(r.u16()?),
            8 => {
                let _ = r.u16()?;
                cp[i] = CpEntry::Other;
            }
            9 | 10 | 11 => {
                let ci = r.u16()?;
                let nti = r.u16()?;
                cp[i] = CpEntry::MemberRef(ci, nti);
            }
            12 => {
                let ni = r.u16()?;
                let di = r.u16()?;
                cp[i] = CpEntry::NameAndType(ni, di);
            }
            15 => { let _ = r.bytes(3)?; cp[i] = CpEntry::Other; }
            16 => { let _ = r.u16()?; cp[i] = CpEntry::Other; }
            17 | 18 => { let _ = r.bytes(4)?; cp[i] = CpEntry::Other; }
            19 | 20 => { let _ = r.u16()?; cp[i] = CpEntry::Other; }
            other => return Err(format!("unknown constant pool tag {}", other)),
        }
        i += 1;
    }
    let _access = r.u16()?;
    let _this_class = r.u16()?;
    let _super_class = r.u16()?;
    let if_count = r.u16()? as usize;
    r.bytes(if_count * 2)?;

    let field_count = r.u16()? as usize;
    for _ in 0..field_count {
        let _fa = r.u16()?;
        let _fn = r.u16()?;
        let _fd = r.u16()?;
        let ac = r.u16()? as usize;
        for _ in 0..ac {
            let _an = r.u16()?;
            let al = r.u32()? as usize;
            r.bytes(al)?;
        }
    }

    let mcount = r.u16()? as usize;
    for _ in 0..mcount {
        let _ma = r.u16()?;
        let mn_idx = r.u16()? as usize;
        let md_idx = r.u16()? as usize;
        let ac = r.u16()? as usize;
        let mname = match cp.get(mn_idx) {
            Some(CpEntry::Utf8(s)) => s.clone(),
            _ => String::new(),
        };
        let mdesc = match cp.get(md_idx) {
            Some(CpEntry::Utf8(s)) => s.clone(),
            _ => String::new(),
        };
        let mut code_info = None;
        for _ in 0..ac {
            let an_idx = r.u16()? as usize;
            let al = r.u32()? as usize;
            let abytes = r.bytes(al)?;
            let aname = match cp.get(an_idx) {
                Some(CpEntry::Utf8(s)) => s.as_str(),
                _ => "",
            };
            if aname == "Code" && mname == method_name {
                let mut cr = Reader::new(abytes);
                let max_stack = cr.u16()?;
                let max_locals = cr.u16()?;
                let clen = cr.u32()? as usize;
                let code = cr.bytes(clen)?.to_vec();
                code_info = Some((max_stack, max_locals, code));
            }
        }
        if mname == method_name {
            let (params, ret) = parse_descriptor(&mdesc)?;
            let (max_stack, max_locals, code) = code_info
                .ok_or_else(|| format!("JVM method '{}' has no Code attribute", method_name))?;
            return Ok((cp, params, ret, max_stack, max_locals, code));
        }
    }
    Err(format!("JVM method '{}' not found in class", method_name))
}

fn cp_utf8(cp: &[CpEntry], idx: u16) -> String {
    match cp.get(idx as usize) {
        Some(CpEntry::Utf8(s)) => s.clone(),
        _ => String::new(),
    }
}

fn cp_method_name(cp: &[CpEntry], idx: u16) -> String {
    if let Some(CpEntry::MemberRef(_, nti)) = cp.get(idx as usize) {
        if let Some(CpEntry::NameAndType(ni, _)) = cp.get(*nti as usize) {
            return cp_utf8(cp, *ni);
        }
    }
    String::new()
}

pub fn verify_and_lift_method(
    archive_or_class: &Path,
    class_name: &str,
    method_name: &str,
    pran_name: &str,
) -> Result<LiftedJvmMethod, String> {
    let bytes = load_class_bytes(archive_or_class, class_name)?;
    let (cp, params, ret, max_stack, max_locals, code) =
        parse_class_and_find_method(&bytes, method_name)?;

    // Pass 1: verify pure-leaf instructions and collect basic block leaders
    let mut leaders: BTreeSet<usize> = BTreeSet::new();
    leaders.insert(0);
    let mut pc = 0usize;
    while pc < code.len() {
        let op = code[pc];
        match op {
            0x00 | 0x02..=0x08 | 0x09..=0x0A | 0x0B..=0x0D | 0x0E..=0x0F
            | 0x1A..=0x1D | 0x1E..=0x21 | 0x22..=0x25 | 0x26..=0x29
            | 0x3B..=0x3E | 0x3F..=0x42 | 0x43..=0x46 | 0x47..=0x4A
            | 0x57 | 0x59
            | 0x60..=0x63 | 0x64..=0x67 | 0x68..=0x6B | 0x6C..=0x6F | 0x70..=0x73 | 0x74..=0x77
            | 0x7E..=0x83
            | 0x85..=0x90
            | 0xAC..=0xAF => pc += 1,
            0x10 | 0x12 | 0x15..=0x18 | 0x36..=0x39 => pc += 2,
            0x11 | 0x13 | 0x14 | 0x84 => pc += 3,
            0x99..=0x9E | 0x9F..=0xA4 | 0xA7 => {
                let off = i16::from_be_bytes([code[pc + 1], code[pc + 2]]) as isize;
                let tgt = (pc as isize + off) as usize;
                leaders.insert(tgt);
                if pc + 3 < code.len() {
                    leaders.insert(pc + 3);
                }
                pc += 3;
            }
            0xB8 => {
                // invokestatic — allow only self-recursion for pure leaf lifting
                let idx = u16::from_be_bytes([code[pc + 1], code[pc + 2]]);
                let m = cp_method_name(&cp, idx);
                if m != method_name {
                    return Err(format!(
                        "JVM pure-leaf lift violation in {}.{}: external invokestatic '{}' not allowed",
                        class_name, method_name, m
                    ));
                }
                pc += 3;
            }
            0xBB => {
                return Err(format!(
                    "JVM pure-leaf lift violation in {}.{}: illegal opcode 0xBB new (heap allocation forbidden)",
                    class_name, method_name
                ));
            }
            0xB6 => {
                return Err(format!(
                    "JVM pure-leaf lift violation in {}.{}: illegal opcode 0xB6 invokevirtual",
                    class_name, method_name
                ));
            }
            0xB9 => {
                return Err(format!(
                    "JVM pure-leaf lift violation in {}.{}: illegal opcode 0xB9 invokeinterface",
                    class_name, method_name
                ));
            }
            0xBA => {
                return Err(format!(
                    "JVM pure-leaf lift violation in {}.{}: illegal opcode 0xBA invokedynamic",
                    class_name, method_name
                ));
            }
            0xBF => {
                return Err(format!(
                    "JVM pure-leaf lift violation in {}.{}: illegal opcode 0xBF athrow",
                    class_name, method_name
                ));
            }
            0xC2 | 0xC3 => {
                return Err(format!(
                    "JVM pure-leaf lift violation in {}.{}: illegal monitor opcode 0x{:02X}",
                    class_name, method_name, op
                ));
            }
            other => {
                return Err(format!(
                    "JVM pure-leaf lift violation in {}.{}: unsupported opcode 0x{:02X} at pc={}",
                    class_name, method_name, other, pc
                ));
            }
        }
    }

    // Pass 2: emit clean LLVM IR using alloca-backed locals and operand stack (mem2reg optimizes fully)
    let mut ir = String::new();
    let param_sig: Vec<String> = params
        .iter()
        .enumerate()
        .map(|(i, t)| format!("{} %p{}", t.llvm(), i))
        .collect();
    ir.push_str(&format!(
        "define {} @{}({}) {{\nentry:\n",
        ret.llvm(),
        pran_name,
        param_sig.join(", ")
    ));
    let nlocals = (max_locals as usize).max(params.len() + 2);
    for i in 0..nlocals {
        ir.push_str(&format!("  %l{} = alloca i64, align 8\n", i));
        ir.push_str(&format!("  store i64 0, ptr %l{}\n", i));
    }
    let nstack = (max_stack as usize).max(8);
    for i in 0..nstack {
        ir.push_str(&format!("  %s{} = alloca i64, align 8\n", i));
    }
    let sp_slot = "%sp";
    ir.push_str(&format!("  {} = alloca i32, align 4\n", sp_slot));
    ir.push_str(&format!("  store i32 0, ptr {}\n", sp_slot));

    let mut tmp = 0usize;
    let mut next_t = || {
        let t = format!("%jt{}", tmp);
        tmp += 1;
        t
    };

    // Store params into JVM local slots (long/double occupy 2 slots)
    let mut lslot = 0usize;
    for (i, t) in params.iter().enumerate() {
        match t {
            JvmType::Int => {
                let z = next_t();
                ir.push_str(&format!("  {} = sext i32 %p{} to i64\n", z, i));
                ir.push_str(&format!("  store i64 {}, ptr %l{}\n", z, lslot));
                lslot += 1;
            }
            JvmType::Long => {
                ir.push_str(&format!("  store i64 %p{}, ptr %l{}\n", i, lslot));
                lslot += 2;
            }
            JvmType::Float => {
                let b = next_t();
                let z = next_t();
                ir.push_str(&format!("  {} = bitcast float %p{} to i32\n", b, i));
                ir.push_str(&format!("  {} = zext i32 {} to i64\n", z, b));
                ir.push_str(&format!("  store i64 {}, ptr %l{}\n", z, lslot));
                lslot += 1;
            }
            JvmType::Double => {
                let b = next_t();
                ir.push_str(&format!("  {} = bitcast double %p{} to i64\n", b, i));
                ir.push_str(&format!("  store i64 {}, ptr %l{}\n", b, lslot));
                lslot += 2;
            }
            JvmType::Void => {}
        }
    }
    ir.push_str("  br label %bb0\n");

    let leader_vec: Vec<usize> = leaders.into_iter().collect();
    let leader_set: BTreeSet<usize> = leader_vec.iter().copied().collect();
    let mut terminated = true;

    let mut stack_ptrs = String::new();
    let _ = &mut stack_ptrs;
    // Helper macro-like closures aren't great with &mut ir; inline push/pop helpers via functions
    let emit_push_i64 = |ir: &mut String, next_t: &mut dyn FnMut() -> String, val: &str| {
        let sp = next_t();
        let slot = next_t();
        let nsp = next_t();
        ir.push_str(&format!("  {} = load i32, ptr %sp\n", sp));
        let mut sel = String::from("%s0");
        for si in 1..nstack {
            let cmp = next_t();
            let ns = next_t();
            ir.push_str(&format!("  {} = icmp eq i32 {}, {}\n", cmp, sp, si));
            ir.push_str(&format!("  {} = select i1 {}, ptr %s{}, ptr {}\n", ns, cmp, si, sel));
            sel = ns;
        }
        let _ = slot;
        ir.push_str(&format!("  store i64 {}, ptr {}\n", val, sel));
        ir.push_str(&format!("  {} = add i32 {}, 1\n", nsp, sp));
        ir.push_str(&format!("  store i32 {}, ptr %sp\n", nsp));
    };

    let emit_pop_i64 = |ir: &mut String, next_t: &mut dyn FnMut() -> String| -> String {
        let sp = next_t();
        let nsp = next_t();
        let v = next_t();
        ir.push_str(&format!("  {} = load i32, ptr %sp\n", sp));
        ir.push_str(&format!("  {} = sub i32 {}, 1\n", nsp, sp));
        ir.push_str(&format!("  store i32 {}, ptr %sp\n", nsp));
        let mut sel = String::from("%s0");
        for si in 1..nstack {
            let cmp = next_t();
            let ns = next_t();
            ir.push_str(&format!("  {} = icmp eq i32 {}, {}\n", cmp, nsp, si));
            ir.push_str(&format!("  {} = select i1 {}, ptr %s{}, ptr {}\n", ns, cmp, si, sel));
            sel = ns;
        }
        ir.push_str(&format!("  {} = load i64, ptr {}\n", v, sel));
        v
    };

    pc = 0;
    let mut fallthrough_labels: HashMap<usize, bool> = HashMap::new();
    while pc < code.len() {
        if leader_set.contains(&pc) {
            if !terminated {
                ir.push_str(&format!("  br label %bb{}\n", pc));
            }
            ir.push_str(&format!("bb{}:\n", pc));
            terminated = false;
            fallthrough_labels.insert(pc, true);
        }
        if terminated {
            // skip unreachable byte until next leader
            pc += match code[pc] {
                0x10 | 0x12 | 0x15..=0x18 | 0x36..=0x39 => 2,
                0x11 | 0x13 | 0x14 | 0x84 | 0x99..=0xA7 | 0xB8 => 3,
                _ => 1,
            };
            continue;
        }
        let op = code[pc];
        match op {
            0x00 => pc += 1, // nop
            0x02..=0x08 => {
                let v = (op as i64) - 3;
                emit_push_i64(&mut ir, &mut next_t, &v.to_string());
                pc += 1;
            }
            0x09 | 0x0A => {
                let v = (op as i64) - 9;
                emit_push_i64(&mut ir, &mut next_t, &v.to_string());
                pc += 1;
            }
            0x0B..=0x0D => {
                let fv: f32 = (op - 0x0B) as f32;
                let bv = fv.to_bits() as i64;
                emit_push_i64(&mut ir, &mut next_t, &bv.to_string());
                pc += 1;
            }
            0x0E | 0x0F => {
                let dv: f64 = (op - 0x0E) as f64;
                let bv = dv.to_bits() as i64;
                emit_push_i64(&mut ir, &mut next_t, &bv.to_string());
                pc += 1;
            }
            0x10 => {
                let v = code[pc + 1] as i8 as i64;
                emit_push_i64(&mut ir, &mut next_t, &v.to_string());
                pc += 2;
            }
            0x11 => {
                let v = i16::from_be_bytes([code[pc + 1], code[pc + 2]]) as i64;
                emit_push_i64(&mut ir, &mut next_t, &v.to_string());
                pc += 3;
            }
            0x12 | 0x13 => {
                let idx = if op == 0x12 {
                    code[pc + 1] as usize
                } else {
                    u16::from_be_bytes([code[pc + 1], code[pc + 2]]) as usize
                };
                let val = match cp.get(idx) {
                    Some(CpEntry::Int(v)) => *v as i64,
                    Some(CpEntry::Float(v)) => v.to_bits() as i64,
                    _ => 0,
                };
                emit_push_i64(&mut ir, &mut next_t, &val.to_string());
                pc += if op == 0x12 { 2 } else { 3 };
            }
            0x14 => {
                let idx = u16::from_be_bytes([code[pc + 1], code[pc + 2]]) as usize;
                let val = match cp.get(idx) {
                    Some(CpEntry::Long(v)) => *v,
                    Some(CpEntry::Double(v)) => v.to_bits() as i64,
                    _ => 0,
                };
                emit_push_i64(&mut ir, &mut next_t, &val.to_string());
                pc += 3;
            }
            0x15..=0x18 => {
                let l = code[pc + 1] as usize;
                let t = next_t();
                ir.push_str(&format!("  {} = load i64, ptr %l{}\n", t, l));
                emit_push_i64(&mut ir, &mut next_t, &t);
                pc += 2;
            }
            0x1A..=0x1D => {
                let l = (op - 0x1A) as usize;
                let t = next_t();
                ir.push_str(&format!("  {} = load i64, ptr %l{}\n", t, l));
                emit_push_i64(&mut ir, &mut next_t, &t);
                pc += 1;
            }
            0x1E..=0x21 => {
                let l = (op - 0x1E) as usize;
                let t = next_t();
                ir.push_str(&format!("  {} = load i64, ptr %l{}\n", t, l));
                emit_push_i64(&mut ir, &mut next_t, &t);
                pc += 1;
            }
            0x22..=0x25 => {
                let l = (op - 0x22) as usize;
                let t = next_t();
                ir.push_str(&format!("  {} = load i64, ptr %l{}\n", t, l));
                emit_push_i64(&mut ir, &mut next_t, &t);
                pc += 1;
            }
            0x26..=0x29 => {
                let l = (op - 0x26) as usize;
                let t = next_t();
                ir.push_str(&format!("  {} = load i64, ptr %l{}\n", t, l));
                emit_push_i64(&mut ir, &mut next_t, &t);
                pc += 1;
            }
            0x36..=0x39 => {
                let l = code[pc + 1] as usize;
                let v = emit_pop_i64(&mut ir, &mut next_t);
                ir.push_str(&format!("  store i64 {}, ptr %l{}\n", v, l));
                pc += 2;
            }
            0x3B..=0x3E => {
                let l = (op - 0x3B) as usize;
                let v = emit_pop_i64(&mut ir, &mut next_t);
                ir.push_str(&format!("  store i64 {}, ptr %l{}\n", v, l));
                pc += 1;
            }
            0x3F..=0x42 => {
                let l = (op - 0x3F) as usize;
                let v = emit_pop_i64(&mut ir, &mut next_t);
                ir.push_str(&format!("  store i64 {}, ptr %l{}\n", v, l));
                pc += 1;
            }
            0x43..=0x46 => {
                let l = (op - 0x43) as usize;
                let v = emit_pop_i64(&mut ir, &mut next_t);
                ir.push_str(&format!("  store i64 {}, ptr %l{}\n", v, l));
                pc += 1;
            }
            0x47..=0x4A => {
                let l = (op - 0x47) as usize;
                let v = emit_pop_i64(&mut ir, &mut next_t);
                ir.push_str(&format!("  store i64 {}, ptr %l{}\n", v, l));
                pc += 1;
            }
            0x57 => { let _ = emit_pop_i64(&mut ir, &mut next_t); pc += 1; }
            0x59 => {
                let v = emit_pop_i64(&mut ir, &mut next_t);
                emit_push_i64(&mut ir, &mut next_t, &v);
                emit_push_i64(&mut ir, &mut next_t, &v);
                pc += 1;
            }
            0x84 => {
                // iinc
                let l = code[pc + 1] as usize;
                let inc = code[pc + 2] as i8 as i32;
                let cur = next_t();
                let c32 = next_t();
                let add = next_t();
                let s64 = next_t();
                ir.push_str(&format!("  {} = load i64, ptr %l{}\n", cur, l));
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", c32, cur));
                ir.push_str(&format!("  {} = add i32 {}, {}\n", add, c32, inc));
                ir.push_str(&format!("  {} = sext i32 {} to i64\n", s64, add));
                ir.push_str(&format!("  store i64 {}, ptr %l{}\n", s64, l));
                pc += 3;
            }
            0x60 | 0x64 | 0x68 | 0x6C | 0x70 => {
                let b = emit_pop_i64(&mut ir, &mut next_t);
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let a32 = next_t();
                let b32 = next_t();
                let res = next_t();
                let ext = next_t();
                let opc = match op {
                    0x60 => "add",
                    0x64 => "sub",
                    0x68 => "mul",
                    0x6C => "sdiv",
                    _ => "srem",
                };
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", a32, a));
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", b32, b));
                ir.push_str(&format!("  {} = {} i32 {}, {}\n", res, opc, a32, b32));
                ir.push_str(&format!("  {} = sext i32 {} to i64\n", ext, res));
                emit_push_i64(&mut ir, &mut next_t, &ext);
                pc += 1;
            }
            0x62 | 0x66 | 0x6A | 0x6E => {
                let b = emit_pop_i64(&mut ir, &mut next_t);
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let a32 = next_t();
                let b32 = next_t();
                let af = next_t();
                let bf = next_t();
                let rf = next_t();
                let ri = next_t();
                let ext = next_t();
                let opc = match op {
                    0x62 => "fadd",
                    0x66 => "fsub",
                    0x6A => "fmul",
                    _ => "fdiv",
                };
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", a32, a));
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", b32, b));
                ir.push_str(&format!("  {} = bitcast i32 {} to float\n", af, a32));
                ir.push_str(&format!("  {} = bitcast i32 {} to float\n", bf, b32));
                ir.push_str(&format!("  {} = {} float {}, {}\n", rf, opc, af, bf));
                ir.push_str(&format!("  {} = bitcast float {} to i32\n", ri, rf));
                ir.push_str(&format!("  {} = zext i32 {} to i64\n", ext, ri));
                emit_push_i64(&mut ir, &mut next_t, &ext);
                pc += 1;
            }
            0x63 | 0x67 | 0x6B | 0x6F => {
                let b = emit_pop_i64(&mut ir, &mut next_t);
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let af = next_t();
                let bf = next_t();
                let rf = next_t();
                let ri = next_t();
                let opc = match op {
                    0x63 => "fadd",
                    0x67 => "fsub",
                    0x6B => "fmul",
                    _ => "fdiv",
                };
                ir.push_str(&format!("  {} = bitcast i64 {} to double\n", af, a));
                ir.push_str(&format!("  {} = bitcast i64 {} to double\n", bf, b));
                ir.push_str(&format!("  {} = {} double {}, {}\n", rf, opc, af, bf));
                ir.push_str(&format!("  {} = bitcast double {} to i64\n", ri, rf));
                emit_push_i64(&mut ir, &mut next_t, &ri);
                pc += 1;
            }
            0x61 | 0x65 | 0x69 | 0x6D | 0x71 => {
                let b = emit_pop_i64(&mut ir, &mut next_t);
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let r = next_t();
                let opc = match op {
                    0x61 => "add",
                    0x65 => "sub",
                    0x69 => "mul",
                    0x6D => "sdiv",
                    _ => "srem",
                };
                ir.push_str(&format!("  {} = {} i64 {}, {}\n", r, opc, a, b));
                emit_push_i64(&mut ir, &mut next_t, &r);
                pc += 1;
            }
            0x74 => {
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let a32 = next_t();
                let r32 = next_t();
                let ext = next_t();
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", a32, a));
                ir.push_str(&format!("  {} = sub i32 0, {}\n", r32, a32));
                ir.push_str(&format!("  {} = sext i32 {} to i64\n", ext, r32));
                emit_push_i64(&mut ir, &mut next_t, &ext);
                pc += 1;
            }
            0x85 => {
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let a32 = next_t();
                let ext = next_t();
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", a32, a));
                ir.push_str(&format!("  {} = sext i32 {} to i64\n", ext, a32));
                emit_push_i64(&mut ir, &mut next_t, &ext);
                pc += 1;
            }
            0x86 => {
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let a32 = next_t();
                let af = next_t();
                let ri = next_t();
                let ext = next_t();
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", a32, a));
                ir.push_str(&format!("  {} = sitofp i32 {} to float\n", af, a32));
                ir.push_str(&format!("  {} = bitcast float {} to i32\n", ri, af));
                ir.push_str(&format!("  {} = zext i32 {} to i64\n", ext, ri));
                emit_push_i64(&mut ir, &mut next_t, &ext);
                pc += 1;
            }
            0x87 => {
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let a32 = next_t();
                let af = next_t();
                let ri = next_t();
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", a32, a));
                ir.push_str(&format!("  {} = sitofp i32 {} to double\n", af, a32));
                ir.push_str(&format!("  {} = bitcast double {} to i64\n", ri, af));
                emit_push_i64(&mut ir, &mut next_t, &ri);
                pc += 1;
            }
            0x88 => {
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let a32 = next_t();
                let ext = next_t();
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", a32, a));
                ir.push_str(&format!("  {} = sext i32 {} to i64\n", ext, a32));
                emit_push_i64(&mut ir, &mut next_t, &ext);
                pc += 1;
            }
            0x99..=0x9E => {
                let off = i16::from_be_bytes([code[pc + 1], code[pc + 2]]) as isize;
                let tgt = (pc as isize + off) as usize;
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let a32 = next_t();
                let c = next_t();
                let pred = match op {
                    0x99 => "eq",
                    0x9A => "ne",
                    0x9B => "slt",
                    0x9C => "sge",
                    0x9D => "sgt",
                    _ => "sle",
                };
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", a32, a));
                ir.push_str(&format!("  {} = icmp {} i32 {}, 0\n", c, pred, a32));
                ir.push_str(&format!("  br i1 {}, label %bb{}, label %bb{}\n", c, tgt, pc + 3));
                terminated = true;
                pc += 3;
            }
            0x9F..=0xA4 => {
                let off = i16::from_be_bytes([code[pc + 1], code[pc + 2]]) as isize;
                let tgt = (pc as isize + off) as usize;
                let b = emit_pop_i64(&mut ir, &mut next_t);
                let a = emit_pop_i64(&mut ir, &mut next_t);
                let a32 = next_t();
                let b32 = next_t();
                let c = next_t();
                let pred = match op {
                    0x9F => "eq",
                    0xA0 => "ne",
                    0xA1 => "slt",
                    0xA2 => "sge",
                    0xA3 => "sgt",
                    _ => "sle",
                };
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", a32, a));
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", b32, b));
                ir.push_str(&format!("  {} = icmp {} i32 {}, {}\n", c, pred, a32, b32));
                ir.push_str(&format!("  br i1 {}, label %bb{}, label %bb{}\n", c, tgt, pc + 3));
                terminated = true;
                pc += 3;
            }
            0xA7 => {
                let off = i16::from_be_bytes([code[pc + 1], code[pc + 2]]) as isize;
                let tgt = (pc as isize + off) as usize;
                ir.push_str(&format!("  br label %bb{}\n", tgt));
                terminated = true;
                pc += 3;
            }
            0xB8 => {
                // Self-recursive invokestatic
                let mut raw_args = Vec::new();
                for _ in 0..params.len() {
                    raw_args.push(emit_pop_i64(&mut ir, &mut next_t));
                }
                raw_args.reverse();
                let mut call_args = Vec::new();
                for (i, t) in params.iter().enumerate() {
                    match t {
                        JvmType::Int => {
                            let c = next_t();
                            ir.push_str(&format!("  {} = trunc i64 {} to i32\n", c, raw_args[i]));
                            call_args.push(format!("i32 {}", c));
                        }
                        JvmType::Long => call_args.push(format!("i64 {}", raw_args[i])),
                        JvmType::Float => {
                            let c = next_t();
                            let f = next_t();
                            ir.push_str(&format!("  {} = trunc i64 {} to i32\n", c, raw_args[i]));
                            ir.push_str(&format!("  {} = bitcast i32 {} to float\n", f, c));
                            call_args.push(format!("float {}", f));
                        }
                        JvmType::Double => {
                            let d = next_t();
                            ir.push_str(&format!("  {} = bitcast i64 {} to double\n", d, raw_args[i]));
                            call_args.push(format!("double {}", d));
                        }
                        JvmType::Void => {}
                    }
                }
                let r = next_t();
                ir.push_str(&format!(
                    "  {} = call {} @{}({})\n",
                    r,
                    ret.llvm(),
                    pran_name,
                    call_args.join(", ")
                ));
                match ret {
                    JvmType::Int => {
                        let e = next_t();
                        ir.push_str(&format!("  {} = sext i32 {} to i64\n", e, r));
                        emit_push_i64(&mut ir, &mut next_t, &e);
                    }
                    JvmType::Long => emit_push_i64(&mut ir, &mut next_t, &r),
                    JvmType::Float => {
                        let b = next_t();
                        let e = next_t();
                        ir.push_str(&format!("  {} = bitcast float {} to i32\n", b, r));
                        ir.push_str(&format!("  {} = zext i32 {} to i64\n", e, b));
                        emit_push_i64(&mut ir, &mut next_t, &e);
                    }
                    JvmType::Double => {
                        let b = next_t();
                        ir.push_str(&format!("  {} = bitcast double {} to i64\n", b, r));
                        emit_push_i64(&mut ir, &mut next_t, &b);
                    }
                    JvmType::Void => {}
                }
                pc += 3;
            }
            0xAC => {
                let v = emit_pop_i64(&mut ir, &mut next_t);
                let r = next_t();
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", r, v));
                ir.push_str(&format!("  ret i32 {}\n", r));
                terminated = true;
                pc += 1;
            }
            0xAD => {
                let v = emit_pop_i64(&mut ir, &mut next_t);
                ir.push_str(&format!("  ret i64 {}\n", v));
                terminated = true;
                pc += 1;
            }
            0xAE => {
                let v = emit_pop_i64(&mut ir, &mut next_t);
                let b = next_t();
                let r = next_t();
                ir.push_str(&format!("  {} = trunc i64 {} to i32\n", b, v));
                ir.push_str(&format!("  {} = bitcast i32 {} to float\n", r, b));
                ir.push_str(&format!("  ret float {}\n", r));
                terminated = true;
                pc += 1;
            }
            0xAF => {
                let v = emit_pop_i64(&mut ir, &mut next_t);
                let r = next_t();
                ir.push_str(&format!("  {} = bitcast i64 {} to double\n", r, v));
                ir.push_str(&format!("  ret double {}\n", r));
                terminated = true;
                pc += 1;
            }
            _ => {
                pc += 1;
            }
        }
    }
    if !terminated {
        match ret {
            JvmType::Void => ir.push_str("  ret void\n"),
            JvmType::Int => ir.push_str("  ret i32 0\n"),
            JvmType::Long => ir.push_str("  ret i64 0\n"),
            JvmType::Float => ir.push_str("  ret float 0.0\n"),
            JvmType::Double => ir.push_str("  ret double 0.0\n"),
        }
    }
    ir.push_str("}\n\n");

    Ok(LiftedJvmMethod {
        pran_name: pran_name.to_string(),
        class_name: class_name.to_string(),
        method_name: method_name.to_string(),
        params,
        ret,
        llvm_ir: ir,
    })
}

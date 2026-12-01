
use super::h58::{self, Region, Shape, Tlas};
use crate::decode::{Format, Instr, Operand};
use std::collections::{BTreeSet, HashMap, HashSet};

pub const V: u32 = 256;
pub const SCC: u32 = 999;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Flags {
    Const(u32),
    Reg(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mask {
    Const(u32),
    Shifted(Operand),
    Low8(Operand),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Walk {
    pub region: Region,
    pub emit_at: usize,
    pub exit: usize,
    pub skip: BTreeSet<usize>,
    pub tlas: Tlas,
    pub origin: [Operand; 3],
    pub dir: [Operand; 3],
    pub tmin: Operand,
    pub tmax: Operand,
    pub mask: Mask,
    pub flags: Flags,
    pub t_reg: u32,
    pub status_regs: Vec<u32>,
    pub getters: Vec<(usize, u32, &'static str)>,
    pub after_skip: BTreeSet<usize>,
    pub front_min: Option<u32>,
    pub lambda: Option<super::h116::Lambda>,
}

pub(super) fn op_reg(o: Operand) -> Option<u32> {
    match o {
        Operand::Sgpr(n) => Some(n as u32),
        Operand::VccLo => Some(106),
        Operand::VccHi => Some(107),
        Operand::M0 => Some(124),
        Operand::ExecLo => Some(126),
        Operand::ExecHi => Some(127),
        Operand::Vgpr(n) => Some(V + n as u32),
        Operand::Scc => Some(SCC),
        _ => None,
    }
}

fn wide(n: &str) -> bool {
    n.contains("64")
}

pub fn reads(i: &Instr, wave32: bool) -> Vec<u32> {
    let mut r = Vec::new();
    let mut add = |o: Operand, two: bool, r: &mut Vec<u32>| {
        if let Some(x) = op_reg(o) {
            r.push(x);
            if two && x != SCC {
                r.push(x + 1);
            }
        }
    };
    let n = i.name;
    let w = wide(n);
    let sreg = |c: u32| -> Option<u32> { (c <= 107 || c == 124 || c == 126 || c == 127).then_some(c) };
    let exec = |r: &mut Vec<u32>| {
        r.push(126);
        if !wave32 {
            r.push(127);
        }
    };
    match i.format {
        Format::Sop2 | Format::Sopc => {
            add(i.src(7, 0), w, &mut r);
            add(i.src(15, 8), w && !n.contains("LSHL") && !n.contains("LSHR") && !n.contains("ASHR") && !n.contains("BFE"), &mut r);
            if n.contains("CSELECT") || n.contains("ADDC") || n.contains("SUBB") {
                r.push(SCC);
            }
        }
        Format::Sop1 => {
            add(i.src(7, 0), w, &mut r);
            if n.contains("SAVEEXEC") || n.contains("WREXEC") {
                r.extend([126, 127]);
            }
            if n.contains("CMOV") {
                r.push(SCC);
                r.extend(sreg(i.bits(22, 16)));
            }
            if n.contains("MOVREL") || n.contains("SETPC") || n.contains("SWAPPC") {
                r.extend(0..128);
            }
        }
        Format::Sopk => {
            let d = i.bits(22, 16);
            if n.starts_with("S_CMPK") || n.starts_with("S_ADDK") || n.starts_with("S_MULK") || n.contains("CMOVK") {
                r.extend(sreg(d));
            }
            if n.contains("CMOVK") {
                r.push(SCC);
            }
            if n.contains("SETREG") || n.contains("GETREG") {
                r.extend(sreg(d));
            }
        }
        Format::Sopp => {
            if n.contains("SCC") {
                r.push(SCC);
            }
            if n.contains("VCC") {
                r.extend([106, 107]);
            }
            if n.contains("EXEC") {
                r.extend([126, 127]);
            }
        }
        Format::Smem => {
            let b = i.bits(5, 0) * 2;
            r.extend([b, b + 1]);
            if n.contains("BUFFER") {
                r.extend([b + 2, b + 3]);
            }
            r.extend(sreg(i.bits(63, 57)));
        }
        Format::Vop1 | Format::Vop2 | Format::Vopc => {
            let s0 = i.bits(8, 0);
            let w1 = i.words.get(1).copied().unwrap_or(0);
            let sdwa = s0 == 249;
            if matches!(s0, 233 | 234 | 249 | 250) && !precise() {
                let x = w1 & 0xff;
                r.extend([V + x, x.min(105)]);
            } else if matches!(s0, 233 | 234 | 249 | 250) {
                let x = w1 & 0xff;
                if sdwa && w1 >> 23 & 1 == 1 {
                    if x < 106 {
                        r.push(x);
                    }
                } else {
                    r.push(V + x);
                }
            } else {
                add(i.src(8, 0), w, &mut r);
            }
            if i.format != Format::Vop1 {
                if sdwa && w1 >> 31 & 1 == 1 && precise() {
                    let x = i.bits(16, 9) & 0xff;
                    if x < 106 {
                        r.push(x);
                    }
                } else {
                    let v1 = V + i.bits(16, 9);
                    r.push(v1);
                    if w {
                        r.push(v1 + 1);
                    }
                }
            }
            if n.contains("CNDMASK") || n.contains("_CI_") || n.contains("CO_CI") || n.contains("SUBB") || n.contains("ADDC") {
                r.push(106);
                if !wave32 {
                    r.push(107);
                }
            }
            if n.contains("MADAK") || n.contains("MADMK") || n.contains("FMAAK") || n.contains("FMAMK") || n.contains("FMAC") || n.contains("MAC_") || n.contains("_DOT2C") {
                r.push(V + i.bits(24, 17));
            }
            if n == "V_SWAP_B32" && i.format == Format::Vop1 {
                r.push(V + i.bits(24, 17));
            } else if n.contains("MOVREL") || n.contains("SWAP") {
                r.extend(V..V + 256);
            }
            if n.contains("WRITELANE") || n.contains("READLANE") {
                r.push(124);
            }
            exec(&mut r);
        }
        Format::Vop3a | Format::Vop3b | Format::Vop3p => {
            add(i.src(40, 32), w, &mut r);
            add(i.src(49, 41), w, &mut r);
            add(i.src(58, 50), w || (!wave32 && (n.contains("CNDMASK") || n.contains("CO_CI") || n.contains("ADDC") || n.contains("SUBB"))), &mut r);
            if n.contains("FMAC") || n.contains("MAC_") || n.contains("WRITELANE") {
                r.push(V + i.bits(7, 0));
            }
            if n.contains("MOVREL") || n.contains("SWAP") {
                r.extend(V..V + 256);
            }
            exec(&mut r);
        }
        Format::Ds => {
            let w = if n.contains("B128") { 4 } else if n.contains("B96") { 3 } else if n.contains("64") { 2 } else { 1 };
            r.push(V + i.bits(39, 32));
            let d0 = V + i.bits(47, 40);
            r.extend(d0..d0 + w);
            if n.contains("2") || n.contains("CMPST") || n.contains("MSKOR") || n.contains("CMPSWAP") {
                let d1 = V + i.bits(55, 48);
                r.extend(d1..d1 + w);
            }
            r.push(124);
            exec(&mut r);
        }
        Format::Mubuf | Format::Mtbuf => {
            let a = V + i.bits(39, 32);
            r.extend([a, a + 1]);
            let d = V + i.bits(47, 40);
            r.extend(d..d + 4);
            let s = i.bits(52, 48) * 4;
            r.extend(s..s + 4);
            r.extend(sreg(i.bits(63, 56)));
            exec(&mut r);
        }
        Format::Mimg => {
            r.extend(super::h45::mimg_addr(i).into_iter().map(|x| V + x));
            let d = V + i.bits(47, 40);
            r.extend(d..d + 4);
            let s = i.bits(52, 48) * 4;
            r.extend(s..s + 8);
            let t = i.bits(57, 53) * 4;
            r.extend(t..t + 4);
            exec(&mut r);
        }
        Format::Flat | Format::Global | Format::Scratch => {
            let a = V + i.bits(39, 32);
            r.extend([a, a + 1]);
            let d = V + i.bits(47, 40);
            r.extend(d..d + 4);
            let s = i.bits(54, 48);
            if s < 106 {
                r.extend([s, s + 1]);
            }
            exec(&mut r);
        }
        Format::Exp => {
            for (hi, lo) in [(39, 32), (47, 40), (55, 48), (63, 56)] {
                r.push(V + i.bits(hi, lo));
            }
            exec(&mut r);
        }
        Format::Vintrp => {
            r.push(V + i.bits(7, 0));
            r.push(124);
            exec(&mut r);
        }
    }
    r
}

thread_local! {
    static W32: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PRECISE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn writes(i: &Instr) -> Option<Vec<u32>> {
    use super::h4::{sgpr_writes, vgpr_writes, Wr};
    let mut r = Vec::new();
    if i.format == Format::Sop1 && (i.name.contains("SAVEEXEC") || i.name.contains("WREXEC")) {
        let d = i.bits(22, 16);
        r.extend([d, 126, 127, SCC]);
        if i.name.contains("_B64") {
            r.push(d + 1);
        }
        return Some(r);
    }
    if i.format == Format::Vop1 && i.name == "V_SWAP_B32" && i.bits(8, 0) >= 256 && !matches!(i.bits(8, 0), 233 | 234 | 249 | 250) {
        return Some(vec![V + i.bits(24, 17), V + i.bits(8, 0) - 256]);
    }
    if i.format == Format::Vop3a && i.op < 256 && !i.name.starts_with("V_CMPX") {
        let d = i.bits(7, 0);
        r.push(d);
        if !W32.with(|w| w.get()) {
            r.push(d + 1);
        }
        return Some(r);
    }
    if i.format == Format::Vopc && !i.name.starts_with("V_CMPX") {
        let d = if precise() { vopc_dst(i) } else { 106 };
        r.push(d);
        if !W32.with(|w| w.get()) {
            r.push(d + 1);
        }
        return Some(r);
    }
    if i.format == Format::Vop3a && super::h116::co_ci(i.name) && precise() {
        let d = i.bits(14, 8);
        r.extend([V + i.bits(7, 0), d]);
        if !W32.with(|w| w.get()) {
            r.push(d + 1);
        }
        return Some(r);
    }
    if i.format == Format::Vop3a && i.op < 256 && i.name.starts_with("V_CMPX") {
        let d = i.bits(7, 0);
        r.extend([d, d + 1, 126, 127]);
        return Some(r);
    }
    match sgpr_writes(i) {
        Wr::None => {}
        Wr::Range(a, b) => r.extend(a..=b),
        Wr::All => return None,
    }
    let n = i.name;
    let valu = matches!(i.format, Format::Vop1 | Format::Vop2) || (matches!(i.format, Format::Vop3a | Format::Vop3b) && i.op >= 256);
    let count = |s: &str| match n.trim_start_matches(s) {
        "" => Some(1),
        "X2" => Some(2),
        "X3" => Some(3),
        "X4" => Some(4),
        _ => None,
    };
    if valu && !n.contains("SWAP") && !n.contains("MOVREL") && !n.contains("QSAD") && !n.contains("WRITELANE") && !n.contains("READLANE") && !n.contains("READFIRSTLANE") {
        let d = vdst(i).unwrap();
        r.push(V + d);
        if n.contains("64") {
            r.push(V + d + 1);
        }
    } else if let (Format::Global, true, Some(c)) = (i.format, n.starts_with("GLOBAL_LOAD_DWORD"), count("GLOBAL_LOAD_DWORD")) {
        let d = i.bits(63, 56);
        r.extend(V + d..V + d + c);
    } else if i.format == Format::Ds && n.starts_with("DS_WRITE") && !n.contains("RTN") {
    } else if i.format == Format::Ds && (n.contains("RTN") || n.starts_with("DS_READ")) && !n.contains("ADDTID") {
        let w = if n.contains("B128") { 4 } else if n.contains("B96") { 3 } else if n.contains("64") { 2 } else { 1 };
        let w = if n.contains("READ2") { 2 * w } else { w };
        let d = i.bits(63, 56);
        r.extend(V + d..V + d + w);
    } else if i.format == Format::Mimg && n.starts_with("IMAGE_BVH") {
        let d = i.bits(47, 40);
        r.extend(V + d..V + d + 4);
    } else {
        match vgpr_writes(i) {
            Wr::None => {}
            Wr::Range(a, b) => r.extend(V + a..=V + b),
            Wr::All => return None,
        }
    }
    if matches!(i.format, Format::Sop1 | Format::Sop2 | Format::Sopc | Format::Sopk) {
        r.push(SCC);
    }
    if i.name.starts_with("V_SWAP") || i.name.contains("MOVREL") || i.name.contains("SETPC") || i.name.contains("SWAPPC") {
        return None;
    }
    Some(r)
}

pub(super) fn kills(i: &Instr, wave32: bool) -> Vec<u32> {
    let n = i.name;
    match i.format {
        Format::Sop1 | Format::Sop2 | Format::Sopk if !n.contains("SAVEEXEC") && !n.contains("WREXEC") && !n.contains("CMOV") && !n.starts_with("S_CMPK") && !n.contains("SETREG") && !n.contains("MOVREL") && !n.contains("PC_B64") => {
            let d = i.bits(22, 16);
            let mut r: Vec<u32> = if wide(n) && !n.contains("BFM_B64") && !n.contains("BCNT") && !n.contains("FF") { vec![d, d + 1] } else if n.contains("BFM_B64") || n == "S_LSHR_B64" || n == "S_LSHL_B64" || n == "S_ASHR_I64" { vec![d, d + 1] } else { vec![d] };
            r.retain(|x| *x <= 127);
            r
        }
        Format::Sopc => vec![SCC],
        Format::Smem if n.starts_with("S_LOAD_DWORD") || n.starts_with("S_BUFFER_LOAD_DWORD") => {
            let c = match n.trim_start_matches("S_BUFFER_LOAD_DWORD").trim_start_matches("S_LOAD_DWORD") {
                "" => 1,
                "X2" => 2,
                "X4" => 4,
                "X8" => 8,
                "X16" => 16,
                _ => 0,
            };
            let d = i.bits(12, 6);
            (d..d + c).collect()
        }
        Format::Vopc if !n.starts_with("V_CMPX") => {
            let d = if precise() { vopc_dst(i) } else { 106 };
            if wave32 {
                vec![d]
            } else {
                vec![d, d + 1]
            }
        }
        Format::Vop3a if i.op < 256 && !n.starts_with("V_CMPX") => {
            let d = i.bits(7, 0);
            if wave32 {
                vec![d]
            } else {
                vec![d, d + 1]
            }
        }
        Format::Vop3a if i.op >= 256 && matches!(n, "V_LSHRREV_B64" | "V_LSHLREV_B64" | "V_ASHRREV_I64") && i.bits(63, 59) == 0 => {
            let d = i.bits(7, 0);
            vec![V + d, V + d + 1]
        }
        Format::Vop1 | Format::Vop2 | Format::Vop3a | Format::Vop3b if !n.contains("64") && !n.contains("SWAP") && !n.contains("MOVREL") && !n.contains("QSAD") && !n.contains("READLANE") && !n.contains("WRITELANE") && !(i.format == Format::Vop3a && i.op < 256) && !matches!(i.bits(8, 0), 249) => {
            let d = if matches!(i.format, Format::Vop1 | Format::Vop2) { i.bits(24, 17) } else { i.bits(7, 0) };
            vec![V + d]
        }
        _ => Vec::new(),
    }
}

fn vopc_dst(i: &Instr) -> u32 {
    let w1 = i.words.get(1).copied().unwrap_or(0);
    if i.bits(8, 0) == 249 && w1 >> 15 & 1 == 1 {
        (w1 >> 8) & 0x7f
    } else {
        106
    }
}

pub(super) fn is_branch(n: &str) -> bool {
    n == "S_BRANCH" || n.starts_with("S_CBRANCH_")
}

pub(super) fn branch_target(code: &[Instr], i: &Instr) -> Option<usize> {
    let at = i.at as i64 + 4 + ((i.bits(15, 0) as u16) as i16 as i64) * 4;
    code.binary_search_by_key(&(at as usize), |c| c.at).ok().or((at as usize == code.last().map_or(0, |l| l.at + 4 * l.words.len())).then_some(code.len()))
}

fn live_after(code: &[Instr], exit: usize, start: usize, wave32: bool) -> (Vec<(u32, usize)>, HashSet<u32>, Vec<(u32, usize)>) {
    let targets: HashSet<usize> = code.iter().filter(|c| is_branch(c.name)).filter_map(|c| branch_target(code, c)).collect();
    let mut killed: HashSet<u32> = HashSet::new();
    let mut vkilled: HashSet<u32> = HashSet::new();
    let mut first = Vec::new();
    let mut k = exit;
    while k < code.len() {
        if k > exit && targets.contains(&k) {
            break;
        }
        let i = &code[k];
        if i.name == "S_ENDPGM" || i.name == "S_CODE_END" {
            return (first, HashSet::new(), Vec::new());
        }
        for r in reads(i, wave32) {
            if !killed.contains(&r) && !(r >= V && r < SCC && vkilled.contains(&r)) {
                first.push((r, k));
            }
        }
        if is_branch(i.name) {
            k += 1;
            break;
        }
        let ks = kills(i, wave32);
        for r in ks {
            if (V..SCC).contains(&r) {
                vkilled.insert(r);
            } else {
                killed.insert(r);
            }
        }
        if writes(i).is_none_or(|w| w.contains(&126) || w.contains(&127)) {
            vkilled.clear();
        }
        k += 1;
    }
    let mut later = HashSet::new();
    let mut from = k;
    for (j, c) in code.iter().enumerate().skip(exit) {
        if is_branch(c.name) {
            if let Some(t) = branch_target(code, c) {
                if t < from {
                    from = t;
                }
            }
        }
        let _ = j;
    }
    let _ = start;
    let straight = exit..k;
    let mut later_at = Vec::new();
    let (mut bk, mut bvk): (HashSet<u32>, HashSet<u32>) = (HashSet::new(), HashSet::new());
    for (j, c) in code.iter().enumerate().skip(from.min(code.len())) {
        if targets.contains(&j) {
            bk.clear();
            bvk.clear();
        }
        let r = reads(c, wave32);
        if !straight.contains(&j) {
            later_at.extend(r.iter().filter(|&&x| !bk.contains(&x) && !(x >= V && x < SCC && bvk.contains(&x))).map(|&x| (x, j)));
        }
        later.extend(r);
        if is_branch(c.name) {
            bk.clear();
            bvk.clear();
            continue;
        }
        for x in kills(c, wave32) {
            if (V..SCC).contains(&x) {
                bvk.insert(x);
            } else {
                bk.insert(x);
            }
        }
        if writes(c).is_none_or(|w| w.contains(&126) || w.contains(&127)) {
            bvk.clear();
        }
    }
    (first, later, later_at)
}

fn committed_reads(code: &[Instr], exit: usize, replaced: &BTreeSet<usize>, regs: &[u32], wave32: bool) -> HashMap<u32, Result<usize, String>> {
    let n = code.len();
    let full: u32 = (1u32 << regs.len()) - 1;
    let mut fin: Vec<Option<u32>> = vec![None; n];
    let mut out: HashMap<u32, Result<usize, String>> = HashMap::new();
    if exit >= n {
        return out;
    }
    fin[exit] = Some(0);
    let mut work = vec![exit];
    let mut steps = 0usize;
    while let Some(k) = work.pop() {
        steps += 1;
        if steps > 400_000 {
            for &r in regs {
                out.entry(r).or_insert_with(|| Err("the code after the walk is too large to follow".into()));
            }
            return out;
        }
        let i = &code[k];
        let mut f = fin[k].unwrap();
        if !replaced.contains(&k) {
            for (j, &r) in regs.iter().enumerate() {
                if f & (1 << j) == 0 && reads(i, wave32).contains(&r) && !status_use(i, r - V) {
                    out.entry(r).or_insert(Ok(k));
                }
            }
            if writes(i).is_none_or(|w| w.contains(&126) || w.contains(&127)) {
                f = 0;
            }
            let ks = kills(i, wave32);
            for (j, r) in regs.iter().enumerate() {
                if ks.contains(r) {
                    f |= 1 << j;
                }
            }
        }
        let f = f & full;
        let mut succ = Vec::new();
        match i.name {
            "S_ENDPGM" | "S_CODE_END" => {}
            "S_SETPC_B64" | "S_SWAPPC_B64" | "S_CALL_B64" | "S_RFE_B64" => {
                for &r in regs {
                    out.entry(r).or_insert_with(|| Err(format!("+{:#x}: {} after the walk (its target is not followed)", i.at, i.name)));
                }
                continue;
            }
            name if is_branch(name) => {
                let Some(t) = branch_target(code, i) else {
                    for &r in regs {
                        out.entry(r).or_insert_with(|| Err(format!("+{:#x}: a branch after the walk to no instruction", i.at)));
                    }
                    continue;
                };
                succ.push(t);
                if name != "S_BRANCH" {
                    succ.push(k + 1);
                }
            }
            _ => succ.push(k + 1),
        }
        for s in succ {
            if s >= code.len() {
                continue;
            }
            let nf = match fin[s] {
                None => f,
                Some(old) => old & f,
            };
            if fin[s] != Some(nf) {
                fin[s] = Some(nf);
                work.push(s);
            }
        }
    }
    out
}

pub(super) fn vdst(i: &Instr) -> Option<u32> {
    match i.format {
        Format::Vop1 | Format::Vop2 => Some(i.bits(24, 17)),
        Format::Vop3a | Format::Vop3b if i.op >= 256 => Some(i.bits(7, 0)),
        _ => None,
    }
}

pub(super) fn cndmask(i: &Instr) -> Option<(u32, Operand, Operand, Operand)> {
    if i.name != "V_CNDMASK_B32" {
        return None;
    }
    match i.format {
        Format::Vop2 if !matches!(i.bits(8, 0), 233 | 234 | 249 | 250) => Some((i.bits(24, 17), i.src(8, 0), Operand::Vgpr(i.bits(16, 9) as u8), Operand::VccLo)),
        Format::Vop3a if i.bits(10, 8) == 0 && i.bits(63, 61) == 0 => Some((i.bits(7, 0), i.src(40, 32), i.src(49, 41), i.src(58, 50))),
        _ => None,
    }
}

pub(super) fn compare(i: &Instr) -> Option<(&'static str, u32, Operand, Operand)> {
    if !i.name.starts_with("V_CMP_") {
        return None;
    }
    match i.format {
        Format::Vopc if !matches!(i.bits(8, 0), 233 | 234 | 249 | 250) => Some((i.name, 106, i.src(8, 0), Operand::Vgpr(i.bits(16, 9) as u8))),
        Format::Vop3a if i.op < 256 && i.bits(10, 8) == 0 && i.bits(63, 61) == 0 => Some((i.name, i.bits(7, 0), i.src(40, 32), i.src(49, 41))),
        _ => None,
    }
}

pub(super) fn sgpr_of(o: Operand) -> Option<u32> {
    match o {
        Operand::Sgpr(n) => Some(n as u32),
        Operand::VccLo => Some(106),
        _ => None,
    }
}

pub(super) fn last_writer(code: &[Instr], lo: usize, k: usize, r: u32) -> Option<usize> {
    (lo..k).rev().find(|&j| writes(&code[j]).is_none_or(|w| w.contains(&r)))
}

pub(super) fn writes_in(code: &[Instr], lo: usize, hi: usize, r: u32) -> bool {
    (lo..hi).any(|j| writes(&code[j]).is_none_or(|w| w.contains(&r)))
}

pub(super) fn or_leaves(code: &[Instr], lo: usize, k: usize, m: u32, depth: u32, out: &mut Vec<usize>) -> Result<(), String> {
    if depth > 6 {
        return Err("rt walk: the commit mask is a deeper OR than measured".into());
    }
    let Some(d) = last_writer(code, lo, k, m) else { return Err(format!("rt walk: the commit mask s{m} is not written in the loop")) };
    let i = &code[d];
    if compare(i).is_some_and(|c| c.1 == m) {
        out.push(d);
        return Ok(());
    }
    if (i.name == "S_OR_B32" || (i.name == "S_OR_B64" && !W32.with(|w| w.get()))) && i.bits(22, 16) == m {
        for o in [i.src(7, 0), i.src(15, 8)] {
            let Some(s) = sgpr_of(o) else { return Err(format!("+{:#x}: the commit mask ORs a non-register", i.at)) };
            or_leaves(code, lo, d, s, depth + 1, out)?;
        }
        return Ok(());
    }
    Err(format!("+{:#x}: the commit mask is made by {} (an OR of the T, TMin and face tests measured: any-hit or other decision)", i.at, i.name))
}

struct Front {
    tests: Vec<usize>,
    r: u32,
    allow: Vec<usize>,
}

fn front_lambda(code: &[Instr], head: usize, c: usize, m: u32, cand: u8) -> Result<Front, Option<String>> {
    let w64 = !W32.with(|w| w.get());
    let Some(d) = last_writer(code, head, c, m) else { return Err(None) };
    let i = &code[d];
    if !(i.name == "S_AND_B32" || (i.name == "S_AND_B64" && w64)) || i.bits(22, 16) != m {
        return Err(None);
    }
    let e = |k: usize, what: &str| Some(format!("+{:#x}: {what}", code[k].at));
    let vg = |o: Operand| if let Operand::Vgpr(v) = o { Some(v as u32) } else { None };
    let wr = |k: usize, v: u32, name: &str| last_writer(code, head, k, V + v).filter(|&j| code[j].name == name && vdst(&code[j]) == Some(v));
    let (mut hk, mut op) = (None, None);
    for o in [i.src(7, 0), i.src(15, 8)] {
        let Some(sg) = sgpr_of(o) else { return Err(e(d, "the lambda's AND reads a non-register")) };
        let Some(k) = last_writer(code, head, d, sg) else { return Err(e(d, "an operand of the lambda's AND is not written in the loop")) };
        match compare(&code[k]).filter(|x| x.1 == sg) {
            Some(("V_CMP_EQ_I32" | "V_CMP_EQ_U32", _, Operand::Literal(0xfe), Operand::Vgpr(h))) => hk = Some((k, h as u32)),
            Some(("V_CMP_NE_I32" | "V_CMP_NE_U32", _, Operand::Int(1), Operand::Vgpr(o))) => op = Some((k, o as u32)),
            _ => return Err(e(k, &format!("{} in the lambda's AND (the hit kind == 0xfe and opacity != 1 tests measured)", code[k].name))),
        }
    }
    let (Some((kf, h)), Some((ko, o))) = (hk, op) else { return Err(e(d, "the lambda's AND is not of the hit kind and opacity tests")) };
    let Some(kx) = wr(kf, h, "V_XOR_B32").filter(|&j| code[j].format == Format::Vop2) else { return Err(e(kf, "the hit kind is not a v_xor_b32")) };
    let mut state = None;
    let mut det = false;
    for x in [vg(code[kx].src(8, 0)), Some(code[kx].bits(16, 9))] {
        let Some(x) = x else { return Err(e(kx, "the hit kind's XOR reads a non-VGPR")) };
        if let Some(j) = wr(kx, x, "V_BFE_U32").filter(|&j| code[j].format == Format::Vop3a && code[j].src(49, 41) == Operand::Int(1) && code[j].src(58, 50) == Operand::Int(1)) {
            state = vg(code[j].src(40, 32));
        } else if let Some(j) = wr(kx, x, "V_CNDMASK_B32") {
            let Some((_, Operand::Literal(0xff), Operand::Vgpr(z), mk)) = cndmask(&code[j]) else { return Err(e(j, "the facing select is not cndmask(0xff, 0xfe)")) };
            let zw = wr(j, z as u32, "V_MOV_B32").is_some_and(|q| code[q].src(8, 0) == Operand::Literal(0xfe));
            let Some(ms) = sgpr_of(mk) else { return Err(e(j, "the facing select's mask is not an SGPR")) };
            let dt = last_writer(code, head, j, ms).and_then(|q| compare(&code[q]).filter(|x| x.1 == ms));
            det = zw && matches!(dt, Some(("V_CMP_LT_F32", _, Operand::Int(0), Operand::Vgpr(_))));
            if !det {
                return Err(e(j, "the facing select is not 0xfe when 0 < det, else 0xff"));
            }
        } else {
            return Err(e(kx, "a hit-kind XOR operand of a shape not measured"));
        }
    }
    let Some(st) = state.filter(|_| det) else { return Err(e(kx, "the hit kind is not (bit 1 of the ray state) XOR the facing")) };
    let Some(ka) = wr(ko, o, "V_AND_OR_B32").filter(|&j| matches!((code[j].src(40, 32), code[j].src(49, 41)), (x, y) if (x, y) == (Operand::Vgpr(o as u8), Operand::Int(1)) || (x, y) == (Operand::Int(1), Operand::Vgpr(o as u8)))) else { return Err(e(ko, "the opacity is not (o & 1) | force bits")) };
    let Some(x) = vg(code[ka].src(58, 50)) else { return Err(e(ka, "the opacity's force bits are not a VGPR")) };
    let Some(kb) = wr(ka, x, "V_BFE_U32").filter(|&j| code[j].src(40, 32) == Operand::Vgpr(st as u8) && code[j].src(49, 41) == Operand::Int(4) && code[j].src(58, 50) == Operand::Int(2)) else { return Err(e(ka, "the force bits are not bits 4..5 of the same ray state")) };
    let loop_end = (c..code.len()).filter(|&k| is_branch(code[k].name) && branch_target(code, &code[k]).is_some_and(|t| t <= head)).max().unwrap_or(c);
    for (v, def, only) in [(o, ka, ko), (x, kb, ka)] {
        if let Some(k) = (head..=loop_end).find(|&k| k != only && k != def && reads(&code[k], !w64).contains(&(V + v)) && last_writer(code, head, k, V + v) == Some(def)) {
            return Err(e(k, &format!("the lambda's v{v} is read again by {}", code[k].name)));
        }
    }
    let Some(kg) = last_writer(code, head, d, 126) else { return Err(e(d, "no EXEC gate before the lambda")) };
    let g = &code[kg];
    if !(g.name == "S_AND_SAVEEXEC_B32" || (g.name == "S_AND_SAVEEXEC_B64" && w64)) {
        return Err(e(kg, &format!("the lambda's EXEC gate is {} (s_and_saveexec measured)", g.name)));
    }
    if let Some(k) = (kg + 1..=c).find(|&k| is_branch(code[k].name) && code[k].name != "S_CBRANCH_EXECZ") {
        return Err(e(k, "a branch between the EXEC gate and the commit"));
    }
    if let Some(k) = (kg + 1..=c).find(|&k| writes(&code[k]).is_none_or(|w| w.contains(&126))) {
        return Err(e(k, "EXEC written between the gate and the commit"));
    }
    let Some(sy) = sgpr_of(g.src(7, 0)) else { return Err(e(kg, "the EXEC gate reads a non-register")) };
    let Some(kn) = last_writer(code, head, kg, sy) else { return Err(e(kg, "the EXEC gate's mask is not written in the loop")) };
    let n = &code[kn];
    if !(n.name == "S_NOR_B32" || (n.name == "S_NOR_B64" && w64)) || n.bits(22, 16) != sy {
        return Err(e(kn, &format!("the EXEC gate's mask is made by {} (s_nor of the failing tests measured)", n.name)));
    }
    let mut tests = Vec::new();
    for o in [n.src(7, 0), n.src(15, 8)] {
        let Some(sg) = sgpr_of(o) else { return Err(e(kn, "the gate's NOR reads a non-register")) };
        or_leaves(code, head, kn, sg, 1, &mut tests).map_err(Some)?;
    }
    let mut r = None;
    for k in d + 1..=loop_end {
        if writes(&code[k]).is_none_or(|w| w.contains(&m)) {
            break;
        }
        if let Some((dst, Operand::Vgpr(a), Operand::Vgpr(mm), mk)) = cndmask(&code[k]) {
            if sgpr_of(mk) == Some(m) && a as u32 == dst && dst != mm as u32 {
                let Some(km) = wr(k, mm as u32, "V_MIN_F32").filter(|&j| code[j].format == Format::Vop2) else { return Err(e(k, "a register the lambda keeps is not a minimum")) };
                let ops = [code[km].src(8, 0), Operand::Vgpr(code[km].bits(16, 9) as u8)];
                if !(ops.contains(&Operand::Vgpr(dst as u8)) && ops.contains(&Operand::Vgpr(cand))) {
                    return Err(e(km, "the lambda's minimum is not min(R, t)"));
                }
                if r.replace((dst, k)).is_some() {
                    return Err(e(k, "two registers kept by the lambda"));
                }
            }
        }
    }
    let Some((r, kr)) = r else { return Err(e(d, "no minimum kept by the lambda")) };
    if let Some(k) = (head..=loop_end).find(|&k| k != kr && writes(&code[k]).is_none_or(|w| w.contains(&(V + r)))) {
        return Err(e(k, &format!("the lambda's minimum v{r} is written again by {}", code[k].name)));
    }
    Ok(Front { tests, r, allow: vec![kb] })
}

fn same(a: Operand, b: Operand) -> bool {
    a == b
}

pub fn plan(code: &[Instr], raw: &[u8], wave32: bool) -> Vec<Result<Walk, String>> {
    with_precise(|| plan_inner(code, raw, wave32))
}

pub(super) fn precise() -> bool {
    PRECISE.with(|p| p.get())
}

pub(super) fn w32() -> bool {
    W32.with(|w| w.get())
}

pub(super) fn with_precise<T>(f: impl FnOnce() -> T) -> T {
    let old = PRECISE.with(|p| p.replace(true));
    let r = f();
    PRECISE.with(|p| p.set(old));
    r
}

fn plan_inner(code: &[Instr], raw: &[u8], wave32: bool) -> Vec<Result<Walk, String>> {
    W32.with(|w| w.set(wave32));
    let regions = h58::regions(code, raw);
    let mut lo = 0;
    let mut out = Vec::new();
    for r in regions {
        let w = match r {
            Ok(g) => {
                let e = g.exit;
                let w = walk(code, g, lo, wave32);
                lo = e;
                w
            }
            Err(e) => Err(e),
        };
        out.push(w);
    }
    out
}

fn walk(code: &[Instr], g: Region, lo: usize, wave32: bool) -> Result<Walk, String> {
    if g.shape != Shape::ShortStack {
        return Err("rt walk (Hybrid): native RayQuery emission written for ShortStack walks only (H59)".into());
    }
    let (head, exit) = (g.head, g.exit);
    let at = code[g.anchors[0]].at;
    let ix = &code[g.anchors[0]];
    let mut pb = head;
    while pb > 0 && code[pb - 1].name == "S_NOP" {
        pb -= 1;
    }
    let emit_at = if pb > 0 && code[pb - 1].name == "S_BRANCH" && branch_target(code, &code[pb - 1]).is_some_and(|t| t > head && t < exit) { pb - 1 } else { head };
    let targets: HashSet<usize> = code.iter().filter(|c| is_branch(c.name)).filter_map(|c| branch_target(code, c)).collect();
    let mut seg = emit_at;
    while seg > lo && !is_branch(code[seg - 1].name) && !targets.contains(&seg) {
        seg -= 1;
    }
    let lp = head..exit;
    let addr = super::h45::mimg_addr(ix);
    let t_reg = addr[2];
    let init = |r: u32, upto: usize| -> Result<(usize, Operand), String> {
        if r == t_reg && upto == emit_at && last_writer(code, seg, emit_at, V + r).is_none() {
            return Ok((emit_at, Operand::Vgpr(r as u8)));
        }
        if upto == exit && last_writer(code, seg, emit_at, V + r).is_none_or(|d| code[d].name != "V_MOV_B32") {
            let copy = last_writer(code, 0, emit_at, V + r).and_then(|d| {
                let i = &code[d];
                let x = match (i.name, i.format) {
                    ("V_MOV_B32", Format::Vop1) if vdst(i) == Some(r) => i.src(8, 0),
                    ("V_LSHRREV_B64", Format::Vop3a) if i.src(40, 32) == Operand::Int(0) && i.bits(15, 8) == 0 && i.bits(63, 59) == 0 && (i.bits(7, 0) == r || i.bits(7, 0) + 1 == r) => match i.src(49, 41) {
                        Operand::Vgpr(x0) => Operand::Vgpr(x0 + (r - i.bits(7, 0)) as u8),
                        _ => return None,
                    },
                    _ => return None,
                };
                Some((d, x))
            });
            if let Some((d, x)) = copy {
                let entered = code.iter().enumerate().any(|(b, c)| is_branch(c.name) && branch_target(code, c).is_some_and(|t| t > d && t <= emit_at) && !(b > d && b < emit_at) && !(emit_at..exit).contains(&b));
                let xw = op_reg(x).is_some_and(|xr| (d + 1..exit).any(|j| writes(&code[j]).is_none_or(|w| w.contains(&xr))));
                if !entered && !xw && !matches!(x, Operand::Literal(_)) {
                    return Ok((d, x));
                }
            }
        }
        let Some(d) = last_writer(code, seg, emit_at, V + r) else { return Err(format!("+{at:#x}: intersect operand v{r} is not set in the straight code before the walk")) };
        let i = &code[d];
        if r == t_reg && upto == emit_at && vdst(i) == Some(r) && (d + 1..emit_at).all(|j| writes(&code[j]).is_some_and(|w| !w.contains(&(V + r)))) && i.name != "V_MOV_B32" {
            return Ok((d, Operand::Vgpr(r as u8)));
        }
        if i.name != "V_MOV_B32" || vdst(i) != Some(r) || i.format != Format::Vop1 {
            return Err(format!("+{at:#x}: intersect operand v{r} is set by {} at +{:#x}, not a copy", i.name, i.at));
        }
        let x = i.src(8, 0);
        if let Some(xr) = op_reg(x) {
            if let Some(w) = (d + 1..upto).find(|&j| writes(&code[j]).is_none_or(|w| w.contains(&xr))) {
                return Err(format!("+{at:#x}: the source of intersect operand v{r} (+{:#x}) is written again at +{:#x} ({}) before it is read", i.at, code[w].at, code[w].name));
            }
        }
        Ok((d, x))
    };
    let (_, tmax) = init(t_reg, emit_at)?;
    let mut world = [Operand::Int(0); 6];
    for (n, w) in world.iter_mut().enumerate() {
        let r = addr[3 + n];
        let (_, x) = init(r, exit)?;
        let restores = lp.clone().filter(|&k| cndmask(&code[k]).is_some_and(|(d, a, b, _)| d == r && ((a == Operand::Vgpr(r as u8) && same(b, x)) || (b == Operand::Vgpr(r as u8) && same(a, x))))).count();
        if restores == 0 {
            return Err(format!("+{at:#x}: intersect operand v{r} is never restored to its initial value in the loop (no world-ray v_cndmask)"));
        }
        *w = x;
    }
    let tw: Vec<usize> = lp.clone().filter(|&k| writes(&code[k]).is_none_or(|w| w.contains(&(V + t_reg)))).collect();
    let lam = if tw.len() == 2 {
        match super::h116::lambda(code, head, exit, t_reg, wave32) {
            Ok(l) => Some(l),
            Err(Some(why)) => return Err(why),
            Err(None) => None,
        }
    } else {
        None
    };
    if g.foreign > 0 && lam.is_none() {
        return Err(format!("+{at:#x}: any-hit code inside the walk ({} texture / buffer reads in its loop, ShortStack) not of the lambda shape h116 writes (T written {} times in the loop)", g.foreign, tw.len()));
    }
    let c = if lam.is_some() { tw[0] } else {
        let [c] = tw[..] else { return Err(format!("+{at:#x}: the T register v{t_reg} is written {} times in the loop (1, the commit, measured)", tw.len())) };
        c
    };
    let Some((_, cand, keep, m)) = cndmask(&code[c]) else { return Err(format!("+{at:#x}: the T register is written by {} (a v_cndmask commit measured)", code[c].name)) };
    let (cand, keep) = if lam.is_some() { (keep, cand) } else { (cand, keep) };
    if keep != Operand::Vgpr(t_reg as u8) {
        return Err(format!("+{:#x}: the T commit keeps another register", code[c].at));
    }
    let Operand::Vgpr(cand) = cand else { return Err(format!("+{:#x}: the candidate T is not a VGPR", code[c].at)) };
    let Some(m) = sgpr_of(m) else { return Err(format!("+{:#x}: the commit mask is not an SGPR", code[c].at)) };
    let mut leaves = Vec::new();
    let mut front: Option<Front> = None;
    if let Some(l) = &lam {
        leaves = l.tests.clone();
    } else if let Err(e) = or_leaves(code, head, c, m, 0, &mut leaves) {
        match front_lambda(code, head, c, m, cand) {
            Ok(f) => {
                leaves = f.tests.clone();
                front = Some(f);
            }
            Err(Some(why)) => return Err(format!("{e}; as the front-face any-hit lambda: {why}")),
            Err(None) => return Err(e),
        }
    }
    let (mut ge, mut tmin, mut face) = (0, None, 0);
    for &l in &leaves {
        let (name, _, a, b) = compare(&code[l]).unwrap();
        match name {
            "V_CMP_GE_F32" if a == Operand::Vgpr(cand) && b == Operand::Vgpr(t_reg as u8) => ge += 1,
            "V_CMP_GT_F32" if b == Operand::Vgpr(cand) && tmin.is_none() => tmin = Some(a),
            "V_CMP_LT_F32" if a == Operand::Vgpr(cand) && tmin.is_none() => tmin = Some(b),
            "V_CMP_GT_I32" if a == Operand::Int(0) => face += 1,
            n => return Err(format!("+{:#x}: the commit mask holds {n} (only the T, TMin and face tests measured: any-hit or other decision)", code[l].at)),
        }
    }
    let Some(tmin) = tmin else { return Err(format!("+{at:#x}: no TMin test in the commit mask")) };
    if ge != 1 || face > 1 {
        return Err(format!("+{at:#x}: {ge} T tests and {face} face tests in the commit mask (1 and at most 1 measured)"));
    }
    if let Some(r) = op_reg(tmin) {
        if writes_in(code, emit_at, exit, r) {
            return Err(format!("+{at:#x}: the TMin operand is written in the walk"));
        }
    }
    let mut committed = vec![t_reg];
    let from = if lam.is_some() { exit } else { last_writer(code, head, c, m).map_or(c, |d| d + 1) };
    if let Some(l) = &lam {
        committed.extend(l.committed.iter().map(|x| x.0).filter(|&d| d != t_reg));
    }
    for k in from..exit {
        if k == c {
            continue;
        }
        let i = &code[k];
        if writes(i).is_none_or(|w| w.contains(&m)) {
            break;
        }
        if let Some((d, _, b, mm)) = cndmask(i) {
            if sgpr_of(mm) == Some(m) && b == Operand::Vgpr(d as u8) {
                committed.push(d);
            }
        }
    }
    let block_end = (c..exit).find(|&k| is_branch(code[k].name) || writes(&code[k]).is_none_or(|w| w.contains(&126))).unwrap_or(exit);
    let block_start = (head..c).rev().find(|&k| is_branch(code[k].name) || writes(&code[k]).is_none_or(|w| w.contains(&126))).map_or(head, |k| k + 1);
    let bitcmp: Vec<usize> = lp.clone().filter(|&k| code[k].name == "S_BITCMP1_B32" && code[k].src(15, 8) == Operand::Int(2)).collect();
    let flags = if let [b] = bitcmp[..] {
        let Some(r) = sgpr_of(code[b].src(7, 0)) else { return Err(format!("+{:#x}: the flag test reads a non-register", code[b].at)) };
        if writes_in(code, emit_at, exit, r) {
            return Err(format!("+{:#x}: the flag register s{r} is written in the walk", code[b].at));
        }
        Flags::Reg(r)
    } else if !bitcmp.is_empty() {
        return Err(format!("+{at:#x}: {} run-time ACCEPT_FIRST_HIT tests (1 measured)", bitcmp.len()));
    } else {
        let first = lam.is_none() && (block_start..block_end).any(|k| cndmask(&code[k]).is_some_and(|(_, a, b, mm)| a == Operand::Int(0) && b == Operand::Int(3) && sgpr_of(mm) == Some(m)));
        let allow: &[usize] = match (&front, &lam) {
            (Some(f), _) => &f.allow[..],
            (_, Some(l)) => &l.allow[..],
            _ => &[][..],
        };
        let force = const_flags(code, head, exit, at, allow)?;
        Flags::Const(if first { 4 } else { 0 } | force)
    };
    let mask = instance_mask(code, head, exit, at)?;
    let (first, later, later_at) = live_after(code, exit, g.start, wave32);
    let mut getters = Vec::new();
    let mut after_skip = BTreeSet::new();
    let mut exempt: HashSet<(u32, usize)> = HashSet::new();
    for &(r, k) in &first {
        if r >= V && r < SCC && committed.contains(&(r - V)) && r != V + t_reg {
            if let Some((load, x, what, chain, reads_of)) = getter(code, exit, k, r - V, &g.tlas, &BTreeSet::new(), wave32)? {
                getters.push((load, x, what));
                after_skip.extend(chain);
                exempt.extend(reads_of);
            }
        }
    }
    let gone: HashSet<usize> = after_skip.iter().copied().chain(getters.iter().map(|g: &(usize, u32, &str)| g.0)).collect();
    let by_getter = |r: u32, k: usize| getters.iter().any(|g: &(usize, u32, &str)| r == V + g.1 && k > g.0 && (g.0 + 1..k).all(|q| !is_branch(code[q].name) && writes(&code[q]).is_some_and(|w| !w.contains(&126))));
    let first: Vec<(u32, usize)> = first.into_iter().filter(|x| !exempt.contains(x) && !gone.contains(&x.1) && !by_getter(x.0, x.1)).collect();
    let mut inputs: Vec<u32> = world.iter().chain([&tmax, &tmin]).filter_map(|o| op_reg(*o)).collect();
    if let Mask::Shifted(o) | Mask::Low8(o) = mask {
        inputs.extend(op_reg(o));
    }
    if let Flags::Reg(r) = flags {
        inputs.push(r);
    }
    if let Some(f) = &front {
        inputs.push(V + f.r);
    }
    if let Some(l) = &lam {
        inputs.extend(l.inputs.iter().copied());
    }
    let live: HashSet<u32> = first.iter().map(|x| x.0).chain(later.iter().copied()).collect();
    let mut walk_set: BTreeSet<usize> = (emit_at..exit).filter(|&k| !lam.as_ref().is_some_and(|l| l.runs(k))).collect();
    for j in (seg..emit_at).rev() {
        let i = &code[j];
        let stack_init = i.name == "DS_WRITE_B32";
        let Some(w) = writes(i) else { continue };
        if w.is_empty() && !stack_init {
            continue;
        }
        if !stack_init && !matches!(i.format, Format::Sop1 | Format::Sop2 | Format::Sopk | Format::Sopc | Format::Vop1 | Format::Vop2 | Format::Vop3a | Format::Vop3b | Format::Vopc | Format::Global | Format::Smem) {
            continue;
        }
        if i.format == Format::Global && !i.name.starts_with("GLOBAL_LOAD") {
            continue;
        }
        let ok = w.iter().all(|&r| {
            if inputs.contains(&r) || (live.contains(&r) && !committed.contains(&r.wrapping_sub(V))) {
                return false;
            }
            for k in j + 1..emit_at {
                if reads(&code[k], wave32).contains(&r) && !walk_set.contains(&k) {
                    return false;
                }
                if kills(&code[k], wave32).contains(&r) && walk_set.contains(&k) == walk_set.contains(&k) && r < V {
                    break;
                }
            }
            true
        });
        if ok {
            walk_set.insert(j);
        }
    }
    let mut wrote: HashSet<u32> = HashSet::new();
    for &k in &walk_set {
        match writes(&code[k]) {
            Some(w) => wrote.extend(w),
            None => return Err(format!("+{:#x}: {} in the walk may write any register", code[k].at, code[k].name)),
        }
    }
    if let Some(l) = &lam {
        for r in &l.kept {
            wrote.remove(r);
        }
    }
    let cregs: Vec<u32> = committed.iter().filter(|&&x| x != t_reg).map(|&x| V + x).collect();
    let creads = committed_reads(code, exit, &walk_set, &cregs, wave32);
    let mut status_regs = Vec::new();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    for &(r, k) in &first {
        if !wrote.contains(&r) || !seen.insert(r) {
            continue;
        }
        if r == V + t_reg || front.as_ref().is_some_and(|f| r == V + f.r) {
            continue;
        }
        let later_ok = |r: u32| !creads.contains_key(&r);
        if r >= V && r < SCC && committed.contains(&(r - V)) && later_ok(r) {
            let uses: Vec<usize> = first.iter().filter(|x| x.0 == r).map(|x| x.1).collect();
            if uses.iter().all(|&u| status_use(&code[u], r - V)) {
                status_regs.push(r - V);
                continue;
            }
            let u = uses.iter().find(|&&u| !status_use(&code[u], r - V)).unwrap();
            return Err(format!("+{:#x}: committed register v{} is read after the walk by {} at +{:#x}: a committed getter, not written yet", at, r - V, code[*u].name, code[*u].at));
        }
        let name = if r >= V && r < SCC { format!("v{}", r - V) } else if r == SCC { "scc".into() } else if r >= 126 { "exec".into() } else { format!("s{r}") };
        let other = match creads.get(&r) {
            Some(Ok(x)) => format!("; it may reach +{:#x} ({})", code[*x].at, code[*x].name),
            Some(Err(why)) => format!("; {why}"),
            None => String::new(),
        };
        return Err(format!("+{at:#x}: {name}, written by the walk, is read after it at +{:#x} ({}): not a value written here{other}", code[k].at, code[k].name));
    }
    for &(r, k) in &later_at {
        if walk_set.contains(&k) || !wrote.contains(&r) || r == V + t_reg || front.as_ref().is_some_and(|f| r == V + f.r) {
            continue;
        }
        if r >= V && r < SCC && status_regs.contains(&(r - V)) {
            continue;
        }
        return Err(format!("+{at:#x}: register {r} written by the walk is read after the walk's straight-line exit (+{:#x} {})", code[k].at, code[k].name));
    }
    let _ = &later;
    if later.contains(&(V + t_reg)) && false {
        unreachable!();
    }
    if let Some(k) = (0..code.len()).find(|&k| code[k].format == Format::Ds && !walk_set.contains(&k) && !(head..exit).contains(&k)) {
        if !(seg..emit_at).contains(&k) || code[k].name != "DS_WRITE_B32" {
            return Err(format!("+{:#x}: {} outside the walk: the left-out stack's LDS words would differ", code[k].at, code[k].name));
        }
        return Err(format!("+{:#x}: the stack init is not left out (it would be the only LDS write)", code[k].at));
    }
    let skip = skip_of(&walk_set, emit_at);
    Ok(Walk { tlas: g.tlas, emit_at, exit, skip, origin: [world[0], world[1], world[2]], dir: [world[3], world[4], world[5]], tmin, tmax, mask, flags, t_reg, status_regs, getters, after_skip, front_min: front.map(|f| f.r), lambda: lam, region: g })
}

fn skip_of(walk_set: &BTreeSet<usize>, emit_at: usize) -> BTreeSet<usize> {
    walk_set.iter().copied().filter(|&k| k < emit_at).collect()
}

#[allow(clippy::type_complexity)]
fn getter(code: &[Instr], exit: usize, k1: usize, vi: u32, tlas: &Tlas, skip: &BTreeSet<usize>, wave32: bool) -> Result<Option<(usize, u32, &'static str, Vec<usize>, Vec<(u32, usize)>)>, String> {
    let Tlas::Root { sgpr: troot } = *tlas else { return Ok(None) };
    let targets: HashSet<usize> = code.iter().filter(|c| is_branch(c.name)).filter_map(|c| branch_target(code, c)).collect();
    let mut end = exit;
    while end < code.len() && !(end > exit && targets.contains(&end)) && !is_branch(code[end].name) && code[end].name != "S_ENDPGM" {
        end += 1;
    }
    let i1 = &code[k1];
    if !(i1.name == "V_LSHRREV_B32" && i1.format == Format::Vop2 && i1.src(8, 0) == Operand::Int(3) && i1.bits(16, 9) == vi) {
        return Ok(None);
    }
    let a = vdst(i1).unwrap();
    let find = |from: usize, f: &dyn Fn(&Instr) -> bool| (from..end).find(|&k| f(&code[k]));
    let Some(k2) = find(k1 + 1, &|i| i.name == "V_LSHLREV_B64" && i.format == Format::Vop3a && i.bits(7, 0) == a && i.src(40, 32) == Operand::Int(6) && i.src(49, 41) == Operand::Vgpr(a as u8)) else { return Ok(None) };
    let Some(km) = (k1 + 1..k2).rev().find(|&k| writes(&code[k]).is_none_or(|w| w.contains(&(V + a + 1)))) else { return Ok(None) };
    if !(code[km].name == "V_MOV_B32" && code[km].format == Format::Vop1 && vdst(&code[km]) == Some(a + 1) && code[km].src(8, 0) == Operand::Int(0)) {
        return Ok(None);
    }
    let Some(k3) = find(k2 + 1, &|i| i.name == "V_ADD_CO_U32" && i.format == Format::Vop3b && i.src(49, 41) == Operand::Vgpr(a as u8) && i.bits(14, 8) == 106) else { return Ok(None) };
    let Operand::Sgpr(sb) = code[k3].src(40, 32) else { return Ok(None) };
    let sb = sb as u32;
    let lo = code[k3].bits(7, 0);
    let Some(k4) = find(k3 + 1, &|i| i.name == "V_ADD_CO_CI_U32" && i.format == Format::Vop2) else { return Ok(None) };
    if !(vdst(&code[k4]) == Some(lo + 1) && code[k4].src(8, 0) == Operand::Sgpr(sb as u8 + 1) && code[k4].bits(16, 9) == a + 1) || (k3 + 1..k4).any(|k| writes(&code[k]).is_none_or(|w| w.contains(&106))) {
        return Ok(None);
    }
    let Some(k5) = find(k4 + 1, &|i| i.name == "GLOBAL_LOAD_DWORD" && i.bits(39, 32) == lo && i.bits(54, 48) == 125) else { return Ok(None) };
    let off = ((code[k5].bits(11, 0) << 20) as i32) >> 20;
    let x = code[k5].bits(63, 56);
    for (from, to, r) in [(k1, k2, V + a), (k2, k3, V + a), (k2, k4, V + a + 1), (k3, k5, V + lo), (k4, k5, V + lo + 1)] {
        if (from + 1..to).any(|k| k != km && writes(&code[k]).is_none_or(|w| w.contains(&r))) {
            return Ok(None);
        }
    }
    let Some(kc) = (exit..k3).rev().find(|&k| writes(&code[k]).is_none_or(|w| w.contains(&sb))) else { return Ok(None) };
    let oc = &code[kc];
    let c = match (oc.name, oc.src(7, 0), oc.src(15, 8)) {
        ("S_OR_B32", Operand::Sgpr(s0), Operand::Literal(c)) if s0 as u32 == sb && oc.bits(22, 16) == sb => c,
        ("S_OR_B32", Operand::Sgpr(s0), Operand::Int(c)) if c >= 0 && s0 as u32 == sb && oc.bits(22, 16) == sb => c as u32,
        _ => return Ok(None),
    };
    if writes_in(code, exit, k4, sb + 1) || writes_in(code, kc + 1, k3, sb) {
        return Ok(None);
    }
    let def = |r: u32, before: usize| last_writer(code, 0, before, r);
    let Some(m1) = def(sb, exit) else { return Ok(None) };
    if !(code[m1].name == "S_MOV_B64" && code[m1].bits(22, 16) == sb && def(sb + 1, exit) == Some(m1)) {
        return Ok(None);
    }
    let Some(sx) = sgpr_of(code[m1].src(7, 0)) else { return Ok(None) };
    let Some(m2) = def(sx, m1) else { return Ok(None) };
    if !(code[m2].name == "S_AND_B64" && code[m2].bits(22, 16) == sx && code[m2].src(7, 0) == Operand::Sgpr(sx as u8) && def(sx + 1, m1) == Some(m2)) {
        return Ok(None);
    }
    let Some(sm) = sgpr_of(code[m2].src(15, 8)) else { return Ok(None) };
    let Some(m3) = def(sm, m2) else { return Ok(None) };
    if !(code[m3].name == "S_BFM_B64" && code[m3].src(7, 0) == Operand::Int(32) && code[m3].src(15, 8) == Operand::Int(8) && def(sm + 1, m2) == Some(m3)) {
        return Ok(None);
    }
    let Some(m4) = def(sx, m2) else { return Ok(None) };
    if !(code[m4].name == "S_MOV_B64" && code[m4].bits(22, 16) == sx && code[m4].src(7, 0) == Operand::Sgpr(troot as u8) && def(sx + 1, m2) == Some(m4) && last_writer(code, 0, m4, troot).is_none() && last_writer(code, 0, m4, troot + 1).is_none()) {
        return Ok(None);
    }
    if c >= 256 {
        return Ok(None);
    }
    let what = match c as i32 + off {
        112 => "CommittedInstanceIndex()",
        f => return Err(format!("+{:#x}: a committed getter at instance node +{f}: not written yet (InstanceIndex +112 only)", code[k5].at)),
    };
    let chain = vec![kc, k1, km, k2, k3, k4];
    let mut tail_reads: HashSet<u32> = HashSet::new();
    for c in &code[end.min(code.len())..] {
        tail_reads.extend(reads(c, wave32));
    }
    for r in [V + a, V + a + 1, V + lo, V + lo + 1, 106, sb] {
        let mut killed = false;
        for k in k5 + 1..end {
            if reads(&code[k], wave32).contains(&r) && !killed {
                return Err(format!("+{:#x}: the getter's register {r} is read again at +{:#x}", code[k5].at, code[k].at));
            }
            if kills(&code[k], wave32).contains(&r) && (r < V || (k5 + 1..k).all(|q| writes(&code[q]).is_some_and(|w| !w.contains(&126)))) {
                killed = true;
            }
        }
        if !killed && tail_reads.contains(&r) {
            return Err(format!("+{:#x}: the getter's register {r} is read after the straight code", code[k5].at));
        }
    }
    let reads_of = vec![(V + vi, k1), (sb, kc), (sb + 1, k4), (106, k4), (107, k4)];
    Ok(Some((k5, x, what, chain, reads_of)))
}

fn status_use(i: &Instr, r: u32) -> bool {
    let cmpx = (i.format == Format::Vopc && i.name.starts_with("V_CMPX_") && !matches!(i.bits(8, 0), 233 | 234 | 249 | 250)).then(|| (i.name.replacen("V_CMPX_", "V_CMP_", 1), 106, i.src(8, 0), Operand::Vgpr(i.bits(16, 9) as u8)));
    let Some((n, _, a, b)) = compare(i).map(|(n, d, a, b)| (n.to_string(), d, a, b)).or(cmpx) else { return false };
    let n = n.as_str();
    b == Operand::Vgpr(r as u8) && ((n == "V_CMP_EQ_I32" || n == "V_CMP_NE_I32" || n == "V_CMP_EQ_U32" || n == "V_CMP_NE_U32") && a == Operand::Int(0) || n == "V_CMP_CLASS_F32" && a == Operand::Literal(0xff80_0000))
}

fn const_flags(code: &[Instr], head: usize, exit: usize, at: usize, allow: &[usize]) -> Result<u32, String> {
    let mut state = None;
    let mut force = 0;
    for k in head..exit {
        let i = &code[k];
        if i.name == "V_BFI_B32" && i.src(40, 32) == Operand::Int(60) && matches!(i.src(49, 41), Operand::Int(32) | Operand::Literal(32)) && i.src(58, 50) == Operand::Vgpr(i.bits(7, 0) as u8) {
            if state.replace((k, vdst(i).unwrap_or(i.bits(7, 0)))).is_some() {
                return Err(format!("+{at:#x}: constant ray flags: two instance updates"));
            }
            force = 2;
            continue;
        }
        if i.name == "V_BFI_B32" && i.src(40, 32) == Operand::Int(60) {
            let Operand::Vgpr(a) = i.src(49, 41) else { continue };
            let Some(d) = last_writer(code, head, k, V + a as u32) else { continue };
            let l = &code[d];
            if l.name == "V_LSHLREV_B32" && vdst(l) == Some(a as u32) && l.src(8, 0) == Operand::Int(2) && l.format == Format::Vop2 && l.bits(16, 9) == a as u32 {
                if let Some(d2) = last_writer(code, head, d, V + a as u32) {
                    let n = &code[d2];
                    if n.name == "V_AND_OR_B32" && n.format == Format::Vop3a && vdst(n) == Some(a as u32) && n.src(40, 32) == Operand::Int(12) {
                        if let (Operand::Vgpr(f), Operand::Vgpr(cv)) = (n.src(49, 41), n.src(58, 50)) {
                            let shr24 = last_writer(code, head, d2, V + f as u32).is_some_and(|q| code[q].name == "V_LSHRREV_B32" && code[q].format == Format::Vop2 && vdst(&code[q]) == Some(f as u32) && code[q].src(8, 0) == Operand::Int(24));
                            if let (true, Some(cull)) = (shr24, face_cull(code, head, d2, cv as u32, f as u32)) {
                                if state.replace((k, vdst(i).unwrap())).is_some() {
                                    return Err(format!("+{at:#x}: constant ray flags: two instance updates"));
                                }
                                force |= cull;
                                continue;
                            }
                        }
                    }
                    if n.name == "V_AND_B32" && n.format == Format::Vop2 && vdst(n) == Some(a as u32) && n.src(8, 0) == Operand::Int(12) {
                        let f = n.bits(16, 9);
                        if let Some(d3) = last_writer(code, head, d2, V + f) {
                            let s = &code[d3];
                            if s.name == "V_LSHRREV_B32" && s.format == Format::Vop2 && vdst(s) == Some(f) && s.src(8, 0) == Operand::Int(24) {
                                state = Some((k, vdst(i).unwrap()));
                            }
                        }
                    }
                }
            }
        }
    }
    let Some((_, st)) = state else { return Err(format!("+{at:#x}: constant ray flags: the instance update is not `(flags & 0xC) << 2` (or the constant 32 of FORCE_NON_OPAQUE) into bits 2..5 (FORCE_OPAQUE or face-cull flags, or a shape not measured)")) };
    let mut todo = vec![(st, state.unwrap().0)];
    let mut done = BTreeSet::new();
    while let Some((r, def)) = todo.pop() {
        if !done.insert((r, def)) || done.len() > 32 {
            if done.len() > 32 {
                return Err(format!("+{at:#x}: the ray state is copied more often than followed"));
            }
            continue;
        }
        let mut epoch = true;
        let order: Vec<usize> = (def + 1..exit).chain(head..=def).collect();
        for k in order {
            let i = &code[k];
            if super::h116::reads_exact(i, true).contains(&(V + r)) {
                let src = |hi, lo| i.src(hi, lo) == Operand::Vgpr(r as u8);
                let ok = match i.name {
                    _ if allow.contains(&k) => true,
                    "V_BFE_I32" | "V_BFE_U32" => src(40, 32) && matches!((i.src(49, 41), i.src(58, 50)), (Operand::Int(o), Operand::Int(w)) if o + w <= 4 || o >= 6),
                    "V_BFI_B32" if !src(40, 32) && !src(49, 41) && src(58, 50) => {
                        todo.push((vdst(i).unwrap(), k));
                        true
                    }
                    "V_LSHRREV_B32" => matches!(i.src(8, 0), Operand::Int(s) if s >= 7) || (i.format == Format::Vop3a && matches!(i.src(40, 32), Operand::Int(s) if s >= 7)),
                    "V_MOV_B32" | "V_CNDMASK_B32" => {
                        if let Some(d) = vdst(i) {
                            todo.push((d, k));
                        }
                        true
                    }
                    _ => false,
                };
                if !ok {
                    return Err(format!("+{:#x}: the ray state v{r} is read by {} (IsOpaque's bits 4..5 may be read: CULL_OPAQUE / CULL_NON_OPAQUE flags or a shape not measured)", i.at, i.name));
                }
            }
            if epoch && kills(i, true).contains(&(V + r)) {
                break;
            }
            if (is_branch(i.name) && i.name != "S_CBRANCH_EXECZ") || writes(i).is_none_or(|w| w.contains(&126)) {
                epoch = false;
            }
        }
    }
    Ok(force)
}

fn face_cull(code: &[Instr], head: usize, before: usize, c: u32, f: u32) -> Option<u32> {
    let wr = |k: usize, v: u32| last_writer(code, head, k, V + v).filter(|&j| vdst(&code[j]) == Some(v));
    let vop2 = |j: usize, name: &str, s0: Operand| code[j].name == name && code[j].format == Format::Vop2 && code[j].src(8, 0) == s0;
    let src1 = |j: usize| code[j].bits(16, 9);
    let kc = wr(before, c).filter(|&j| vop2(j, "V_AND_B32", Operand::Int(3)))?;
    let mut x = src1(kc);
    let mut cull = 0x10;
    let mut k = kc;
    if let Some(kn) = wr(k, x).filter(|&j| vop2(j, "V_SUB_NC_U32", Operand::Int(0))) {
        cull = 0x20;
        x = src1(kn);
        k = kn;
    }
    let sext = |k: usize, v: u32| -> Option<usize> {
        let ka = wr(k, v).filter(|&j| vop2(j, "V_ASHRREV_I32", Operand::Int(8)) && src1(j) == v)?;
        wr(ka, v).filter(|&j| vop2(j, "V_LSHLREV_B32", Operand::Int(8)) && src1(j) == v)
    };
    let ks = sext(k, x)?;
    let km = wr(ks, x).filter(|&j| code[j].name == "V_MUL_LO_U32" && code[j].format == Format::Vop3a)?;
    let (Operand::Vgpr(p), Operand::Vgpr(q)) = (code[km].src(40, 32), code[km].src(49, 41)) else { return None };
    let (kp, kq) = (sext(km, p as u32)?, sext(km, q as u32)?);
    let is_f = |k: usize, v: u32| -> Option<usize> {
        let kb = wr(k, v).filter(|&j| code[j].name == "V_BFE_I32" && code[j].format == Format::Vop3a && code[j].src(49, 41) == Operand::Int(0) && code[j].src(58, 50) == Operand::Int(2))?;
        let Operand::Vgpr(xv) = code[kb].src(40, 32) else { return None };
        wr(kb, xv as u32).filter(|&j| vop2(j, "V_XOR_B32", Operand::Int(1)) && src1(j) == f)?;
        Some(kb)
    };
    let ok = |a: (usize, u32), b: (usize, u32)| -> bool {
        let Some(fl) = wr(a.0, a.1).filter(|&j| code[j].name == "V_LSHLREV_B32") else { return false };
        let Some(kb) = is_f(fl, a.1) else { return false };
        let Some(cl) = wr(b.0, b.1).filter(|&j| code[j].name == "V_LSHLREV_B32") else { return false };
        wr(cl, b.1).is_some_and(|j| vop2(j, "V_AND_B32", Operand::Int(1)) && src1(j) == a.1 && wr(j, a.1) == Some(kb))
    };
    (ok((kp + 1, p as u32), (kq + 1, q as u32)) || ok((kq + 1, q as u32), (kp + 1, p as u32))).then_some(cull)
}

fn instance_mask(code: &[Instr], head: usize, exit: usize, at: usize) -> Result<Mask, String> {
    let mut found = Vec::new();
    for k in head..exit {
        let i = &code[k];
        if i.name != "GLOBAL_LOAD_DWORDX4" {
            continue;
        }
        let a = i.bits(39, 32);
        let Some(d) = last_writer(code, head, k, V + a) else { continue };
        let o = &code[d];
        if !(o.name == "V_OR_B32" && o.src(8, 0) == Operand::Int(48) && vdst(o) == Some(a)) {
            continue;
        }
        let x = i.bits(63, 56);
        for j in k + 1..exit {
            let u = &code[j];
            if writes(u).is_none_or(|w| w.contains(&(V + x))) {
                break;
            }
            if let Some((n, _, a0, b0)) = compare(u) {
                if n == "V_CMP_LT_U32" && a0 == Operand::Literal(0xffffff) && b0 == Operand::Vgpr(x as u8) {
                    found.push(Mask::Const(0xff));
                }
            }
            if u.name == "V_AND_B32" && u.format == Format::Vop2 && u.bits(16, 9) == x || u.name == "V_AND_B32" && u.format == Format::Vop2 && u.src(8, 0) == Operand::Vgpr(x as u8) {
                let other = if u.bits(16, 9) == x { u.src(8, 0) } else { Operand::Vgpr(u.bits(16, 9) as u8) };
                match other {
                    Operand::Literal(l) if l & 0xffffff == 0 => found.push(Mask::Const(l >> 24)),
                    Operand::Vgpr(r) if !writes_in(code, head, exit, V + r as u32) => found.push(Mask::Shifted(other)),
                    Operand::Vgpr(r) => {
                        if let Some(d) = last_writer(code, head, j, V + r as u32) {
                            let l = &code[d];
                            let same_epoch = (d + 1..j).all(|q| !is_branch(code[q].name) && writes(&code[q]).is_some_and(|w| !w.contains(&126)));
                            if l.name == "V_LSHLREV_B32" && l.format == Format::Vop2 && vdst(l) == Some(r as u32) && l.src(8, 0) == Operand::Int(24) && same_epoch {
                                let m = l.bits(16, 9);
                                if !writes_in(code, head, exit, V + m) {
                                    found.push(Mask::Low8(Operand::Vgpr(m as u8)));
                                }
                            }
                        }
                    }
                    Operand::Sgpr(r) if !writes_in(code, head, exit, r as u32) => found.push(Mask::Shifted(other)),
                    _ => {}
                }
            }
        }
    }
    found.dedup();
    match found[..] {
        [m] => Ok(m),
        [] => Err(format!("+{at:#x}: no instance-mask test of a form measured (0xffffff compare, AND with mask << 24)")),
        _ => Err(format!("+{at:#x}: {} instance-mask tests ({found:?})", found.len())),
    }
}

#[derive(Clone, Default)]
pub(super) struct H59 {
    planned: bool,
    walks: Vec<Walk>,
    errors: Vec<String>,
    initial: Vec<super::S>,
    active: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BaseSrc {
    Start(u32),
    Const(u32),
}

fn base_origin(code: &[Instr], mut before: usize, mut r: u32) -> Result<BaseSrc, String> {
    for _ in 0..16 {
        let Some(d) = last_writer(code, 0, before, r) else { return Ok(BaseSrc::Start(r)) };
        let w = &code[d];
        if w.name != "S_MOV_B32" || w.bits(22, 16) != r {
            return Err(format!("the TLAS descriptor's table address s{r} comes from {} at +{:#x}", w.name, w.at));
        }
        match w.bits(7, 0) {
            src @ 0..=104 => {
                r = src;
                before = d;
            }
            c @ 128..=192 => return Ok(BaseSrc::Const(c - 128)),
            c @ 193..=208 => return Ok(BaseSrc::Const((-((c - 192) as i32)) as u32)),
            255 => return w.literal().map(BaseSrc::Const).ok_or_else(|| "a literal with no word".into()),
            o => return Err(format!("the TLAS descriptor's table address s{r} is copied from operand {o}")),
        }
    }
    Err("the TLAS descriptor's table address: more than 16 copies".into())
}

pub const HONOURED_FLAGS: u32 = 0xF7;

impl super::Tx {
    pub(super) fn h59_step(&mut self, code: &[Instr], index: &super::At, k: usize) -> Result<Option<usize>, super::Error> {
        if let Some(n) = self.h59.active {
            let l = self.h59.walks[n].lambda.clone().unwrap();
            if let Some(&(_, x, g)) = l.loads.iter().find(|x| x.0 == k) {
                let v = self.vgpr(x);
                let line = format!("{v} = {};", g.hlsl());
                self.line(if self.masked { format!("if (bb_ex) {line}") } else { line });
                if let Some(u) = self.uniform.get_mut(x as usize) {
                    *u = false;
                }
                return Ok(Some(k + 1));
            }
            if l.skip.contains(&k) {
                return Ok(Some(k + 1));
            }
            return Ok(None);
        }
        if !self.h59.planned {
            self.h59.planned = true;
            self.h59.initial = self.s.clone();
            if code.iter().any(|i| i.name.starts_with("IMAGE_BVH")) {
                let raw: Vec<u8> = self.h4.raw().map(|b| b.to_vec()).unwrap_or_else(|| code.iter().flat_map(|i| i.words.iter().flat_map(|w| w.to_le_bytes())).collect());
                for p in plan(code, &raw, self.wave32) {
                    match p {
                        Ok(w) => self.h59.walks.push(w),
                        Err(e) => self.h59.errors.push(e),
                    }
                }
            }
        }
        if self.h59.walks.is_empty() && self.h59.errors.is_empty() {
            return Ok(None);
        }
        if let Some(n) = self.h59.walks.iter().position(|w| w.emit_at == k) {
            let w = self.h59.walks[n].clone();
            self.h59_emit(code, index, &w, n).map_err(|e| super::Error(format!("+{:#x} rt walk: {}", code[k].at, e.0)))?;
            return Ok(Some(w.exit));
        }
        if self.h59.walks.iter().any(|w| w.skip.contains(&k) || w.after_skip.contains(&k)) {
            return Ok(Some(k + 1));
        }
        if let Some((n, x)) = self.h59.walks.iter().enumerate().find_map(|(n, w)| w.getters.iter().find(|g| g.0 == k).map(|g| (n, g.1))) {
            let v = self.vgpr(x);
            let l = format!("{v} = bb_g{n}_{x};");
            if self.masked {
                self.line(format!("if (bb_ex) {l}"));
            } else {
                self.line(l);
            }
            if let Some(u) = self.uniform.get_mut(x as usize) {
                *u = false;
            }
            return Ok(Some(k + 1));
        }
        if code[k].name.starts_with("IMAGE_BVH") {
            let at = format!("+{:#x}", code[k].at);
            let e = self.h59.errors.iter().find(|e| e.contains(&at)).or(self.h59.errors.first()).cloned().unwrap_or_else(|| "rt walk: an intersect outside the walks planned".into());
            return Err(super::Error(format!("{at} {}: {e}", code[k].name)));
        }
        Ok(None)
    }

    fn h59_emit(&mut self, code: &[Instr], index: &super::At, w: &Walk, n: usize) -> Result<(), super::Error> {
        use super::{Resource, S};
        if !self.loops.is_empty() || self.div_depth > 0 {
            return Err(super::Error("a walk inside a translated loop or divergent code: not written".into()));
        }
        if self.masked {
            self.ex_read()?;
        }
        let r = match w.tlas {
            Tlas::Root { sgpr } => match (self.s[sgpr as usize].clone(), self.s[sgpr as usize + 1].clone()) {
                (S::User(a), S::User(b)) if b == a + 1 => self.res(Resource::RootAccelStruct { user: a }),
                (a, b) => return Err(super::Error(format!("the TLAS s{sgpr}:s{} holds {a:?}, {b:?}, not a root SRV's address", sgpr + 1))),
            },
            Tlas::Table { base, offset, load } => {
                let d = code[load].bits(12, 6);
                if !w.skip.contains(&load) {
                    match (self.s[d as usize].clone(), self.s[d as usize + 1].clone()) {
                        (S::Desc { table: t0, offset: o0, i: 0, index: x0 }, S::Desc { table: t1, offset: o1, i: 1, index: x1 }) if t0 == t1 && o0 == o1 && x0 == x1 => match *t0 {
                            S::Table(u) if !super::is_run(&x0) => self.res(Resource::TableAccelStruct { user: u, offset: o0, index: x0 }),
                            S::Table(_) => return Err(super::Error("a TLAS descriptor picked at run time: not written".into())),
                            t => return Err(super::Error(format!("a TLAS descriptor from {t:?}: not written"))),
                        },
                        (a, b) => return Err(super::Error(format!("the TLAS descriptor s{d}:s{} holds {a:?}, {b:?} at the walk, not dwords 0-1 of one descriptor", d + 1))),
                    }
                } else {
                    if let Some(k) = (0..load).find(|&k| is_branch(code[k].name) || matches!(code[k].name, "S_SETPC_B64" | "S_SWAPPC_B64") || code.iter().any(|c| is_branch(c.name) && branch_target(code, c) == Some(k))) {
                        return Err(super::Error(format!("+{:#x}: a branch or branch target before the left-out TLAS descriptor load", code[k].at)));
                    }
                    let val = |r: u32| -> Result<super::S, super::Error> {
                        match base_origin(code, load, r).map_err(super::Error)? {
                            BaseSrc::Start(n) => Ok(self.h59.initial.get(n as usize).cloned().unwrap_or(super::S::Unknown)),
                            BaseSrc::Const(c) => Ok(super::S::Const(c)),
                        }
                    };
                    match (val(base)?, val(base + 1)?) {
                        (S::User(u) | S::Table(u), S::Const(0)) => self.res(Resource::TableAccelStruct { user: u, offset, index: None }),
                        (a, b) => return Err(super::Error(format!("the TLAS descriptor's table address s{base}:s{} holds {a:?}, {b:?} at the shader's start: not a descriptor table of user data", base + 1))),
                    }
                }
            }
        };
        let mut f = Vec::new();
        for o in w.origin.iter().chain(w.dir.iter()) {
            f.push(self.f(*o)?);
        }
        let (tmin, tmax) = (self.f(w.tmin)?, self.f(w.tmax)?);
        let mask = match w.mask {
            Mask::Const(m) => format!("{m}u"),
            Mask::Shifted(o) => format!("({} >> 24)", self.u(o)?),
            Mask::Low8(o) => format!("({} & 255u)", self.u(o)?),
        };
        if w.lambda.is_some() {
            return self.h116_emit(code, index, w, n, r, &f, &tmin, &tmax, &mask);
        }
        let mut b = String::new();
        b.push_str("{\n");
        b.push_str(&format!("    RayDesc bb_rd; bb_rd.Origin = float3({}, {}, {}); bb_rd.Direction = float3({}, {}, {}); bb_rd.TMin = {tmin}; bb_rd.TMax = {tmax};\n", f[0], f[1], f[2], f[3], f[4], f[5]));
        b.push_str("    RayQuery<RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> bb_rq;\n");
        let front = w.front_min.map(|r| self.vgpr(r));
        let front_loop = |rv: &str| format!("    while (bb_rq.Proceed()) {{ if (bb_rq.CandidateTriangleFrontFace()) {rv} = asuint(min(asfloat({rv}), bb_rq.CandidateTriangleRayT())); else bb_rq.CommitNonOpaqueTriangleHit(); }}\n");
        match w.flags {
            Flags::Const(c) if front.is_some() => {
                let c = c & HONOURED_FLAGS;
                b.push_str(&format!("    bb_rq.TraceRayInline(r{r}, {c}u, {mask}, bb_rd);\n"));
                b.push_str(&front_loop(front.as_deref().unwrap()));
            }
            Flags::Reg(x) if front.is_some() => {
                let v = self.u(Operand::Sgpr(x as u8))?;
                b.push_str(&format!("    uint bb_rf = {v} & {HONOURED_FLAGS}u; if ((bb_rf & 3u) == 3u) bb_rf &= ~1u;\n"));
                b.push_str(&format!("    bb_rq.TraceRayInline(r{r}, bb_rf, {mask}, bb_rd);\n"));
                b.push_str(&front_loop(front.as_deref().unwrap()));
            }
            Flags::Const(c) => {
                let c = (c & HONOURED_FLAGS & !3) | 1;
                b.push_str(&format!("    bb_rq.TraceRayInline(r{r}, {c}u, {mask}, bb_rd);\n    bb_rq.Proceed();\n"));
            }
            Flags::Reg(x) => {
                let v = self.u(Operand::Sgpr(x as u8))?;
                b.push_str(&format!("    uint bb_rf = {v} & {HONOURED_FLAGS}u; if ((bb_rf & 3u) == 3u) bb_rf &= ~1u;\n"));
                b.push_str(&format!("    bb_rq.TraceRayInline(r{r}, bb_rf, {mask}, bb_rd);\n    while (bb_rq.Proceed()) {{ bb_rq.CommitNonOpaqueTriangleHit(); }}\n"));
            }
        }
        b.push_str("    bool bb_hit = bb_rq.CommittedStatus() == COMMITTED_TRIANGLE_HIT;\n");
        let t = self.vgpr(w.t_reg);
        b.push_str(&format!("    {t} = bb_hit ? asuint(bb_rq.CommittedRayT()) : asuint({tmax});\n"));
        for &sr in &w.status_regs {
            let v = self.vgpr(sr);
            b.push_str(&format!("    {v} = bb_hit ? 1u : 0u;\n"));
        }
        for g in &w.getters {
            b.push_str(&format!("    bb_g{n}_{} = bb_rq.{};\n", g.1, g.2));
        }
        b.push_str("}\n");
        for g in &w.getters {
            self.line(format!("uint bb_g{n}_{} = 0u;", g.1));
        }
        let wrap = self.masked;
        if wrap {
            self.line("if (bb_ex)".into());
        }
        for l in b.lines() {
            self.line(l.to_string());
        }
        for d in std::iter::once(w.t_reg).chain(w.status_regs.iter().copied()).chain(w.front_min) {
            if let Some(u) = self.uniform.get_mut(d as usize) {
                *u = false;
            }
        }
        Ok(())
    }
}

impl super::Tx {
    #[allow(clippy::too_many_arguments)]
    fn h116_emit(&mut self, code: &[Instr], index: &super::At, w: &Walk, n: usize, r: usize, f: &[String], tmin: &str, tmax: &str, mask: &str) -> Result<(), super::Error> {
        let l = w.lambda.clone().unwrap();
        let body_writes: Vec<u32> = with_precise(|| (l.lo..l.hi).filter(|&k| l.runs(k)).flat_map(|k| writes(&code[k]).unwrap_or_default()).collect());
        for g in &w.getters {
            self.line(format!("uint bb_g{n}_{} = 0u;", g.1));
        }
        let wrap = self.masked;
        let ex0 = self.ex_state();
        self.line(if wrap { "if (bb_ex) {".into() } else { "{".into() });
        self.line(format!("    RayDesc bb_rd; bb_rd.Origin = float3({}, {}, {}); bb_rd.Direction = float3({}, {}, {}); bb_rd.TMin = {tmin}; bb_rd.TMax = {tmax};", f[0], f[1], f[2], f[3], f[4], f[5]));
        self.line("    RayQuery<RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> bb_rq;".into());
        match w.flags {
            Flags::Const(c) => self.line(format!("    bb_rq.TraceRayInline(r{r}, {}u, {mask}, bb_rd);", c & HONOURED_FLAGS)),
            Flags::Reg(x) => {
                let v = self.u(Operand::Sgpr(x as u8))?;
                self.line(format!("    uint bb_rf = {v} & {HONOURED_FLAGS}u; if ((bb_rf & 3u) == 3u) bb_rf &= ~1u;"));
                self.line(format!("    bb_rq.TraceRayInline(r{r}, bb_rf, {mask}, bb_rd);"));
            }
        }
        self.line("    while (bb_rq.Proceed()) {".into());
        let cand = self.vgpr(l.cand);
        self.line(format!("    {cand} = asuint(bb_rq.CandidateTriangleRayT());"));
        for &p in &l.ptrs {
            let v = self.vgpr(p);
            self.line(format!("    {v} = 1u;"));
        }
        for &h in &l.hit {
            let v = self.vgpr(h);
            self.line(format!("    {v} = bb_rq.CandidateTriangleFrontFace() ? 254u : 255u;"));
        }
        if l.reads_t {
            let t = self.vgpr(w.t_reg);
            self.line(format!("    {t} = bb_rq.CommittedStatus() == COMMITTED_TRIANGLE_HIT ? asuint(bb_rq.CommittedRayT()) : asuint(bb_rd.TMax);"));
        }
        for d in std::iter::once(l.cand).chain(l.ptrs.iter().copied()).chain(l.hit.iter().copied()).chain(std::iter::once(w.t_reg)) {
            if let Some(u) = self.uniform.get_mut(d as usize) {
                *u = false;
            }
        }
        self.set_ex_state(&super::ExState::default());
        self.h59.active = Some(n);
        let flow = self.block(code, index, l.lo, l.hi);
        self.h59.active = None;
        if !matches!(flow?, super::Flow::Falls) {
            return Err(super::Error("the lambda's body does not fall through to its commit".into()));
        }
        let (ex, _) = self.mask_expr_raw(Operand::ExecLo)?;
        let mo = if l.commit == 106 { Operand::VccLo } else { Operand::Sgpr(l.commit as u8) };
        let (m, _) = self.mask_expr(mo)?;
        self.line(format!("    if (({ex}) && ({m})) bb_rq.CommitNonOpaqueTriangleHit();"));
        self.line("    }".into());
        if wrap {
            self.line("    bb_ex = true;".into());
        }
        self.set_ex_state(&ex0);
        self.line("    bool bb_hit = bb_rq.CommittedStatus() == COMMITTED_TRIANGLE_HIT;".into());
        let t = self.vgpr(w.t_reg);
        self.line(format!("    {t} = bb_hit ? asuint(bb_rq.CommittedRayT()) : asuint(bb_rd.TMax);"));
        for &sr in &w.status_regs {
            let v = self.vgpr(sr);
            self.line(format!("    {v} = bb_hit ? 1u : 0u;"));
        }
        for g in &w.getters {
            self.line(format!("    bb_g{n}_{} = bb_rq.{};", g.1, g.2));
        }
        self.line("}".into());
        {
            for x in body_writes {
                if x < 128 && x != 126 && x != 127 {
                    self.s[x as usize] = super::S::Unknown;
                } else if (V..SCC).contains(&x) {
                    if let Some(u) = self.uniform.get_mut((x - V) as usize) {
                        *u = false;
                    }
                }
            }
        }
        for d in std::iter::once(w.t_reg).chain(w.status_regs.iter().copied()) {
            if let Some(u) = self.uniform.get_mut(d as usize) {
                *u = false;
            }
        }
        Ok(())
    }
}


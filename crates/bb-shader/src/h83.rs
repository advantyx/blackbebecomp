
use super::h59::{self, SCC};
use super::{branch_target, At, Error, Translation, S, Tx};
use crate::decode::{Format, Instr, Operand};
use std::rc::Rc;

const WALK: usize = 20_000;
const KEPT: usize = 4096;

const SCC_WRITERS: [&str; 22] = [
    "S_AND_", "S_OR_", "S_XOR_", "S_ANDN2_", "S_ORN2_", "S_NAND_", "S_NOR_", "S_XNOR_", "S_NOT_", "S_LSHL_B", "S_LSHR_B", "S_ASHR_I", "S_BFE_", "S_ADD_U32", "S_SUB_U32", "S_ADD_I32", "S_SUB_I32", "S_ADDC_U32", "S_SUBB_U32", "S_MIN_", "S_MAX_", "S_CMPK_",
];

#[derive(Clone)]
pub(super) struct Site {
    code: Rc<Vec<Instr>>,
    index: Rc<At>,
    at: usize,
    live: Rc<Vec<u128>>,
    targets: Rc<Vec<bool>>,
    memo: Rc<Memo>,
}

#[derive(Default)]
struct Fact {
    reads: std::cell::OnceCell<Vec<u32>>,
    writes: std::cell::OnceCell<Option<Vec<u32>>>,
    kills: std::cell::OnceCell<Vec<u32>>,
    name: std::cell::OnceCell<(bool, bool, bool)>,
}

impl Fact {
    fn reads(&self, i: &Instr, wave32: bool) -> &[u32] {
        self.reads.get_or_init(|| {
            let mut reads = h59::reads(i, wave32);
            if matches!(i.format, Format::Vop1 | Format::Vop2 | Format::Vopc) && matches!(i.bits(8, 0), 233 | 234 | 250) {
                let x = i.words.get(1).copied().unwrap_or(0) & 0xff;
                reads.retain(|r| *r != x.min(105));
            }
            reads
        })
    }

    fn writes(&self, i: &Instr) -> Option<&[u32]> {
        self.writes.get_or_init(|| h59::writes(i)).as_deref()
    }

    fn kills(&self, i: &Instr, wave32: bool) -> &[u32] {
        self.kills.get_or_init(|| h59::kills(i, wave32))
    }

    fn name(&self, i: &Instr) -> (bool, bool, bool) {
        *self.name.get_or_init(|| {
            let n = i.name;
            let away = n.starts_with("S_CBRANCH") || n.contains("SETPC") || n.contains("SWAPPC") || n.contains("MOVREL");
            let exec = n.contains("SAVEEXEC") || n.contains("WREXEC") || n.contains("SETREG");
            let writes_scc = i.format == Format::Sopc || (SCC_WRITERS.iter().any(|p| n.starts_with(p)) && !n.contains("SAVEEXEC") && !n.contains("WREXEC"));
            (away, exec, writes_scc)
        })
    }
}

type Asked = (usize, usize, usize, [V; 128]);

struct Memo {
    modes: [std::cell::OnceCell<Vec<Fact>>; 8],
    len: usize,
    walks: std::cell::RefCell<(Option<Rc<Vec<u128>>>, std::collections::HashMap<Asked, bool>)>,
}

impl Memo {
    fn new(len: usize) -> Memo {
        Memo { modes: Default::default(), len, walks: Default::default() }
    }

    fn mode(wave32: bool) -> usize {
        wave32 as usize | (h59::w32() as usize) << 1 | (h59::precise() as usize) << 2
    }

    fn fact(&self, k: usize, wave32: bool) -> &Fact {
        &self.modes[Self::mode(wave32)].get_or_init(|| (0..self.len).map(|_| Fact::default()).collect())[k]
    }

    fn answer(&self, live: &Rc<Vec<u128>>, asked: &Asked) -> Option<bool> {
        let w = self.walks.borrow();
        if w.0.as_ref().is_some_and(|l| Rc::ptr_eq(l, live)) { w.1.get(asked).copied() } else { None }
    }

    fn keep(&self, live: &Rc<Vec<u128>>, asked: Asked, answer: bool) {
        let mut w = self.walks.borrow_mut();
        if !w.0.as_ref().is_some_and(|l| Rc::ptr_eq(l, live)) {
            *w = (Some(live.clone()), Default::default());
        }
        if w.1.len() < KEPT {
            w.1.insert(asked, answer);
        }
    }
}

thread_local! {
    static OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static MODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CODE: std::cell::RefCell<Option<(u64, Rc<Vec<Instr>>, Rc<At>, Rc<Vec<bool>>, Rc<Memo>)>> = const { std::cell::RefCell::new(None) };
    #[cfg(test)]
    static KEPT_ANSWERS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn env_off() -> bool {
    static ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| std::env::var("BLACKBEBE_H83_OFF").as_deref() == Ok("1"))
}

fn debug() -> Option<&'static String> {
    static ENV: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ENV.get_or_init(|| std::env::var("BLACKBEBE_H83_DEBUG").ok()).as_ref()
}

fn on() -> bool {
    MODE.with(|m| m.get()) && !OFF.with(|o| o.get()) && !env_off()
}

thread_local! {
    static H114: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static H114_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn h114_env_off() -> bool {
    static ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| std::env::var("BLACKBEBE_H114_OFF").as_deref() == Ok("1"))
}

fn h114_on() -> bool {
    H114.with(|m| m.get()) && !h114_env_off()
}

pub(super) fn h114_retry(first: Result<Translation, Error>, again: impl FnOnce() -> Result<Translation, Error>) -> Result<Translation, Error> {
    let e = match first {
        Ok(t) => return Ok(t),
        Err(e) => e,
    };
    if h114_env_off() || env_off() || OFF.with(|o| o.get()) || H114_OFF.with(|o| o.get()) || !e.0.contains("holds Unknown where a value is read") {
        return Err(e);
    }
    let prev = H114.with(|m| m.replace(true));
    let r = again();
    H114.with(|m| m.set(prev));
    let at = |m: &str| m.strip_prefix("+0x").and_then(|r| usize::from_str_radix(r.split(|c: char| !c.is_ascii_hexdigit()).next().unwrap_or(""), 16).ok());
    match r {
        Ok(t) => Ok(t),
        Err(e2) => Err(if at(&e2.0) > at(&e.0) { e2 } else { e }),
    }
}

pub(super) fn retry(first: Result<Translation, Error>, again: impl FnOnce() -> Result<Translation, Error>) -> Result<Translation, Error> {
    let e = match first {
        Ok(t) => return Ok(t),
        Err(e) => e,
    };
    if OFF.with(|o| o.get()) || env_off() {
        return Err(e);
    }
    let prev = MODE.with(|m| m.replace(true));
    let r = super::h77::with_mode(again);
    MODE.with(|m| m.set(prev));
    let at = |m: &str| m.strip_prefix("+0x").and_then(|r| usize::from_str_radix(r.split(|c: char| !c.is_ascii_hexdigit()).next().unwrap_or(""), 16).ok());
    match r {
        Ok(t) => Ok(t),
        Err(e2) => Err(if at(&e2.0) > at(&e.0) { e2 } else { e }),
    }
}

#[cfg(test)]
pub(crate) fn h114_without<T>(f: impl FnOnce() -> T) -> T {
    let prev = H114_OFF.with(|o| o.replace(true));
    let r = f();
    H114_OFF.with(|o| o.set(prev));
    r
}

#[cfg(test)]
pub(crate) fn without<T>(f: impl FnOnce() -> T) -> T {
    let prev = OFF.with(|o| o.replace(true));
    let r = f();
    OFF.with(|o| o.set(prev));
    r
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum V {
    K(u32),
    U,
    T,
}

#[derive(Clone)]
struct St {
    k: usize,
    val: [V; 128],
    scc: V,
}

impl St {
    fn tainted(&self) -> u128 {
        let mut m = 0u128;
        for (r, v) in self.val.iter().enumerate() {
            if *v == V::T {
                m |= 1u128 << r;
            }
        }
        m
    }
}

fn and(a: V, b: V) -> V {
    match (a, b) {
        (V::K(0), _) | (_, V::K(0)) => V::K(0),
        (V::K(x), V::K(y)) => V::K(x & y),
        (V::T, _) | (_, V::T) => V::T,
        _ => V::U,
    }
}

fn or(a: V, b: V) -> V {
    match (a, b) {
        (V::K(u32::MAX), _) | (_, V::K(u32::MAX)) => V::K(u32::MAX),
        (V::K(x), V::K(y)) => V::K(x | y),
        (V::T, _) | (_, V::T) => V::T,
        _ => V::U,
    }
}

fn nonzero(d: &[V]) -> V {
    if d.iter().any(|v| matches!(v, V::K(x) if *x != 0)) {
        V::K(1)
    } else if d.iter().all(|v| *v == V::K(0)) {
        V::K(0)
    } else if d.contains(&V::T) {
        V::T
    } else {
        V::U
    }
}

fn get(st: &St, o: Operand, hi: bool) -> V {
    let reg = |r: u32| st.val[(r + hi as u32) as usize];
    match o {
        Operand::Sgpr(n) => reg(n as u32),
        Operand::VccLo => reg(106),
        Operand::VccHi if !hi => reg(107),
        Operand::M0 if !hi => reg(124),
        Operand::ExecLo => reg(126),
        Operand::ExecHi if !hi => reg(127),
        Operand::Null => V::K(0),
        Operand::Int(c) if !hi => V::K(c as u32),
        Operand::Int(0) => V::K(0),
        Operand::Literal(c) if !hi => V::K(c),
        Operand::Scc => st.scc,
        _ => V::U,
    }
}

fn dead(site: &Site, s: &[S], n: usize, wave32: bool) -> bool {
    let mut val = [V::U; 128];
    for (r, x) in s.iter().take(128).enumerate() {
        if let S::Const(c) = x {
            val[r] = V::K(*c);
        }
    }
    val[n] = V::T;
    if debug().is_some() {
        return walk(site, val, n, wave32);
    }
    let asked = (site.at, n, Memo::mode(wave32), val);
    if let Some(answer) = site.memo.answer(&site.live, &asked) {
        #[cfg(test)]
        KEPT_ANSWERS.with(|k| k.set(k.get() + 1));
        return answer;
    }
    let answer = walk(site, val, n, wave32);
    site.memo.keep(&site.live, asked, answer);
    answer
}

fn walk(site: &Site, val: [V; 128], n: usize, wave32: bool) -> bool {
    let mut todo = vec![St { k: site.at, val, scc: V::U }];
    let mut steps = 0usize;
    let mut seen: std::collections::HashSet<(usize, [V; 128], V)> = std::collections::HashSet::new();
    while let Some(mut st) = todo.pop() {
        loop {
            if st.k != site.at && seen_target(site, st.k) && !seen.insert((st.k, st.val, st.scc)) {
                break;
            }
            steps += 1;
            if steps > WALK {
                if debug().is_some() {
                    eprintln!("H83 s{n} from +{:#x}: walk too long", site.code[site.at].at);
                }
                return false;
            }
            let t = st.tainted();
            if st.scc != V::T && (t == 0 || (t >> 106 == 0 && t & site.live.get(st.k).copied().unwrap_or(u128::MAX) == 0)) {
                break;
            }
            let Some(i) = site.code.get(st.k) else { return false };
            let before = (t, st.scc);
            let fact = site.memo.fact(st.k, wave32);
            let r = step(site, &mut st, i, fact, wave32);
            if debug().is_some_and(|v| *v == format!("s{n}")) && (st.tainted(), st.scc) != before {
                eprintln!("  +{:#x} {}: taint {:x} scc {:?}", i.at, i.name, st.tainted(), st.scc);
            }
            match r {
                Step::Next => st.k += 1,
                Step::Jump(j) => st.k = j,
                Step::Both(j) => {
                    let mut other = st.clone();
                    other.k = j;
                    todo.push(other);
                    st.k += 1;
                }
                Step::End => break,
                Step::Refuse => {
                    if debug().is_some() {
                        eprintln!("H83 s{n} from +{:#x}: refused at +{:#x} {} taint {:x} scc {:?}", site.code[site.at].at, i.at, i.name, st.tainted(), st.scc);
                    }
                    return false;
                }
            }
        }
    }
    true
}

fn seen_target(site: &Site, k: usize) -> bool {
    site.targets.get(k).copied().unwrap_or(false)
}

enum Step {
    Next,
    Jump(usize),
    Both(usize),
    End,
    Refuse,
}

fn step(site: &Site, st: &mut St, i: &Instr, fact: &Fact, wave32: bool) -> Step {
    let n = i.name;
    let reads = fact.reads(i, wave32);
    let tainted_read = reads.iter().any(|&r| (r < 128 && st.val[r as usize] == V::T) || (r == SCC && st.scc == V::T));
    match n {
        "S_ENDPGM" | "S_ENDPGM_SAVED" | "S_ENDPGM_ORDERED_PS_DONE" | "S_CODE_END" => return Step::End,
        "S_BRANCH" => return branch_target(&site.index, i).map(Step::Jump).unwrap_or(Step::Refuse),
        "S_CBRANCH_SCC0" | "S_CBRANCH_SCC1" | "S_CBRANCH_VCCZ" | "S_CBRANCH_VCCNZ" | "S_CBRANCH_EXECZ" | "S_CBRANCH_EXECNZ" => {
            let Some(j) = branch_target(&site.index, i) else { return Step::Refuse };
            let zero = |lo: V, hi: V| -> Result<Option<bool>, ()> {
                match (lo, hi) {
                    (V::T, _) | (_, V::T) => Err(()),
                    (V::K(x), _) if x != 0 => Ok(Some(false)),
                    (V::K(0), V::K(0)) => Ok(Some(true)),
                    _ => Ok(None),
                }
            };
            let z = match n {
                "S_CBRANCH_SCC0" | "S_CBRANCH_SCC1" => zero(st.scc, V::K(0)),
                "S_CBRANCH_VCCZ" | "S_CBRANCH_VCCNZ" => zero(st.val[106], st.val[107]),
                _ => zero(st.val[126], st.val[127]),
            };
            let Ok(z) = z else { return Step::Refuse };
            let jump_if_zero = matches!(n, "S_CBRANCH_SCC0" | "S_CBRANCH_VCCZ" | "S_CBRANCH_EXECZ");
            return match z {
                Some(z) if z == jump_if_zero => Step::Jump(j),
                Some(_) => Step::Next,
                None => Step::Both(j),
            };
        }
        _ if fact.name(i).0 => return Step::Refuse,
        _ => {}
    }
    let salu = matches!(i.format, Format::Sop1 | Format::Sop2 | Format::Sopk | Format::Sopc);
    if !salu {
        let to_sgpr = (matches!(i.format, Format::Vopc) || (i.format == Format::Vop3a && i.op < 256)) && !n.starts_with("V_CMPX") || matches!(n, "V_READFIRSTLANE_B32" | "V_READLANE_B32");
        if tainted_read && to_sgpr {
            let w: Vec<u32> = match (i.format, n) {
                (Format::Vopc, _) => vec![106, 107],
                (_, "V_READFIRSTLANE_B32") if i.format == Format::Vop1 => vec![i.bits(24, 17)],
                (Format::Vop3a, "V_READLANE_B32") => vec![i.bits(7, 0)],
                (Format::Vop3a, _) if i.op < 256 => vec![i.bits(7, 0), i.bits(7, 0) + 1],
                _ => return Step::Refuse,
            };
            for r in w {
                if r >= 108 {
                    return Step::Refuse;
                }
                st.val[r as usize] = V::T;
            }
            return Step::Next;
        }
        if tainted_read {
            return Step::Refuse;
        }
        let Some(w) = fact.writes(i) else {
            for v in st.val.iter_mut() {
                if *v != V::T {
                    *v = V::U;
                }
            }
            return Step::Next;
        };
        let more: [Option<u32>; 2] = match i.format {
            Format::Vopc => [Some(106), Some(107)],
            Format::Vop3a if i.op < 256 => [Some(i.bits(7, 0)), Some(i.bits(7, 0) + 1)],
            _ => [None, None],
        };
        for r in w.iter().copied().chain(more.into_iter().flatten()) {
            if r < 128 && st.val[r as usize] != V::T {
                st.val[r as usize] = V::U;
            }
        }
        let last = match (i.format, n) {
            (Format::Vop1, "V_READFIRSTLANE_B32") => Some(i.bits(24, 17)),
            (Format::Vop3a, "V_READLANE_B32") => Some(i.bits(7, 0)),
            _ => None,
        };
        for r in fact.kills(i, wave32).iter().copied().chain(last) {
            if r < 128 {
                st.val[r as usize] = V::U;
            }
        }
        return Step::Next;
    }
    let d = i.bits(22, 16) as usize;
    let s0 = i.src(7, 0);
    let s1 = i.src(15, 8);
    let set = |st: &mut St, r: usize, v: V| -> bool {
        if r >= 128 {
            return true;
        }
        if v == V::T && r >= 108 {
            return false;
        }
        st.val[r] = v;
        true
    };
    let modelled: Option<(Vec<V>, Option<V>)> = match (i.format, n) {
        (Format::Sop1, "S_MOV_B32") => Some((vec![get(st, s0, false)], None)),
        (Format::Sop1, "S_MOV_B64") => Some((vec![get(st, s0, false), get(st, s0, true)], None)),
        (Format::Sopk, "S_MOVK_I32") => Some((vec![V::K(i.bits(15, 0) as u16 as i16 as i32 as u32)], None)),
        (Format::Sop2, "S_AND_B32" | "S_OR_B32") => {
            let f = if n == "S_AND_B32" { and } else { or };
            let r = vec![f(get(st, s0, false), get(st, s1, false))];
            let c = nonzero(&r);
            Some((r, Some(c)))
        }
        (Format::Sop2, "S_AND_B64" | "S_OR_B64") => {
            let f = if n == "S_AND_B64" { and } else { or };
            let r = vec![f(get(st, s0, false), get(st, s1, false)), f(get(st, s0, true), get(st, s1, true))];
            let c = nonzero(&r);
            Some((r, Some(c)))
        }
        (Format::Sop2, "S_CSELECT_B32" | "S_CSELECT_B64") => {
            let wide = n.ends_with("64");
            let pick = |hi: bool| match st.scc {
                V::K(c) => get(st, if c != 0 { s0 } else { s1 }, hi),
                V::T => V::T,
                V::U => match (get(st, s0, hi), get(st, s1, hi)) {
                    (V::K(a), V::K(b)) if a == b => V::K(a),
                    (V::T, _) | (_, V::T) => V::T,
                    _ => V::U,
                },
            };
            let r = if wide { vec![pick(false), pick(true)] } else { vec![pick(false)] };
            Some((r, None))
        }
        _ => None,
    };
    if let Some((r, scc)) = modelled {
        for (k, v) in r.into_iter().enumerate() {
            if !set(st, d + k, v) {
                return Step::Refuse;
            }
        }
        if let Some(c) = scc {
            st.scc = c;
        }
        return Step::Next;
    }
    if fact.name(i).1 {
        if tainted_read {
            return Step::Refuse;
        }
    }
    let v = if tainted_read { V::T } else { V::U };
    let Some(w) = fact.writes(i) else { return Step::Refuse };
    let full = fact.kills(i, wave32);
    for &r in w {
        if r == SCC {
            continue;
        }
        if r >= 128 {
            continue;
        }
        let r = r as usize;
        let nv = if full.contains(&(r as u32)) || v == V::T { v } else if st.val[r] == V::T { V::T } else { V::U };
        if !set(st, r, nv) {
            return Step::Refuse;
        }
    }
    let writes_scc = fact.name(i).2;
    st.scc = if tainted_read || (st.scc == V::T && !writes_scc) { V::T } else { V::U };
    Step::Next
}

impl Tx {
    pub(super) fn h83_at(&mut self, code: &[Instr], index: &At, at: usize) {
        if !on() || !super::h77::mode_on() {
            return;
        }
        let (key, live) = self.h77_table(code, index);
        let (code, index, targets, memo) = CODE.with(|c| {
            let mut c = c.borrow_mut();
            match &*c {
                Some((k, code, index, targets, memo)) if *k == key => (code.clone(), index.clone(), targets.clone(), memo.clone()),
                _ => {
                    let mut targets = vec![false; code.len() + 1];
                    for i in code.iter().filter(|i| super::is_branch(i.name)) {
                        if let Some(t) = branch_target(index, i) {
                            targets[t] = true;
                        }
                    }
                    let targets = Rc::new(targets);
                    let code = Rc::new(code.to_vec());
                    let index = Rc::new(index.clone());
                    let memo = Rc::new(Memo::new(code.len()));
                    *c = Some((key, code.clone(), index.clone(), targets.clone(), memo.clone()));
                    (code, index, targets, memo)
                }
            }
        });
        self.h77.h83 = Some(Site { code, index, at, live, targets, memo });
    }

    pub(super) fn h83_carried(&mut self, n: usize, first: &[S], other: &[S]) -> bool {
        if !self.h83_carry_ok(n, first, other) {
            return false;
        }
        self.h77.h83_dead |= 1u128 << n;
        true
    }

    pub(super) fn h83_carry_ok(&self, n: usize, first: &[S], other: &[S]) -> bool {
        let (Some(site), Some(live)) = (self.h77.h83.as_ref(), self.h77.live) else { return false };
        if n >= 106 || live >> n & 1 == 0 {
            return false;
        }
        let masks_too = h114_on();
        let good = |x: &S| super::h77::plain(x) || super::h77::desc(x);
        let bad = |x: &S| !good(x) && (masks_too || !matches!(x, S::Mask(_) | S::MaskHi(_)));
        let (a, b) = (&first[n], &other[n]);
        let way = if good(a) && bad(b) {
            other
        } else if bad(a) && good(b) {
            first
        } else {
            return false;
        };
        dead(site, way, n, self.wave32)
    }

    pub(super) fn h114_mask_join(&mut self, n: usize, end: usize, first: &[S], other: &[S]) -> bool {
        if !h114_on() {
            return false;
        }
        let Some(live) = self.h77.live else { return false };
        let mut carried = Vec::new();
        for k in n..end {
            if first[k] == other[k] {
                continue;
            }
            if self.h83_carry_ok(k, first, other) {
                carried.push(k);
            } else if k >= 106 || live >> k & 1 == 1 {
                return false;
            }
        }
        if carried.is_empty() {
            return false;
        }
        for k in n..end {
            if first[k] == other[k] {
                continue;
            }
            if carried.contains(&k) {
                self.h77.h83_dead |= 1u128 << k;
                self.s[k] = S::Value;
                self.sgprs_used = self.sgprs_used.max(k as u32 + 1);
            } else {
                self.s[k] = S::Unknown;
            }
        }
        true
    }

    pub(super) fn h83_skip(&self, n: usize, from: &S) -> bool {
        n < 106 && self.h77.h83_dead >> n & 1 == 1 && !super::h77::plain(from) && !super::h77::desc(from)
    }
}

#[cfg(test)]
mod tests {
    use crate::translate::{translate_exports_wave, Exports, Translation};

    fn ps(w: &[u32]) -> Result<Translation, String> {
        let bytes: Vec<u8> = w.iter().flat_map(|w| w.to_le_bytes()).collect();
        let ins = crate::decode::decode(&bytes).unwrap();
        translate_exports_wave(crate::translate::Stage::Pixel, &ins, &[], Some(Exports { vs_out_cntl: 0, z_format: 0, db_shader_control: 0x10, ps_input_ena: Some(2) }), Some(true)).map_err(|e| e.0)
    }

    fn compiles(name: &str, hlsl: &str) {
        let dxc = std::path::Path::new("C:/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/dxc.exe");
        if !dxc.exists() {
            return;
        }
        let file = std::env::temp_dir().join(format!("bb_h83_{name}.hlsl"));
        std::fs::write(&file, hlsl).unwrap();
        let out = std::process::Command::new(dxc).args(["-nologo", "-T", "ps_6_6", "-E", "main", "-HV", "2021"]).arg(&file).arg("-Fo").arg(file.with_extension("dxil")).output().unwrap();
        assert!(out.status.success(), "{name}: {}\n{hlsl}", String::from_utf8_lossy(&out.stderr));
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_file(file.with_extension("dxil"));
    }

    fn shape(else_s20: u32, tail: &[u32]) -> Vec<u32> {
        let mut w = vec![
            0xBE890380,
            0xC8080000,
            0xC8090001,
            0x7E040F02,
            0x7E140502,
            0x8F0A850A,
            0xF40C1004, 0x14000000,
            0xBF8CC07F,
            0xBF06800B,
            0xBF850004,
            0xBEC1030B,
            0xBF01800B,
            0x859480C1,
            0xBF820001,
            else_s20,
        ];
        w.extend(tail);
        w.extend([
            0x7E020280, 0x7E040280, 0x7E060280,
            0xF800180F, 0x03020100,
            0xBF810000, 0xBF800000,
        ]);
        w
    }

    const ELSE0: u32 = 0xBE940480;
    const MASKED: [u32; 7] = [
        0xBF018041,
        0x859680C1,
        0x87EA1416,
        0x87947E6A,
        0xBF840001,
        0x7E000241,
        0xBF800000,
    ];

    #[test]
    fn a_compare_of_a_dead_way_masked_by_its_zero_translates() {
        let w = shape(ELSE0, &MASKED);
        let t = ps(&w).unwrap_or_else(|e| panic!("{e}"));
        let h = t.hlsl(0);
        assert!(h.contains("s65 = "), "{h}");
        assert!(!h.contains("bb_rw"), "{h}");
        compiles("masked", &t.hlsl(2));
        let e = super::without(|| ps(&w)).err().unwrap();
        assert!(e.contains("s65 holds Unknown") || e.contains("s65 holds Desc"), "{e}");
    }

    #[test]
    fn a_dead_way_that_jumps_before_the_read_translates() {
        let tail = [
            0x87967E14,
            0xBF840001,
            0x7E000241,
            0xBF800000,
        ];
        let w = shape(ELSE0, &tail);
        let t = ps(&w).unwrap_or_else(|e| panic!("{e}"));
        compiles("jumps", &t.hlsl(2));
        assert!(super::without(|| ps(&w)).is_err());
    }

    fn mask_shape(tail: &[u32]) -> Vec<u32> {
        let mut w = vec![
            0xC8080000,
            0xC8090001,
            0xD4040040, 0x00020480,
            0xBF06800B,
            0xBF850004,
            0xBEC1030B,
            0xBF01800B,
            0x859480C1,
            0xBF820001,
            ELSE0,
        ];
        w.extend(tail);
        w.extend([
            0x7E020280, 0x7E040280, 0x7E060280,
            0xF800180F, 0x03020100,
            0xBF810000, 0xBF800000,
        ]);
        w
    }

    #[test]
    fn a_lane_mask_on_the_dead_way_is_carried_in_the_h114_retry() {
        let w = mask_shape(&MASKED);
        let t = ps(&w).unwrap_or_else(|e| panic!("{e}"));
        let h = t.hlsl(0);
        assert!(h.contains("s65 = "), "{h}");
        compiles("mask_dead_way", &t.hlsl(2));
        let _ = super::h114_without(|| ps(&w));
        let e = ps(&mask_shape(&[0x7E000241])).err().unwrap();
        assert!(e.contains(" holds "), "{e}");
    }

    #[test]
    fn a_kept_answer_is_the_walks_answer() {
        use std::rc::Rc;
        let w = shape(ELSE0, &MASKED);
        let bytes: Vec<u8> = w.iter().flat_map(|w| w.to_le_bytes()).collect();
        let code = crate::decode::decode(&bytes).unwrap();
        let index: super::At = code.iter().enumerate().map(|(k, i)| (i.at, k)).collect();
        let mut targets = vec![false; code.len() + 1];
        for i in code.iter().filter(|i| crate::translate::is_branch(i.name)) {
            if let Some(t) = super::branch_target(&index, i) {
                targets[t] = true;
            }
        }
        let (code, index, targets) = (Rc::new(code), Rc::new(index), Rc::new(targets));
        let live = Rc::new(vec![u128::MAX; code.len() + 1]);
        let memo = Rc::new(super::Memo::new(code.len()));
        let mut ways = vec![vec![super::S::Value; 128], vec![super::S::Value; 128]];
        ways[1][20] = super::S::Const(0);
        ways[1][65] = super::S::Const(0);
        let (mut dead, mut seen) = (0, 0);
        for at in 0..code.len() {
            let site = super::Site { code: code.clone(), index: index.clone(), at, live: live.clone(), targets: targets.clone(), memo: memo.clone() };
            for way in &ways {
                for n in [11usize, 20, 22, 65, 106] {
                    let mut val = [super::V::U; 128];
                    for (r, x) in way.iter().enumerate() {
                        if let super::S::Const(c) = x {
                            val[r] = super::V::K(*c);
                        }
                    }
                    val[n] = super::V::T;
                    let plain = super::walk(&site, val, n, true);
                    let first = super::dead(&site, way, n, true);
                    let kept = super::KEPT_ANSWERS.with(|k| k.get());
                    let again = super::dead(&site, way, n, true);
                    assert_eq!(super::KEPT_ANSWERS.with(|k| k.get()), kept + 1, "the second question was answered from what was kept");
                    assert_eq!((first, again), (plain, plain), "s{n} from instruction {at}");
                    if plain { dead += 1 } else { seen += 1 }
                }
            }
        }
        assert!(dead > 0 && seen > 0, "both answers occur: {dead} dead, {seen} seen");
        let other = Rc::new(vec![u128::MAX; code.len() + 1]);
        let site = super::Site { code: code.clone(), index, at: 0, live: other, targets, memo };
        let kept = super::KEPT_ANSWERS.with(|k| k.get());
        let _ = super::dead(&site, &ways[0], 11, true);
        assert_eq!(super::KEPT_ANSWERS.with(|k| k.get()), kept, "another liveness table starts from nothing kept");
    }

    #[test]
    fn kept_facts_are_what_h59_says_in_each_mode() {
        use crate::translate::h59;
        use crate::decode::Format;
        let mut w = shape(ELSE0, &MASKED);
        w.extend([0x060402F9, 0x00000603, 0x7E0002F9, 0x00000604, 0x7E0002FA, 0x000000FF]);
        let bytes: Vec<u8> = w.iter().flat_map(|w| w.to_le_bytes()).collect();
        let code = crate::decode::decode(&bytes).unwrap();
        let memo = super::Memo::new(code.len());
        let check = |wave32: bool| {
            for (k, i) in code.iter().enumerate() {
                let mut reads = h59::reads(i, wave32);
                if matches!(i.format, Format::Vop1 | Format::Vop2 | Format::Vopc) && matches!(i.bits(8, 0), 233 | 234 | 250) {
                    let x = i.words.get(1).copied().unwrap_or(0) & 0xff;
                    reads.retain(|r| *r != x.min(105));
                }
                for _ in 0..2 {
                    let f = memo.fact(k, wave32);
                    assert_eq!(f.reads(i, wave32), reads, "+{:#x} {} reads", i.at, i.name);
                    assert_eq!(f.writes(i).map(|w| w.to_vec()), h59::writes(i), "+{:#x} {} writes", i.at, i.name);
                    assert_eq!(f.kills(i, wave32), h59::kills(i, wave32), "+{:#x} {} kills", i.at, i.name);
                }
            }
        };
        for wave32 in [false, true] {
            check(wave32);
            h59::with_precise(|| check(wave32));
        }
        let plain = memo.fact(0, true) as *const super::Fact;
        let precise = h59::with_precise(|| memo.fact(0, true) as *const super::Fact);
        assert_ne!(plain, precise, "each mode keeps its own facts");
        assert_ne!(plain, memo.fact(0, false) as *const super::Fact);
    }

    #[test]
    fn a_dead_way_whose_value_is_seen_is_refused() {
        for (else_s20, tail) in [
            (ELSE0, vec![0x7E000241u32]),
            (0xBE9404C1, MASKED.to_vec()),
            (0xBE94040C, MASKED.to_vec()),
        ] {
            let w = shape(else_s20, &tail);
            let e = ps(&w).err().unwrap_or_else(|| panic!("translated: {else_s20:x}"));
            assert!(e.contains(" holds "), "{e}");
        }
    }
}


use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_FREE, MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_GUARD, VirtualQuery};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Owner {
    TitlePhysical,
    TitleAlias,
    TitleVirtual,
    TitleImage,
    TitleAudio,
    RustHeap,
    DxcHeap,
    ImgDxc,
    ImgDriver,
    ImgOurs,
    ImgOther,
    D3dWc,
    MappedFile,
    MappedOther,
    Stacks,
    Walker,
    PrivOther,
}

pub const OWNERS: usize = 17;
pub const NAMES: [&str; OWNERS] = [
    "t_phys", "t_alias", "t_virtual", "t_image", "t_audio", "rust_heap", "dxc_heap", "img_dxc", "img_driver", "img_ours", "img_other", "d3d_wc", "mapped_file", "mapped_other", "stacks", "walker", "priv_other",
];

const PAGE: u64 = 4096;

const SLOTS: usize = 8192;
static BASES: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
const TOMB: usize = 1;
pub static LEARNED: AtomicU64 = AtomicU64::new(0);

fn slot_of(base: usize) -> usize {
    ((base >> 16) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) as usize >> (64 - 13)
}

fn allocation_of(p: usize) -> Option<(usize, u32)> {
    let mut m = MEMORY_BASIC_INFORMATION { BaseAddress: std::ptr::null_mut(), AllocationBase: std::ptr::null_mut(), AllocationProtect: 0, PartitionId: 0, RegionSize: 0, State: 0, Protect: 0, Type: 0 };
    let n = unsafe { VirtualQuery(p as *const _, &mut m, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
    (n != 0).then_some((m.AllocationBase as usize, m.State))
}

pub fn learn(p: usize, owner: Owner) {
    if p == 0 {
        return;
    }
    if let Some((base, _)) = allocation_of(p) {
        learn_base(base, owner);
    }
}

pub fn learn_base(base: usize, owner: Owner) {
    if base == 0 {
        return;
    }
    let value = base | (owner as usize + 2);
    let start = slot_of(base);
    let mut free = None;
    for k in 0..SLOTS {
        let i = (start + k) % SLOTS;
        let v = BASES[i].load(Relaxed);
        if v & !0xFFFF == base {
            if v != value {
                BASES[i].store(value, Relaxed);
            }
            return;
        }
        if v == TOMB && free.is_none() {
            free = Some(i);
        }
        if v == 0 {
            let at = free.unwrap_or(i);
            if BASES[at].compare_exchange(BASES[at].load(Relaxed), value, Relaxed, Relaxed).is_ok() {
                LEARNED.fetch_add(1, Relaxed);
            }
            return;
        }
    }
}

pub fn forget_if_released(base: usize) {
    if base == 0 || allocation_of(base).is_some_and(|(_, state)| state != MEM_FREE) {
        return;
    }
    let start = slot_of(base);
    for k in 0..SLOTS {
        let i = (start + k) % SLOTS;
        let v = BASES[i].load(Relaxed);
        if v == 0 {
            return;
        }
        if v & !0xFFFF == base {
            BASES[i].store(TOMB, Relaxed);
            return;
        }
    }
}

pub fn forget_owner(owner: Owner) {
    let tag = owner as usize + 2;
    for s in &BASES {
        let v = s.load(Relaxed);
        if v > TOMB && v & 0xFFFF == tag {
            let _ = s.compare_exchange(v, TOMB, Relaxed, Relaxed);
        }
    }
}

pub fn base_of(p: usize) -> usize {
    allocation_of(p).map_or(0, |a| a.0)
}

fn learned() -> std::collections::HashMap<usize, Owner> {
    let mut m = std::collections::HashMap::new();
    for s in &BASES {
        let v = s.load(Relaxed);
        if v > TOMB {
            let o = match (v & 0xFFFF) - 2 {
                x if x == Owner::RustHeap as usize => Owner::RustHeap,
                _ => Owner::DxcHeap,
            };
            m.insert(v & !0xFFFF, o);
        }
    }
    m
}

static RANGES: std::sync::OnceLock<fn() -> Vec<(usize, usize, Owner)>> = std::sync::OnceLock::new();

pub fn set_ranges(f: fn() -> Vec<(usize, usize, Owner)>) {
    let _ = RANGES.set(f);
}

#[derive(Clone, Debug, Default)]
pub struct Walk {
    pub bytes: [u64; OWNERS],
    pub pages: u64,
    pub shared: u64,
    pub ws_before: u64,
    pub ws_after: u64,
    pub ms: f64,
    pub title_zero: u64,
    pub zero_checked: bool,
}

impl Walk {
    pub fn get(&self, o: Owner) -> u64 {
        self.bytes[o as usize]
    }
    pub fn total(&self) -> u64 {
        self.bytes.iter().sum()
    }
    pub fn title(&self) -> u64 {
        [Owner::TitlePhysical, Owner::TitleVirtual, Owner::TitleImage, Owner::TitleAudio].iter().map(|o| self.get(*o)).sum()
    }
}

fn working_set_size() -> u64 {
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut pm = PROCESS_MEMORY_COUNTERS { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    unsafe {
        let _ = K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pm, pm.cb);
    }
    pm.WorkingSetSize as u64
}

struct Buffer {
    p: *mut usize,
    bytes: usize,
}

impl Buffer {
    fn new(bytes: usize) -> Option<Buffer> {
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let p = unsafe { VirtualAlloc(std::ptr::null(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as *mut usize;
        (!p.is_null()).then_some(Buffer { p, bytes })
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
        unsafe { VirtualFree(self.p.cast(), 0, MEM_RELEASE) };
    }
}

fn list() -> Option<(Buffer, usize)> {
    use windows::Win32::System::ProcessStatus::K32QueryWorkingSet;
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut entries = (working_set_size() / PAGE) as usize + (1 << 16);
    for _ in 0..4 {
        let bytes = ((entries + entries / 64 + 4096) * 8).next_multiple_of(65536);
        let buf = Buffer::new(bytes)?;
        let ok = unsafe { K32QueryWorkingSet(GetCurrentProcess(), buf.p.cast(), bytes as u32) }.as_bool();
        let n = unsafe { buf.p.read() };
        if ok && n + 1 <= bytes / 8 {
            return Some((buf, n));
        }
        entries = n.max(entries) + entries / 4;
    }
    None
}

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
    section: usize,
    offset: u64,
    owner: Owner,
}

fn find(spans: &[Span], va: usize) -> Option<&Span> {
    let i = spans.partition_point(|s| s.start <= va);
    (i > 0).then(|| &spans[i - 1]).filter(|s| va < s.end)
}

fn module_owner(base: usize) -> Owner {
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut name = [0u16; 520];
    let n = unsafe { GetModuleFileNameW(base as _, name.as_mut_ptr(), name.len() as u32) } as usize;
    let name = String::from_utf16_lossy(&name[..n]).to_ascii_lowercase();
    let file = name.rsplit('\\').next().unwrap_or("");
    if file.starts_with("dxcompiler") || file.starts_with("dxil") {
        Owner::ImgDxc
    } else if file.starts_with("blackbebe") {
        Owner::ImgOurs
    } else if file.starts_with("d3d12") || file.starts_with("dxgi") || file.starts_with("d3d11") || file.starts_with("d3d10warp") || file.starts_with("nv") || file.starts_with("amd") || file.starts_with("atiu") || file.starts_with("igd") || file.starts_with("igc") || file.starts_with("dxcore") || name.contains("\\driverstore\\") {
        Owner::ImgDriver
    } else {
        Owner::ImgOther
    }
}

fn mapped_owner(base: usize) -> Owner {
    use windows::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut name = [0u16; 260];
    let n = unsafe { K32GetMappedFileNameW(GetCurrentProcess(), base as *const _, &mut name) };
    if n == 0 { Owner::MappedOther } else { Owner::MappedFile }
}

fn holds_guard(base: usize) -> bool {
    let mut at = base;
    for _ in 0..64 {
        let mut m = MEMORY_BASIC_INFORMATION { BaseAddress: std::ptr::null_mut(), AllocationBase: std::ptr::null_mut(), AllocationProtect: 0, PartitionId: 0, RegionSize: 0, State: 0, Protect: 0, Type: 0 };
        if unsafe { VirtualQuery(at as *const _, &mut m, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 || m.AllocationBase as usize != base {
            return false;
        }
        if m.State == MEM_COMMIT && m.Protect & PAGE_GUARD != 0 {
            return true;
        }
        at = m.BaseAddress as usize + m.RegionSize;
    }
    false
}

const ZERO_CHUNK: usize = 1 << 20;

fn zero_pages(start: usize, len: usize, buf: &mut Option<Buffer>) -> u64 {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let Some(b) = buf.as_ref() else { return 0 };
    let mut done = 0u64;
    let mut read = 0usize;
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), start as *const _, b.p.cast(), len.min(ZERO_CHUNK), &mut read) } != 0;
    if !ok {
        return 0;
    }
    let words = unsafe { std::slice::from_raw_parts(b.p as *const u64, read / 8) };
    for page in words.chunks_exact(PAGE as usize / 8) {
        if page.iter().all(|w| *w == 0) {
            done += PAGE;
        }
    }
    done
}

pub fn walk() -> Option<Walk> {
    walk_with(false)
}

pub fn walk_with(zeros: bool) -> Option<Walk> {
    let t = std::time::Instant::now();
    let mut spans: Vec<Span> = Vec::new();
    for v in bb_xmem::physical::view_spans() {
        spans.push(Span { start: v.va, end: v.va + v.len, section: v.section, offset: v.offset, owner: Owner::TitlePhysical });
    }
    let mut regions: Vec<Span> = bb_xmem::regions().iter().map(|r| Span { start: r.base, end: r.base + r.size, section: 0, offset: 0, owner: Owner::TitleVirtual }).collect();
    regions.extend(bb_xmem::title_virtualalloc().into_iter().map(|(b, s)| Span { start: b, end: b + s, section: 0, offset: 0, owner: Owner::TitleVirtual }));
    let mut named: Vec<Span> = RANGES.get().map(|f| f()).unwrap_or_default().into_iter().map(|(s, l, o)| Span { start: s, end: s + l, section: 0, offset: 0, owner: o }).collect();
    spans.sort_by_key(|s| s.start);
    regions.sort_by_key(|s| s.start);
    named.sort_by_key(|s| s.start);
    let mut seen: std::collections::HashMap<usize, Vec<u64>> = std::collections::HashMap::new();
    let section_pages: std::collections::HashMap<usize, u64> = bb_xmem::physical::view_spans().iter().map(|v| (v.section, v.section_bytes / PAGE)).collect();
    let heaps = learned();

    let ws_before = working_set_size();
    let (buf, n) = list()?;
    let ws_after = working_set_size();
    let pages = unsafe { std::slice::from_raw_parts_mut(buf.p.add(1), n) };
    for e in pages.iter_mut() {
        *e = (*e & !0xFFF) | ((*e >> 8) & 1);
    }
    pages.sort_unstable();
    let walker = (buf.p as usize, buf.p as usize + buf.bytes);

    let mut w = Walk { pages: n as u64, ws_before, ws_after, ..Default::default() };
    let mut region: (usize, usize, Owner) = (0, 0, Owner::PrivOther);
    let mut by_alloc: std::collections::HashMap<usize, Owner> = std::collections::HashMap::new();
    let mut title_run: Option<(usize, usize)> = None;
    let mut zbuf = if zeros { Buffer::new(ZERO_CHUNK) } else { None };
    let zeros = zeros && zbuf.is_some();
    for &e in pages.iter() {
        let va = e & !0xFFF;
        if e & 1 != 0 {
            w.shared += 1;
        }
        let owner = if let Some(s) = find(&spans, va) {
            let page = ((s.offset + (va - s.start) as u64) / PAGE) as usize;
            let bits = seen.entry(s.section).or_insert_with(|| vec![0u64; (section_pages.get(&s.section).copied().unwrap_or(0) as usize).div_ceil(64).max(1)]);
            let (word, bit) = (page / 64, page % 64);
            if word >= bits.len() {
                bits.resize(word + 1, 0);
            }
            if bits[word] >> bit & 1 != 0 {
                Owner::TitleAlias
            } else {
                bits[word] |= 1 << bit;
                Owner::TitlePhysical
            }
        } else if find(&regions, va).is_some() {
            Owner::TitleVirtual
        } else if let Some(s) = find(&named, va) {
            s.owner
        } else if va >= walker.0 && va < walker.1 {
            Owner::Walker
        } else if va >= region.0 && va < region.1 {
            region.2
        } else {
            let mut m = MEMORY_BASIC_INFORMATION { BaseAddress: std::ptr::null_mut(), AllocationBase: std::ptr::null_mut(), AllocationProtect: 0, PartitionId: 0, RegionSize: 0, State: 0, Protect: 0, Type: 0 };
            let ok = unsafe { VirtualQuery(va as *const _, &mut m, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) } != 0;
            let base = m.AllocationBase as usize;
            let o = if !ok {
                Owner::PrivOther
            } else if let Some(h) = heaps.get(&base) {
                *h
            } else if m.Type == MEM_IMAGE {
                *by_alloc.entry(base).or_insert_with(|| module_owner(base))
            } else if m.Protect & 0x400 != 0 {
                Owner::D3dWc
            } else if m.Type == MEM_MAPPED {
                *by_alloc.entry(base).or_insert_with(|| mapped_owner(base))
            } else if m.Type == MEM_PRIVATE {
                *by_alloc.entry(base).or_insert_with(|| if holds_guard(base) { Owner::Stacks } else { Owner::PrivOther })
            } else {
                Owner::PrivOther
            };
            if ok {
                region = (m.BaseAddress as usize, m.BaseAddress as usize + m.RegionSize, o);
            }
            o
        };
        w.bytes[owner as usize] += PAGE;
        if zeros && matches!(owner, Owner::TitlePhysical | Owner::TitleVirtual) {
            match title_run.as_mut() {
                Some((start, len)) if *start + *len == va && *len < ZERO_CHUNK => *len += PAGE as usize,
                _ => {
                    if let Some((s0, l0)) = title_run.take() {
                        w.title_zero += zero_pages(s0, l0, &mut zbuf);
                    }
                    title_run = Some((va, PAGE as usize));
                }
            }
        }
    }
    if let Some((s0, l0)) = title_run.take() {
        w.title_zero += zero_pages(s0, l0, &mut zbuf);
    }
    w.zero_checked = zeros;
    drop(buf);
    w.ms = t.elapsed().as_secs_f64() * 1000.0;
    Some(w)
}

static LAST: std::sync::Mutex<Option<(f64, Walk)>> = std::sync::Mutex::new(None);

pub fn last() -> Option<(f64, Walk)> {
    LAST.lock().unwrap().clone()
}

pub fn header() -> String {
    let mut h = String::from("walk_at_s walk_ws_mb");
    for n in NAMES {
        h += " ";
        h += n;
        h += "_mb";
    }
    h += " walk_ms t_zero_mb";
    h
}

pub fn columns(last: Option<&(f64, Walk)>) -> String {
    let Some((at, w)) = last else {
        return std::iter::repeat_n("-", OWNERS + 4).collect::<Vec<_>>().join(" ");
    };
    let mut s = format!("{at:.1} {}", (w.pages * PAGE) >> 20);
    for b in w.bytes {
        s += &format!(" {}", b >> 20);
    }
    s += &format!(" {:.0}", w.ms);
    if w.zero_checked {
        s += &format!(" {}", w.title_zero >> 20);
    } else {
        s += " -";
    }
    s
}

pub fn describe(w: &Walk) -> String {
    let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
    let mut parts: Vec<(u64, &str)> = w.bytes.iter().copied().zip(NAMES).filter(|(b, _)| *b >= 1 << 20).collect();
    parts.sort_by_key(|p| std::cmp::Reverse(p.0));
    let list: Vec<String> = parts.iter().map(|(b, n)| format!("{n} {:.2}", gb(*b))).collect();
    format!(
        "working set by owner: {}{:.2} GB in the list (counter {:.2}-{:.2} GB; {:.2} GB shared with other processes); title {:.2} GB (+{:.2} GB the same physical pages at a second address), ours/PC side {:.2} GB; GB by owner: {}; walked in {:.0} ms",
        if w.zero_checked { format!("title pages resident but all zeros {:.2} GB; ", gb(w.title_zero)) } else { String::new() },
        gb(w.pages * PAGE),
        gb(w.ws_before),
        gb(w.ws_after),
        gb(w.shared * PAGE),
        gb(w.title()),
        gb(w.get(Owner::TitleAlias)),
        gb(w.total() - w.title() - w.get(Owner::TitleAlias)),
        list.join(", "),
        w.ms
    )
}

pub fn start(started: std::time::Instant) {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let secs = std::env::var("BLACKBEBE_WS_WALK_SECS").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(5);
    if secs == 0 || STARTED.swap(true, Relaxed) {
        return;
    }
    let _ = std::thread::Builder::new().name("blackbebe working-set walk".into()).spawn(move || {
        let mut last_ws = 0u64;
        let mut n = 0u64;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            let frame = crate::present::PRESENTS.load(Relaxed);
            let ws = working_set_size();
            if frame >= 5000 && ws.abs_diff(last_ws) < 512 << 20 {
                continue;
            }
            n += 1;
            if let Some(w) = walk_with(n % 3 == 1) {
                last_ws = ws;
                crate::warn(format_args!("frame {frame}: {}; heap allocations learned {}", describe(&w), LEARNED.load(Relaxed)));
                *LAST.lock().unwrap() = Some((started.elapsed().as_secs_f64(), w));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_walk_sums_to_the_working_set_and_names_owners() {
        crate::alone("wsmap::tests::walk_alone");
    }

    #[test]
    #[ignore = "invoked by the test above in a process of its own: it walks the whole working set"]
    fn walk_alone() {
        use bb_xmem::physical::{XMemAllocatePhysicalPages, XMemMapPhysicalPages};
        use bb_xmem::{MEM_64K_PAGES, XMEM_CPU, XMEM_MAPPABLE, XMemVirtualAlloc};
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const MB: usize = 1 << 20;
        let touch = |p: *mut u8, n: usize| {
            for i in (0..n).step_by(4096) {
                unsafe { p.add(i).write_volatile(1) };
            }
        };
        unsafe {
            let v = XMemVirtualAlloc(std::ptr::null_mut(), 24 * MB, MEM_RESERVE | MEM_COMMIT, XMEM_CPU, PAGE_READWRITE) as *mut u8;
            assert!(!v.is_null());
            touch(v, 24 * MB);
            let mut pages = [0usize; 256];
            let mut count = 256usize;
            assert_eq!(XMemAllocatePhysicalPages(0, &mut count, pages.as_mut_ptr()), 1);
            let a = XMemVirtualAlloc(std::ptr::null_mut(), 16 * MB, MEM_64K_PAGES | MEM_RESERVE, XMEM_CPU | XMEM_MAPPABLE, PAGE_READWRITE);
            let b = XMemVirtualAlloc(std::ptr::null_mut(), 16 * MB, MEM_64K_PAGES | MEM_RESERVE, XMEM_CPU | XMEM_MAPPABLE, PAGE_READWRITE);
            assert_eq!(XMemMapPhysicalPages(a, 256, pages.as_ptr()), a);
            assert_eq!(XMemMapPhysicalPages(b, 256, pages.as_ptr()), b);
            touch(a as *mut u8, 16 * MB);
            touch(b as *mut u8, 16 * MB);
            let h = VirtualAlloc(std::ptr::null(), 20 * MB, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as *mut u8;
            touch(h, 20 * MB);
            learn(h as usize + 5 * MB, Owner::RustHeap);
            let o = VirtualAlloc(std::ptr::null(), 12 * MB, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as *mut u8;
            touch(o, 12 * MB);

            let z = XMemVirtualAlloc(std::ptr::null_mut(), 8 * MB, MEM_RESERVE | MEM_COMMIT, XMEM_CPU, PAGE_READWRITE) as *mut u8;
            let mut sum = 0u64;
            for i in (0..8 * MB).step_by(4096) {
                sum += z.add(i).read_volatile() as u64;
            }
            assert_eq!(sum, 0);
            let w = walk_with(true).expect("walk");
            assert!(w.zero_checked && w.title_zero >= (8 * MB) as u64, "zero pages {}", w.title_zero);
            assert!(w.title_zero < (9 * MB) as u64, "written pages are not zero: {}", w.title_zero);
            println!("{}", describe(&w));
            let total = w.total();
            assert_eq!(total, w.pages * PAGE, "every page has one owner");
            let (lo, hi) = (w.ws_before.min(w.ws_after), w.ws_before.max(w.ws_after));
            assert!(total + (4 << 20) >= lo && total <= hi + (4 << 20), "list {total} vs counter {lo}..{hi}");
            assert!(w.get(Owner::TitleVirtual) >= (24 * MB) as u64, "title virtual {}", w.get(Owner::TitleVirtual));
            assert!(w.get(Owner::TitlePhysical) >= (16 * MB) as u64 && w.get(Owner::TitlePhysical) < (17 * MB) as u64, "phys {}", w.get(Owner::TitlePhysical));
            assert!(w.get(Owner::TitleAlias) >= (16 * MB) as u64, "alias {}", w.get(Owner::TitleAlias));
            assert!(w.get(Owner::RustHeap) >= (20 * MB) as u64, "learned {}", w.get(Owner::RustHeap));
            assert!(w.get(Owner::PrivOther) >= (12 * MB) as u64);
            assert!(w.get(Owner::Stacks) > 0, "this thread's stack");
            assert!(w.get(Owner::ImgOther) + w.get(Owner::ImgDriver) > 0, "system DLLs");
            println!("walk of {} MB took {:.1} ms", total >> 20, w.ms);
            let base = h as usize;
            windows_sys::Win32::System::Memory::VirtualFree(h.cast(), 0, windows_sys::Win32::System::Memory::MEM_RELEASE);
            forget_if_released(base);
            assert!(!learned().contains_key(&base));
        }
    }
}

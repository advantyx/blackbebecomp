
use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D::Dxc::{CLSID_DxcCompiler, DxcBuffer, IDxcBlob, IDxcCompiler3, IDxcResult};
use windows::core::{HSTRING, Interface, PCWSTR};

const SDK: &str = r"C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64";

fn load() -> Result<(), String> {
    static LOADED: OnceLock<Result<(), String>> = OnceLock::new();
    LOADED
        .get_or_init(|| {
            let dir = std::env::var("BLACKBEBE_DXC_DIR").unwrap_or_else(|_| SDK.to_owned());
            for dll in ["dxil.dll", "dxcompiler.dll"] {
                let path = HSTRING::from(format!("{dir}\\{dll}"));
                if unsafe { windows::Win32::System::LibraryLoader::LoadLibraryW(&path) }.is_err() {
                    return Err(format!("{dll} not found in {dir} (the Windows SDK's shader compiler)"));
                }
            }
            Ok(())
        })
        .clone()
}

fn cache_dir() -> Option<&'static std::path::PathBuf> {
    static DIR: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if std::env::var_os("BLACKBEBE_DXIL_CACHE").is_some_and(|v| v == "0") {
            return None;
        }
        let d = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Blackbebe").join("dxil-cache");
        std::fs::create_dir_all(&d).ok()?;
        Some(d)
    })
    .as_ref()
}

fn compiler_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let dir = std::env::var("BLACKBEBE_DXC_DIR").unwrap_or_else(|_| SDK.to_owned());
        match std::fs::metadata(format!(r"{dir}\dxcompiler.dll")) {
            Ok(m) => format!("{}:{:?}", m.len(), m.modified().ok()),
            Err(_) => "unknown".into(),
        }
    })
}

fn hash(seed: u64, parts: &[&[u8]]) -> u64 {
    let mut h = seed;
    for p in parts {
        for &b in *p {
            h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
        h = (h ^ 0xff).wrapping_mul(0x100_0000_01b3);
    }
    h
}

const MAGIC: &[u8; 8] = b"BBDXIL1\0";

mod cache;

pub static HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static MISSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn compile(source: &str, profile: &str) -> Result<Vec<u8>, String> {
    let guarded;
    let source = if source.contains("bb_loop_cut") {
        let id = hash(0x9e37_79b9_7f4a_7c15, &[source.as_bytes()]) as u32;
        crate::trace(format_args!("a shader with loop guards: id {id:#010x} ({profile})"));
        guarded = format!("#define BB_ID {id:#x}u\n{source}");
        guarded.as_str()
    } else {
        source
    };
    use std::sync::atomic::Ordering::Relaxed;
    let id = compiler_id();
    let parts: [&[u8]; 3] = [id.as_bytes(), profile.as_bytes(), source.as_bytes()];
    let file = cache_dir().map(|d| d.join(format!("{:016x}{:016x}-{profile}.bin", hash(0xcbf2_9ce4_8422_2325, &parts), hash(0x6c62_272e_07bb_0142, &parts))));
    if let Some(f) = &file {
        if let Ok(bytes) = std::fs::read(f) {
            let n = source.len();
            if bytes.len() > 16 + n && &bytes[..8] == MAGIC && u64::from_le_bytes(bytes[8..16].try_into().unwrap()) == n as u64 && &bytes[16..16 + n] == source.as_bytes() {
                HITS.fetch_add(1, Relaxed);
                return Ok(bytes[16 + n..].to_vec());
            }
        }
    }
    MISSES.fetch_add(1, Relaxed);
    let _t = crate::timing::timed(crate::timing::DXC);
    let dxil = compile_bounded(source, profile, file.clone())?;
    if let Some(f) = &file {
        cache::write(f, source, &dxil);
    }
    Ok(dxil)
}

std::thread_local! {
    pub static WAIT_FULLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub static URGENT: std::cell::RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> = const { std::cell::RefCell::new(None) };
}

const URGENT_EXTRA: usize = 2;

pub fn urgently<T>(f: impl FnOnce() -> T) -> T {
    let was = URGENT.with(|u| u.replace(Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)))));
    let r = f();
    URGENT.with(|u| *u.borrow_mut() = was);
    r
}

pub static URGENT_TURNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
pub static FAKE_DELAY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static FRAME_WAIT: std::sync::Mutex<(u64, u64)> = std::sync::Mutex::new((u64::MAX, 0));

fn frame_budget_ms() -> u64 {
    static B: OnceLock<u64> = OnceLock::new();
    *B.get_or_init(|| std::env::var("BLACKBEBE_DXC_FRAME_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(40))
}

struct Turn;
static TURNS: (std::sync::Mutex<usize>, std::sync::Condvar) = (std::sync::Mutex::new(0), std::sync::Condvar::new());
static WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn turns() -> (usize, usize) {
    (*TURNS.0.lock().unwrap(), WAITING.load(std::sync::atomic::Ordering::Relaxed))
}

impl Turn {
    fn take(urgent: &std::sync::Mutex<Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>>) -> Turn {
        use std::sync::atomic::Ordering::Relaxed;
        static MAX: OnceLock<usize> = OnceLock::new();
        let max = *MAX.get_or_init(|| std::env::var("BLACKBEBE_DXC_THREADS").ok().and_then(|v| v.parse().ok()).filter(|n| *n > 0).unwrap_or(8));
        WAITING.fetch_add(1, Relaxed);
        let mut held = false;
        let mut running = TURNS.0.lock().unwrap();
        let limit = || {
            let allowed = crate::memwatch::compiles_allowed(max);
            if allowed > 0 && urgent.lock().unwrap().iter().any(|f| f.load(Relaxed)) { allowed + URGENT_EXTRA } else { allowed }
        };
        while *running >= limit() {
            if crate::memwatch::low() && !held {
                held = true;
                crate::memwatch::COMPILES_HELD.fetch_add(1, Relaxed);
            }
            running = TURNS.1.wait_timeout(running, std::time::Duration::from_millis(50)).unwrap().0;
        }
        if *running >= crate::memwatch::compiles_allowed(max) {
            URGENT_TURNS.fetch_add(1, Relaxed);
        }
        *running += 1;
        WAITING.fetch_sub(1, Relaxed);
        Turn
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut running = TURNS.0.lock().unwrap();
        *running -= 1;
        if *running == 0 {
            ownheap::idle();
        }
        drop(running);
        TURNS.1.notify_one();
    }
}

pub mod ownheap {
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};
    use windows::core::{GUID, HRESULT, Interface};
    use windows_sys::Win32::System::Memory::{HeapAlloc, HeapCompact, HeapCreate, HeapDestroy, HeapFree, HeapReAlloc, HeapSize};

    static HEAP: AtomicUsize = AtomicUsize::new(0);
    pub static LIVE_BLOCKS: AtomicI64 = AtomicI64::new(0);
    pub static LIVE_BYTES: AtomicI64 = AtomicI64::new(0);
    pub static PEAK_BYTES: AtomicI64 = AtomicI64::new(0);
    pub static DESTROYED: AtomicU64 = AtomicU64::new(0);
    pub static COMPACTED: AtomicU64 = AtomicU64::new(0);
    static MAKE: Mutex<()> = Mutex::new(());

    fn heap() -> usize {
        let h = HEAP.load(Relaxed);
        if h != 0 {
            return h;
        }
        let _g = MAKE.lock().unwrap();
        let h = HEAP.load(Relaxed);
        if h != 0 {
            return h;
        }
        let h = unsafe { HeapCreate(0, 0, 0) } as usize;
        crate::wsmap::learn(h, crate::wsmap::Owner::DxcHeap);
        HEAP.store(h, Relaxed);
        h
    }

    fn learn(p: *mut c_void, size: usize) {
        if !p.is_null() && (size >= 256 << 10 || ((p as usize >> 4) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58 == 0) {
            crate::wsmap::learn(p as usize, crate::wsmap::Owner::DxcHeap);
        }
    }

    fn held(delta_blocks: i64, delta_bytes: i64) {
        LIVE_BLOCKS.fetch_add(delta_blocks, Relaxed);
        let now = LIVE_BYTES.fetch_add(delta_bytes, Relaxed) + delta_bytes;
        PEAK_BYTES.fetch_max(now, Relaxed);
    }

    #[repr(C)]
    struct Vtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        alloc: unsafe extern "system" fn(*mut c_void, usize) -> *mut c_void,
        realloc: unsafe extern "system" fn(*mut c_void, *mut c_void, usize) -> *mut c_void,
        free: unsafe extern "system" fn(*mut c_void, *mut c_void),
        get_size: unsafe extern "system" fn(*mut c_void, *mut c_void) -> usize,
        did_alloc: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
        heap_minimize: unsafe extern "system" fn(*mut c_void),
    }
    #[repr(C)]
    struct Object {
        vtbl: &'static Vtbl,
    }
    unsafe impl Sync for Object {}
    const IID_IMALLOC: GUID = GUID::from_u128(0x00000002_0000_0000_c000_000000000046);
    const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);

    unsafe extern "system" fn query_interface(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return HRESULT(0x8000_4003u32 as i32);
        }
        unsafe {
            if !iid.is_null() && (*iid == IID_IMALLOC || *iid == IID_IUNKNOWN) {
                *out = this;
                return HRESULT(0);
            }
            *out = std::ptr::null_mut();
        }
        HRESULT(0x8000_4002u32 as i32)
    }
    unsafe extern "system" fn add_ref(_: *mut c_void) -> u32 {
        2
    }
    unsafe extern "system" fn release(_: *mut c_void) -> u32 {
        1
    }
    unsafe extern "system" fn alloc(_: *mut c_void, cb: usize) -> *mut c_void {
        let p = unsafe { HeapAlloc(heap() as _, 0, cb.max(1)) };
        if !p.is_null() {
            held(1, cb as i64);
            learn(p, cb);
        }
        p
    }
    unsafe extern "system" fn free(_: *mut c_void, p: *mut c_void) {
        if p.is_null() {
            return;
        }
        let h = heap() as _;
        unsafe {
            let size = HeapSize(h, 0, p);
            let base = if size >= 256 << 10 { crate::wsmap::base_of(p as usize) } else { 0 };
            HeapFree(h, 0, p);
            if base != 0 {
                crate::wsmap::forget_if_released(base);
            }
            held(-1, -(size as i64));
        }
    }
    unsafe extern "system" fn realloc(this: *mut c_void, p: *mut c_void, cb: usize) -> *mut c_void {
        unsafe {
            if p.is_null() {
                return alloc(this, cb);
            }
            if cb == 0 {
                free(this, p);
                return std::ptr::null_mut();
            }
            let h = heap() as _;
            let old = HeapSize(h, 0, p);
            let q = HeapReAlloc(h, 0, p, cb);
            if !q.is_null() {
                held(0, cb as i64 - old as i64);
                learn(q, cb);
            }
            q
        }
    }
    unsafe extern "system" fn get_size(_: *mut c_void, p: *mut c_void) -> usize {
        if p.is_null() {
            return usize::MAX;
        }
        unsafe { HeapSize(heap() as _, 0, p) }
    }
    unsafe extern "system" fn did_alloc(_: *mut c_void, _: *mut c_void) -> i32 {
        -1
    }
    unsafe extern "system" fn heap_minimize(_: *mut c_void) {
        unsafe { HeapCompact(heap() as _, 0) };
    }
    static VTBL: Vtbl = Vtbl { query_interface, add_ref, release, alloc, realloc, free, get_size, did_alloc, heap_minimize };
    static OBJECT: Object = Object { vtbl: &VTBL };

    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| !std::env::var_os("BLACKBEBE_DXC_OWN_HEAP").is_some_and(|v| v == "0"))
    }

    type Create2 = unsafe extern "system" fn(*const c_void, *const GUID, *const GUID, *mut *mut c_void) -> HRESULT;

    fn create2() -> Option<Create2> {
        static F: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let f = *F.get_or_init(|| {
            use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
            let name: Vec<u16> = "dxcompiler.dll".encode_utf16().chain([0]).collect();
            unsafe {
                let m = GetModuleHandleW(name.as_ptr());
                if m.is_null() {
                    return 0;
                }
                GetProcAddress(m, c"DxcCreateInstance2".as_ptr().cast()).map_or(0, |f| f as usize)
            }
        });
        (f != 0).then(|| unsafe { std::mem::transmute::<usize, Create2>(f) })
    }

    pub fn create() -> Option<Result<windows::Win32::Graphics::Direct3D::Dxc::IDxcCompiler3, String>> {
        use windows::Win32::Graphics::Direct3D::Dxc::{CLSID_DxcCompiler, IDxcCompiler3};
        if !on() {
            return None;
        }
        let f = create2()?;
        let mut out = std::ptr::null_mut();
        let hr = unsafe { f(&OBJECT as *const Object as *const c_void, &CLSID_DxcCompiler, &IDxcCompiler3::IID, &mut out) };
        if hr.is_err() || out.is_null() {
            return Some(Err(format!("DxcCreateInstance2: {hr:?}")));
        }
        Some(Ok(unsafe { IDxcCompiler3::from_raw(out) }))
    }

    pub fn idle() {
        let h = HEAP.load(Relaxed);
        if h == 0 {
            return;
        }
        if LIVE_BLOCKS.load(Relaxed) == 0 {
            let _g = MAKE.lock().unwrap();
            HEAP.store(0, Relaxed);
            unsafe { HeapDestroy(h as _) };
            crate::wsmap::forget_owner(crate::wsmap::Owner::DxcHeap);
            LIVE_BYTES.store(0, Relaxed);
            DESTROYED.fetch_add(1, Relaxed);
        } else {
            unsafe { HeapCompact(h as _, 0) };
            COMPACTED.fetch_add(1, Relaxed);
        }
    }
}

pub const PENDING: &str = "compiling (still running";

fn compile_bounded(source: &str, profile: &str, file: Option<std::path::PathBuf>) -> Result<Vec<u8>, String> {
    use std::collections::HashMap;
    use std::sync::{Arc, Condvar, Mutex};
    type Urgency = Arc<Mutex<Vec<Arc<std::sync::atomic::AtomicBool>>>>;
    type Slot = Arc<(Mutex<Option<Result<Vec<u8>, String>>>, Condvar, Urgency)>;
    let urgency = URGENT.with(|u| u.borrow().clone());
    static RUNNING: Mutex<Option<HashMap<u64, Slot>>> = Mutex::new(None);
    let key = hash(0x5555_5555_5555_5555, &[profile.as_bytes(), source.as_bytes()]);
    let mut wait = std::time::Duration::from_millis(std::env::var("BLACKBEBE_DXC_WAIT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000));
    let frame = crate::present::PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
    let budget = frame_budget_ms();
    let spent = {
        let mut g = FRAME_WAIT.lock().unwrap();
        if g.0 != frame {
            *g = (frame, 0);
        }
        g.1
    };
    wait = wait.min(std::time::Duration::from_millis(budget.saturating_sub(spent)));
    let background = WAIT_FULLY.with(|w| w.get());
    if background {
        wait = std::time::Duration::from_secs(300);
    }
    let slot = {
        let mut running = RUNNING.lock().unwrap();
        let m = running.get_or_insert_with(HashMap::new);
        match m.get(&key) {
            Some(s) => {
                if !background {
                    wait = std::time::Duration::ZERO;
                }
                if let Some(u) = &urgency {
                    s.2.lock().unwrap().push(u.clone());
                }
                s.clone()
            }
            None => {
                let s: Slot = Arc::new((Mutex::new(None), Condvar::new(), Arc::new(Mutex::new(urgency.iter().cloned().collect()))));
                m.insert(key, s.clone());
                let (src, prof, out) = (source.to_owned(), profile.to_owned(), s.clone());
                std::thread::Builder::new()
                    .name("blackbebe dxc".into())
                    .spawn(move || {
                        let _turn = Turn::take(&out.2);
                        #[cfg(test)]
                        std::thread::sleep(std::time::Duration::from_millis(FAKE_DELAY_MS.load(std::sync::atomic::Ordering::Relaxed)));
                        let t = std::time::Instant::now();
                        let r = compile_now(&src, &prof);
                        let took = t.elapsed();
                        if took.as_secs_f64() > 1.0 {
                            crate::warn(format_args!("dxc took {:.1} s for a {prof} shader of {} lines ({} bytes){}", took.as_secs_f64(), src.lines().count(), src.len(), if r.is_ok() { "" } else { ", and failed" }));
                        }
                        if let (Ok(d), Some(f)) = (&r, &file) {
                            cache::write(f, &src, d);
                        }
                        *out.0.lock().unwrap() = Some(r);
                        out.1.notify_all();
                    })
                    .map_err(|e| format!("no thread for dxc: {e}"))?;
                s
            }
        }
    };
    let (lock, cv, _) = &*slot;
    let waited = std::time::Instant::now();
    let got = crate::draw::lend_pso_turn(|| cv.wait_timeout_while(lock.lock().unwrap(), wait, |r| r.is_none()).unwrap().0.clone());
    if !wait.is_zero() && !background {
        let mut f = FRAME_WAIT.lock().unwrap();
        if f.0 == frame {
            f.1 += waited.elapsed().as_millis() as u64;
        }
    }
    match got {
        Some(r) => {
            if let Some(m) = RUNNING.lock().unwrap().as_mut() {
                m.remove(&key);
            }
            r
        }
        None => Err(format!("{PENDING} after {} ms; skipped for now)", wait.as_millis())),
    }
}

fn create_instance() -> Result<IDxcCompiler3, String> {
    use std::ffi::c_void;
    use windows::core::{GUID, HRESULT};
    type Create = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
    static F: OnceLock<usize> = OnceLock::new();
    let f = *F.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let name: Vec<u16> = "dxcompiler.dll".encode_utf16().chain([0]).collect();
        unsafe {
            let m = GetModuleHandleW(name.as_ptr());
            if m.is_null() {
                return 0;
            }
            GetProcAddress(m, c"DxcCreateInstance".as_ptr().cast()).map_or(0, |f| f as usize)
        }
    });
    if f == 0 {
        return Err("DxcCreateInstance was not found in the loaded dxcompiler.dll".to_owned());
    }
    let mut out = std::ptr::null_mut();
    let hr = unsafe { std::mem::transmute::<usize, Create>(f)(&CLSID_DxcCompiler, &IDxcCompiler3::IID, &mut out) };
    if hr.is_err() || out.is_null() {
        return Err(format!("DxcCreateInstance: {hr:?}"));
    }
    Ok(unsafe { IDxcCompiler3::from_raw(out) })
}

fn compile_now(source: &str, profile: &str) -> Result<Vec<u8>, String> {
    load()?;
    unsafe {
        let compiler: IDxcCompiler3 = match ownheap::create() {
            Some(c) => c?,
            None => create_instance()?,
        };
        let args: Vec<HSTRING> = ["-E", "main", "-T", profile, "-O3", "-HV", "2021"].iter().map(|a| HSTRING::from(*a)).collect();
        let argp: Vec<PCWSTR> = args.iter().map(|a| PCWSTR(a.as_ptr())).collect();
        let buffer = DxcBuffer { Ptr: source.as_ptr() as *const _, Size: source.len(), Encoding: 65001 };
        let result: IDxcResult = compiler.Compile(&buffer, Some(&argp), None).map_err(|e| format!("Compile: {e}"))?;
        let status = result.GetStatus().map_err(|e| format!("GetStatus: {e}"))?;
        if status.is_err() {
            let messages = result
                .GetErrorBuffer()
                .ok()
                .map(|b| {
                    let p = b.GetBufferPointer() as *const u8;
                    String::from_utf8_lossy(std::slice::from_raw_parts(p, b.GetBufferSize())).into_owned()
                })
                .unwrap_or_default();
            return Err(format!("{status:?}: {messages}"));
        }
        let blob: IDxcBlob = result.GetResult().map_err(|e| format!("GetResult: {e}"))?;
        let p = blob.GetBufferPointer() as *const u8;
        let _ = blob.cast::<IDxcBlob>();
        Ok(std::slice::from_raw_parts(p, blob.GetBufferSize()).to_vec())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cache_returns_the_same_dxil_only_for_the_same_source() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::atomic::Ordering::Relaxed;
        super::WAIT_FULLY.with(|w| w.set(true));
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let a = format!("// cache test {stamp}\nRWByteAddressBuffer o : register(u0);\n[numthreads(1,1,1)] void main() {{ o.Store(0, 7u); }}\n");
        let b = a.replace("7u", "8u");
        let (h0, m0) = (super::HITS.load(Relaxed), super::MISSES.load(Relaxed));
        let first = super::compile(&a, "cs_6_6").expect("compiles");
        let again = super::compile(&a, "cs_6_6").expect("compiles");
        assert_eq!(first, again, "the cached DXIL is what dxc made");
        let other = super::compile(&b, "cs_6_6").expect("compiles");
        assert_ne!(first, other, "a changed source is compiled, not taken from the cache");
        assert_eq!(super::MISSES.load(Relaxed) - m0, 2, "two sources, two compiles");
        assert_eq!(super::HITS.load(Relaxed) - h0, 1, "the repeat came from the disk");
    }

    #[test]
    fn title_thread_compile_returns_within_budget() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::atomic::Ordering::Relaxed;
        let _reset = Reset;
        super::FAKE_DELAY_MS.store(1500, Relaxed);
        super::WAIT_FULLY.with(|w| w.set(false));
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let src = format!("// h103 budget {stamp}\nRWByteAddressBuffer o : register(u0);\n[numthreads(1,1,1)] void main() {{ o.Store(0, 9u); }}\n");
        let t = std::time::Instant::now();
        let r = super::compile(&src, "cs_6_6");
        let took = t.elapsed().as_millis();
        assert!(matches!(&r, Err(e) if e.starts_with(super::PENDING)), "skipped for now: {r:?}");
        assert!(took < 300, "the title thread came back in {took} ms (frame budget {} ms)", super::frame_budget_ms());
        let t = std::time::Instant::now();
        loop {
            match super::compile(&src, "cs_6_6") {
                Ok(d) => {
                    assert!(!d.is_empty());
                    break;
                }
                Err(e) => assert!(e.starts_with(super::PENDING), "{e}"),
            }
            assert!(t.elapsed().as_secs() < 30, "the background compile finished");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            super::FAKE_DELAY_MS.store(0, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[test]
    fn urgent_compile_skips_the_queue() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::atomic::Ordering::Relaxed;
        let _reset = Reset;
        super::FAKE_DELAY_MS.store(2000, Relaxed);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let max = std::env::var("BLACKBEBE_DXC_THREADS").ok().and_then(|v| v.parse().ok()).filter(|n: &usize| *n > 0).unwrap_or(8);
        let fillers: Vec<_> = (0..2 * max)
            .map(|i| {
                let s = format!("// h103 filler {stamp} {i}\nRWByteAddressBuffer o : register(u0);\n[numthreads(1,1,1)] void main() {{ o.Store(0, {i}u); }}\n");
                std::thread::spawn(move || {
                    super::WAIT_FULLY.with(|w| w.set(true));
                    super::compile(&s, "cs_6_6").map(|_| ())
                })
            })
            .collect();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let u0 = super::URGENT_TURNS.load(Relaxed);
        let src = format!("// h103 urgent {stamp}\nRWByteAddressBuffer o : register(u0);\n[numthreads(1,1,1)] void main() {{ o.Store(0, 5u); }}\n");
        let t = std::time::Instant::now();
        super::WAIT_FULLY.with(|w| w.set(true));
        let r = super::urgently(|| super::compile(&src, "cs_6_6"));
        let took = t.elapsed().as_millis();
        r.expect("compiles");
        assert!(took < 3500, "the urgent compile took {took} ms");
        assert!(super::URGENT_TURNS.load(Relaxed) > u0, "it took an urgent turn");
        for f in fillers {
            f.join().unwrap().expect("filler compiles");
        }
    }
}

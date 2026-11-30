use std::path::PathBuf;

fn sdk_dir() -> PathBuf {
    PathBuf::from(std::env::var("BLACKBEBE_DXC_DIR").unwrap_or_else(|_| r"C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64".to_owned()))
}

fn imported_dlls() -> Vec<String> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as *const u8;
        let u32_at = |rva: usize| (base.add(rva) as *const u32).read_unaligned() as usize;
        let nt = u32_at(0x3c);
        assert_eq!(u32_at(nt), 0x4550, "PE signature");
        let optional = nt + 4 + 20;
        assert_eq!((base.add(optional) as *const u16).read_unaligned(), 0x20b, "PE32+");
        let mut at = u32_at(optional + 112 + 8);
        let mut names = Vec::new();
        while at != 0 {
            let name = u32_at(at + 12);
            if name == 0 && u32_at(at) == 0 && u32_at(at + 16) == 0 {
                break;
            }
            names.push(std::ffi::CStr::from_ptr(base.add(name).cast()).to_string_lossy().to_ascii_lowercase());
            at += 20;
        }
        names
    }
}

#[test]
fn the_compiler_is_not_a_load_time_import() {
    let dlls = imported_dlls();
    assert!(dlls.iter().any(|d| d == "kernel32.dll"), "the import table was read: {dlls:?}");
    assert!(!dlls.iter().any(|d| d == "dxcompiler.dll" || d == "dxil.dll"), "load-time imports: {dlls:?}");
}

#[test]
fn compiles_with_the_compiler_off_the_search_path() {
    if !sdk_dir().join("dxcompiler.dll").exists() {
        eprintln!("skipped: no dxcompiler.dll in {}", sdk_dir().display());
        return;
    }
    let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot")).join("System32");
    for own_heap in ["0", "1"] {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "compile_child", "--nocapture"])
            .env("PATH", &system)
            .env("BLACKBEBE_DXIL_CACHE", "0")
            .env("BLACKBEBE_DXC_OWN_HEAP", own_heap)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "own heap {own_heap}: {} {}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
#[ignore = "invoked by the parent with the compiler off the search path"]
fn compile_child() {
    use bb_d3d12::dxc::{WAIT_FULLY, compile};
    let source = "RWByteAddressBuffer o : register(u0); [numthreads(1,1,1)] void main() { o.Store(0, 7u); }";
    WAIT_FULLY.with(|w| w.set(true));
    let dxil = compile(source, "cs_6_0").expect("synthetic HLSL compiles");
    assert_eq!(&dxil[..4], b"DXBC");
}

use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

#[test]
#[ignore = "invoked by the test below with BLACKBEBE_D3D12_DEBUG=1"]
fn one_error() {
    unsafe {
        let mut dbg: Option<ID3D12Debug> = None;
        if D3D12GetDebugInterface(&mut dbg).is_err() || dbg.is_none() {
            println!("RESULT no debug layer on this PC");
            return;
        }
        dbg.unwrap().EnableDebugLayer();
        let mut dev: Option<ID3D12Device> = None;
        if D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut dev).is_err() {
            println!("RESULT no device");
            return;
        }
        let dev = dev.unwrap();
        bb_d3d12::diagnose::after_device(&dev);
        let desc = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: 0, Height: 1, DepthOrArraySize: 1, MipLevels: 1, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        let made = dev.CreateCommittedResource(&D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer);
        bb_d3d12::diagnose::stored_messages();
        println!("RESULT a buffer of no bytes made {}", made.is_ok());
    }
}

#[test]
fn a_debug_layer_error_is_printed_with_or_without_the_callback() {
    let out = std::process::Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "one_error", "--nocapture", "--test-threads=1"]).env("BLACKBEBE_D3D12_DEBUG", "1").output().expect("the test binary runs itself");
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if stdout.contains("RESULT no debug layer") || stdout.contains("RESULT no device") {
        println!("skipped: {}", stdout.lines().find(|l| l.contains("RESULT")).unwrap_or(""));
        return;
    }
    assert!(stdout.contains("RESULT a buffer of no bytes made false"), "{stdout}{stderr}");
    let line = stderr.lines().find(|l| l.contains("d3d12 debug layer error") && l.contains("CreateCommittedResource"));
    println!("{}", line.unwrap_or("no line"));
    assert!(line.is_some(), "the debug layer's error about a buffer of no bytes was not printed: {stderr}");
}

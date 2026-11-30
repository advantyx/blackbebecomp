
use bb_d3d12::sched::{Op, Work, start_on};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

static DETECTOR: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn device() -> Option<ID3D12Device> {
    let mut dev: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut dev) }.ok()?;
    dev
}

fn queue(dev: &ID3D12Device, t: D3D12_COMMAND_LIST_TYPE) -> ID3D12CommandQueue {
    unsafe { dev.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: t, ..Default::default() }) }.unwrap()
}

fn buffer(dev: &ID3D12Device, bytes: u64) -> ID3D12Resource {
    let h = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut r: Option<ID3D12Resource> = None;
    unsafe { dev.CreateCommittedResource(&h, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut r) }.unwrap();
    r.unwrap()
}

fn copy_lists(dev: &ID3D12Device, t: D3D12_COMMAND_LIST_TYPE, bytes: u64, n: usize) -> Vec<ID3D12GraphicsCommandList> {
    let (a, b) = (buffer(dev, bytes), buffer(dev, bytes));
    let lists = (0..n)
        .map(|_| {
            unsafe {
                let al: ID3D12CommandAllocator = dev.CreateCommandAllocator(t).unwrap();
                let l: ID3D12GraphicsCommandList = dev.CreateCommandList(0, t, &al, None).unwrap();
                l.CopyBufferRegion(&b, 0, &a, 0, bytes);
                l.Close().unwrap();
                std::mem::forget(al);
                l
            }
        })
        .collect();
    std::mem::forget((a, b));
    lists
}

fn drain(w: &bb_d3d12::sched::Worker) {
    let (s, r) = std::sync::mpsc::channel();
    w.send(Work::Then(Box::new(move || {
        let _ = s.send(());
    })));
    r.recv_timeout(Duration::from_secs(30)).expect("the worker drained");
}

fn part(text: &str, name: &str) -> (u64, f64, u64, f64) {
    let at = text.find(&format!("{name} #")).unwrap_or_else(|| panic!("no part for {name} in: {text}"));
    let p = text[at..].split("; ").next().unwrap();
    let num = |after: &str| -> f64 {
        let i = p.find(after).unwrap_or_else(|| panic!("no '{after}' in {p}")) + after.len();
        p[i..].split(|c: char| !(c.is_ascii_digit() || c == '.')).next().unwrap().parse().unwrap()
    };
    (num(": ") as u64, num("idle "), num(" ms in ") as u64, num("largest "))
}

#[test]
fn gaps_match_the_sleeps() {
    let _one = DETECTOR.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dev) = device() else {
        println!("skipped: no device");
        return;
    };
    const SLEEP_MS: u64 = 8;
    const ROUNDS: usize = 40;
    bb_d3d12::gpugaps::set_enabled(std::env::var_os("H84_OFF").is_none());
    for (t, name) in [(D3D12_COMMAND_LIST_TYPE_DIRECT, "gaps direct"), (D3D12_COMMAND_LIST_TYPE_COMPUTE, "gaps compute"), (D3D12_COMMAND_LIST_TYPE_COPY, "gaps copy")] {
        let q = queue(&dev, t);
        let w = start_on(name, q, &dev);
        let lists = copy_lists(&dev, t, std::env::var("H84_BYTES").ok().and_then(|v| v.parse().ok()).unwrap_or(1 << 20), 4);
        drain(&w);
        let _ = bb_d3d12::gpugaps::report_text(1);
        let started = Instant::now();
        for i in 0..ROUNDS {
            w.send(Work::Ops(vec![Op::Pc(lists[i % lists.len()].clone())]));
            let t0 = Instant::now();
            std::thread::sleep(Duration::from_millis(std::env::var("H84_SLEEP").ok().and_then(|v| v.parse().ok()).unwrap_or(SLEEP_MS)));
            if i < 3 {
                println!("  round {i}: slept {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
            }
        }
        w.send(Work::Ops(vec![Op::Pc(lists[0].clone())]));
        let before = started.elapsed().as_secs_f64() * 1000.0;
        drain(&w);
        println!("  rounds {before:.0} ms, drain {:.0} ms", started.elapsed().as_secs_f64() * 1000.0 - before);
        let wall = started.elapsed().as_secs_f64() * 1000.0;
        let text = bb_d3d12::gpugaps::report_text(ROUNDS as u64);
        println!("{name}: {wall:.0} ms wall\n  {text}");
        if text.contains("no timed submissions") && t == D3D12_COMMAND_LIST_TYPE_COPY {
            println!("  (copy queue not timed on this card)");
            continue;
        }
        let (timed, idle, gaps, largest) = part(&text, name);
        assert!(timed >= ROUNDS as u64 - 1, "{text}");
        assert!(gaps >= ROUNDS as u64 - 2, "one gap per pause: {text}");
        let per = idle / gaps as f64;
        assert!(per > SLEEP_MS as f64 * 0.6 && per < SLEEP_MS as f64 * 3.0, "{per:.2} ms a gap: {text}");
        assert!(largest >= per, "{text}");
        assert!(text.contains("idle on every queue"), "{text}");
    }
}

#[test]
fn cost_per_submission() {
    let _one = DETECTOR.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dev) = device() else {
        println!("skipped: no device");
        return;
    };
    const N: usize = 3000;
    let t = D3D12_COMMAND_LIST_TYPE_DIRECT;
    let lists = copy_lists(&dev, t, 256, 8);
    let mut per = [0f64; 2];
    for (i, on) in [false, true, false, true].into_iter().enumerate() {
        bb_d3d12::gpugaps::set_enabled(on);
        let name = format!("cost {} {i}", if on { "on" } else { "off" });
        let w = start_on(&name, queue(&dev, t), &dev);
        drain(&w);
        let _ = bb_d3d12::gpugaps::report_text(1);
        let started = Instant::now();
        for k in 0..N {
            w.send(Work::Ops(vec![Op::Pc(lists[k % lists.len()].clone())]));
        }
        drain(&w);
        let us = started.elapsed().as_secs_f64() * 1e6 / N as f64;
        let text = bb_d3d12::gpugaps::report_text(N as u64);
        println!("{name}: {us:.2} us a submission (send to GPU done, worker and card)\n  {text}");
        if i >= 2 {
            per[on as usize] = us;
        }
    }
    bb_d3d12::gpugaps::set_enabled(true);
    println!("detector cost: {:.2} us a submission ({:.2} off, {:.2} on)", per[1] - per[0], per[0], per[1]);
}

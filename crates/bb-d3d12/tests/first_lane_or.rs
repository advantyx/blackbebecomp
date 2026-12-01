use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

const VS: &str = "float4 main(uint v : SV_VertexID) : SV_Position { return float4(float2((v << 1u) & 2u, v & 2u) * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0); }\n";
const LANE: &str = "uint first_lane(uint4 b) { return b.x != 0u ? firstbitlow(b.x) : (b.y != 0u ? 32u + firstbitlow(b.y) : 0u); }\n";
const QUAD: &str = "bool quad_any(bool b) { uint u = b ? 1u : 0u; return (u | QuadReadAcrossX(u) | QuadReadAcrossY(u) | QuadReadAcrossDiagonal(u)) != 0u; }\n";
const READ: &str = "WaveReadLaneAt(v, lane)";
const ORED: &str = "((b.x | b.y) != 0u ? WaveActiveBitOr(WaveGetLaneIndex() == lane ? v : 0u) : WaveReadLaneAt(v, 0u))";
const SIDE: u32 = 64;

fn both_forms(mask: &str) -> String {
    format!(
        "{LANE}float4 main(float4 pos : SV_Position) : SV_Target0 {{\n    uint v = uint(pos.x) + 1000u * uint(pos.y) + 1u;\n    bool ex = {mask};\n    uint4 b = WaveActiveBallot(ex);\n    uint lane = first_lane(b);\n    uint read = {READ};\n    uint ored = {ORED};\n    return float4(float(read), float(ored), read == ored ? 1.0 : 0.0, float(v));\n}}\n"
    )
}

fn after_a_quad_test(form: &str) -> String {
    format!(
        "{LANE}{QUAD}float4 main(float4 pos : SV_Position) : SV_Target0 {{\n    uint v = uint(pos.x) + 1000u * uint(pos.y) + 1u;\n    bool ex = quad_any((uint(pos.x) % 3u) != 0u);\n    uint4 b = WaveActiveBallot(ex);\n    uint lane = first_lane(b);\n    uint s = {form};\n    return float4(float(s), 0.0, 0.0, 1.0);\n}}\n"
    )
}

struct Rig {
    dev: ID3D12Device,
    root: ID3D12RootSignature,
}

fn rig() -> Option<Rig> {
    bb_d3d12::dxc::WAIT_FULLY.with(|w| w.set(true));
    unsafe {
        let mut dev: Option<ID3D12Device> = None;
        if D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut dev).is_err() {
            println!("skipped: no device");
            return None;
        }
        let dev = dev?;
        let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
            Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
            Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 { Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 { NumParameters: 0, pParameters: std::ptr::null(), NumStaticSamplers: 0, pStaticSamplers: std::ptr::null(), Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE } },
        };
        let mut blob = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).ok()?;
        let blob = blob?;
        let root: ID3D12RootSignature = dev.CreateRootSignature(0, std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())).ok()?;
        Some(Rig { dev, root })
    }
}

fn pipeline(rig: &Rig, ps: &str) -> windows::core::Result<ID3D12PipelineState> {
    let vs = bb_d3d12::dxc::compile(VS, "vs_6_6").expect("the vertex shader compiles");
    let ps = bb_d3d12::dxc::compile(ps, "ps_6_6").unwrap_or_else(|e| panic!("the pixel shader compiles: {e}\n{ps}"));
    let code = |b: &Vec<u8>| D3D12_SHADER_BYTECODE { pShaderBytecode: b.as_ptr() as *const _, BytecodeLength: b.len() };
    let mut formats = [DXGI_FORMAT_UNKNOWN; 8];
    formats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT;
    let mut blend = D3D12_BLEND_DESC::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 0xF;
    let pd = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        pRootSignature: std::mem::ManuallyDrop::new(Some(rig.root.clone())),
        VS: code(&vs),
        PS: code(&ps),
        BlendState: blend,
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, DepthClipEnable: true.into(), ..Default::default() },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        RTVFormats: formats,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let pso = unsafe { rig.dev.CreateGraphicsPipelineState(&pd) };
    drop(std::mem::ManuallyDrop::into_inner(pd.pRootSignature));
    pso
}

fn draw(rig: &Rig, pso: &ID3D12PipelineState) -> Vec<[f32; 4]> {
    unsafe {
        let dev = &rig.dev;
        let queue: ID3D12CommandQueue = dev.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
        let td = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: SIDE as u64, Height: SIDE, DepthOrArraySize: 1, MipLevels: 1, Format: DXGI_FORMAT_R32G32B32A32_FLOAT, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, ..Default::default() };
        let mut target: Option<ID3D12Resource> = None;
        dev.CreateCommittedResource(&D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }, D3D12_HEAP_FLAG_NONE, &td, D3D12_RESOURCE_STATE_RENDER_TARGET, None, &mut target).unwrap();
        let target = target.unwrap();
        let mut fp = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut total = 0u64;
        dev.GetCopyableFootprints(&td, 0, 1, 0, Some(&mut fp), None, None, Some(&mut total));
        let bd = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: total, Height: 1, DepthOrArraySize: 1, MipLevels: 1, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..Default::default() };
        let mut back: Option<ID3D12Resource> = None;
        dev.CreateCommittedResource(&D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() }, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back).unwrap();
        let back = back.unwrap();
        let heap: ID3D12DescriptorHeap = dev.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() }).unwrap();
        let rtv = heap.GetCPUDescriptorHandleForHeapStart();
        dev.CreateRenderTargetView(&target, None, rtv);
        let alloc: ID3D12CommandAllocator = dev.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = dev.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).unwrap();
        list.SetGraphicsRootSignature(&rig.root);
        list.SetPipelineState(pso);
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.ClearRenderTargetView(rtv, &[-1.0, -2.0, -3.0, -4.0], None);
        list.RSSetViewports(&[D3D12_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: SIDE as f32, Height: SIDE as f32, MinDepth: 0.0, MaxDepth: 1.0 }]);
        list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: SIDE as i32, bottom: SIDE as i32 }]);
        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list.DrawInstanced(3, 1, 0, 0);
        list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER { pResource: std::mem::transmute_copy(&target), Subresource: 0, StateBefore: D3D12_RESOURCE_STATE_RENDER_TARGET, StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE }) },
        }]);
        let src = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::transmute_copy(&target), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 } };
        let dst = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::transmute_copy(&back), Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: fp } };
        list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        list.Close().expect("the list closes");
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default()).unwrap();
        let mut p = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p)).unwrap();
        let mut out = Vec::with_capacity((SIDE * SIDE) as usize);
        for y in 0..SIDE as usize {
            let row = (p as *const u8).add(fp.Offset as usize + y * fp.Footprint.RowPitch as usize) as *const [f32; 4];
            for x in 0..SIDE as usize {
                out.push(row.add(x).read_unaligned());
            }
        }
        back.Unmap(0, None);
        out
    }
}

#[test]
fn the_or_of_the_first_lane_is_what_the_lane_read_gives() {
    let Some(rig) = rig() else { return };
    for mask in ["(uint(pos.x) % 3u) != 0u", "((uint(pos.x) + uint(pos.y)) & 1u) != 0u", "uint(pos.y) > 40u", "false"] {
        let pso = pipeline(&rig, &both_forms(mask)).unwrap_or_else(|e| panic!("mask {mask}: the PC refused the pipeline: {e}"));
        let px = draw(&rig, &pso);
        let differ = px.iter().filter(|p| p[2] != 1.0 || p[0] != p[1]).count();
        let from_another = px.iter().filter(|p| p[0] != p[3]).count();
        println!("mask {mask}: {} pixels, {differ} where the two forms differ, {from_another} that read another pixel's value", px.len());
        assert!(px.iter().all(|p| p[3] >= 1.0), "mask {mask}: every pixel was drawn");
        assert_eq!(differ, 0, "mask {mask}");
        if mask != "false" {
            assert!(from_another > 0, "mask {mask}: no pixel read another lane, so the test showed nothing");
        }
    }
}

fn child(form: &str) -> String {
    let out = std::process::Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "one_form", "--nocapture", "--test-threads=1"]).env("BB_FIRST_LANE_FORM", form).output().expect("the test binary runs itself");
    let text = String::from_utf8_lossy(&out.stdout);
    match text.lines().find_map(|l| l.find("RESULT ").map(|i| l[i + 7..].to_string())) {
        Some(r) => r,
        None if text.contains("asking the driver") => format!("the process ended inside CreateGraphicsPipelineState (exit {:#x})", out.status.code().unwrap_or(0)),
        None => format!("no result (exit {:?})", out.status.code()),
    }
}

#[test]
#[ignore = "invoked by the test below: a driver may end the process here"]
fn one_form() {
    let Ok(form) = std::env::var("BB_FIRST_LANE_FORM") else { return };
    let Some(rig) = rig() else {
        println!("RESULT skipped");
        return;
    };
    let ps = after_a_quad_test(if form == "read" { READ } else { ORED });
    let _ = bb_d3d12::dxc::compile(&ps, "ps_6_6").unwrap_or_else(|e| panic!("{e}"));
    println!("asking the driver");
    match pipeline(&rig, &ps) {
        Ok(_) => println!("RESULT made"),
        Err(e) => println!("RESULT refused: {e}"),
    }
}

#[test]
fn a_first_lane_read_after_a_quad_test_makes_a_pipeline() {
    let read = child("read");
    println!("WaveReadLaneAt at the first lane of a mask widened to quads: {read}");
    let ored = child("or");
    println!("the OR of that one lane: {ored}");
    assert!(ored == "made" || ored == "skipped", "{ored}");
}

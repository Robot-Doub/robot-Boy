//! A picture of ours over what is shown: premultiplied RGBA, the size of
//! the swap chain's buffers, drawn over them right before each present,
//! after the title's picture and the second plane. Another crate makes it
//! ([`show`], [`hide`]); this one sends it to the card only when it
//! changed, and draws it while it is shown.
//!
//! The picture can come with a box to clear ([`show`]'s `mask`): inside it
//! what was there is replaced, row by row, by the blend of the pixels just
//! left and just right of it, so a text of the title's over a smooth
//! background goes and the background stays.
//!
//! It also reads a column of what is shown back ([`sample_column`],
//! [`sampled`]): the brightness of each pixel of it, a few frames late, for
//! code of ours that finds where a menu of the title's has its selection.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{PCSTR, s};

use crate::host::{Host, HostList, transition};

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0, numDescriptors=2), visibility=SHADER_VISIBILITY_PIXEL)"
Texture2D<float4> over : register(t0);
Texture2D<float4> shown : register(t1);
cbuffer Box : register(b0) { uint4 mask; uint2 screen; uint2 size; };
[RootSignature(RS)]
float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
[RootSignature(RS)]
float4 ps(float4 at : SV_Position) : SV_Target {
    int2 p = int2(at.xy);
    float4 o = over.Load(int3(int2(at.xy * float2(size) / float2(screen)), 0));
    if (mask.z > mask.x + 1 && p.x >= (int)mask.x && p.x < (int)mask.z && p.y >= (int)mask.y && p.y < (int)mask.w) {
        float3 left = 0, right = 0;
        for (int k = 1; k <= 4; k++) {
            left += shown.Load(int3(max((int)mask.x - k, 0), p.y, 0)).rgb;
            right += shown.Load(int3(min((int)mask.z - 1 + k, (int)screen.x - 1), p.y, 0)).rgb;
        }
        float t = (at.x - mask.x) / (float)(mask.z - mask.x);
        float3 back = lerp(left, right, t) / 4;
        return float4(o.rgb + back * (1 - o.a), 1);
    }
    return o;
}
"#;

/// A picture to show.
struct Picture {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    mask: [u32; 4],
}

/// What [`show`] and [`hide`] leave for the presenting thread.
struct Wanted {
    /// Counts the pictures; 0: none yet.
    generation: u64,
    picture: Option<Arc<Picture>>,
}

static WANTED: Mutex<Wanted> = Mutex::new(Wanted { generation: 0, picture: None });

/// The size of the buffers presented last, width in the high half.
static PRESENTED: AtomicU64 = AtomicU64::new(0);

/// The column asked for (x, first row, end row, in pixels of the presented
/// buffers), and the brightness of its pixels read last (0 to 255, top
/// first) with the number of the present they were read at.
static COLUMN: Mutex<Option<(u32, u32, u32)>> = Mutex::new(None);
static SAMPLED: Mutex<Option<(u64, Vec<u8>)>> = Mutex::new(None);

/// Reads that column of every picture from now on (`None`: none).
pub fn sample_column(column: Option<(u32, u32, u32)>) {
    let mut asked = COLUMN.lock().unwrap_or_else(PoisonError::into_inner);
    if *asked != column {
        *asked = column;
        *SAMPLED.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// The column's brightness read last, and the present it was read at.
pub fn sampled() -> Option<(u64, Vec<u8>)> {
    SAMPLED.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Read-back buffers taken in turn: one is read when its turn comes again,
/// that many presents later, long after the card wrote it.
const READ_BACKS: usize = 6;

/// One pixel's brightness, the largest of its colours, in `format`.
fn brightness(format: DXGI_FORMAT, pixel: &[u8]) -> u8 {
    match format {
        DXGI_FORMAT_R10G10B10A2_UNORM | DXGI_FORMAT_R10G10B10A2_TYPELESS => {
            let v = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
            ((v & 0x3ff).max((v >> 10) & 0x3ff).max((v >> 20) & 0x3ff) >> 2) as u8
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS => {
            let half = |k: usize| {
                let h = u16::from_le_bytes([pixel[k], pixel[k + 1]]);
                let (exp, frac) = (i32::from((h >> 10) & 0x1f), f32::from(h & 0x3ff));
                if h & 0x8000 != 0 || exp == 0 { 0.0 } else { (1.0 + frac / 1024.0) * 2f32.powi(exp - 15) }
            };
            (half(0).max(half(2)).max(half(4)).clamp(0.0, 1.0) * 255.0) as u8
        }
        _ => pixel[0].max(pixel[1]).max(pixel[2]),
    }
}

fn pixel_bytes(format: DXGI_FORMAT) -> u32 {
    match format {
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS => 8,
        _ => 4,
    }
}

/// The read-backs of a column: buffers, mapped, and what each holds (the
/// present, the rows, the format) once written.
struct ReadBacks {
    buffers: Vec<(ID3D12Resource, *const u8, Option<(u64, u32, DXGI_FORMAT)>)>,
    rows: u32,
    presents: u64,
}

impl ReadBacks {
    fn new(host: &Host, rows: u32) -> Option<ReadBacks> {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(rows) * 256,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffers = Vec::new();
        for _ in 0..READ_BACKS {
            let mut made: Option<ID3D12Resource> = None;
            let mut mapped = std::ptr::null_mut();
            // SAFETY: plain creation of a read-back buffer, mapped for as long
            // as it lives (allowed for read-back heaps).
            unsafe {
                host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made).ok()?;
                made.as_ref()?.Map(0, None, Some(&mut mapped)).ok()?;
            }
            buffers.push((made?, mapped as *const u8, None));
        }
        Some(ReadBacks { buffers, rows, presents: 0 })
    }
}

/// Shows `pixels` (premultiplied RGBA, `width` by `height`, top row
/// first) over every picture from the next present on, until [`hide`] or
/// the next call. `mask`: a box of the screen (left, top, right, bottom,
/// in pixels of the presented buffers) to clear first; an empty one clears
/// nothing.
pub fn show(pixels: Vec<u8>, width: u32, height: u32, mask: [u32; 4]) {
    if width == 0 || height == 0 || pixels.len() != width as usize * height as usize * 4 {
        tracing::warn!(width, height, bytes = pixels.len(), "overlay: a picture of the wrong size, not shown");
        return;
    }
    let mut wanted = WANTED.lock().unwrap_or_else(PoisonError::into_inner);
    wanted.generation += 1;
    wanted.picture = Some(Arc::new(Picture { pixels, width, height, mask }));
}

/// Shows nothing over the title's pictures any more.
pub fn hide() {
    let mut wanted = WANTED.lock().unwrap_or_else(PoisonError::into_inner);
    if wanted.picture.is_some() {
        wanted.generation += 1;
        wanted.picture = None;
    }
}

/// The size of the buffers presented last (1920 by 1080 before the first).
pub fn presented_size() -> (u32, u32) {
    let both = PRESENTED.load(Ordering::Relaxed);
    if both == 0 { (1920, 1080) } else { ((both >> 32) as u32, both as u32) }
}

/// Upload buffers taken in turn: the card copies out of one while the next
/// picture goes into another.
const UPLOADS: usize = 3;
/// A new picture goes to the card at most this often: by then the copy out
/// of the upload buffer it is written into has long run.
const EVERY: Duration = Duration::from_millis(60);

/// The card's side of one picture size.
struct Textures {
    width: u32,
    height: u32,
    /// The swap chain's format and size the copy of the screen is made for.
    back: (DXGI_FORMAT, u32, u32),
    over: ID3D12Resource,
    copy_of_back: ID3D12Resource,
    views: ID3D12DescriptorHeap,
    pitch: u32,
    uploads: Vec<(ID3D12Resource, *mut u8)>,
    turn: usize,
}

/// The presenter's drawer of the picture.
pub(crate) struct Drawer {
    read_backs: Option<ReadBacks>,
    pipeline: Option<(DXGI_FORMAT, ID3D12RootSignature, ID3D12PipelineState)>,
    textures: Option<Textures>,
    /// The generation on the card, and its picture's box.
    sent: u64,
    mask: [u32; 4],
    /// A picture is on the card and shown.
    showing: bool,
    last_upload: Option<Instant>,
    failed: bool,
}

// SAFETY: free-threaded D3D12 objects, and upload memory only written by the
// presenting thread, under the presenter's lock.
unsafe impl Send for Drawer {}

fn compile(entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; the out pointers
    // are ours.
    let done = unsafe {
        D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("overlay"), None, None, entry, target, 0, 0, &mut code, Some(&mut errors))
    };
    if let Err(e) = done {
        let text = errors.map(|b| {
            // SAFETY: the blob's own bytes.
            let bytes = unsafe { std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()) };
            String::from_utf8_lossy(bytes).into_owned()
        });
        tracing::warn!(error = %e, compiler = text.as_deref().unwrap_or(""), "overlay: shader not compiled");
        return Err(e);
    }
    code.ok_or_else(windows::core::Error::empty)
}

fn pipeline(host: &Host, format: DXGI_FORMAT) -> windows::core::Result<(ID3D12RootSignature, ID3D12PipelineState)> {
    let (vs, ps) = (compile(s!("vs"), s!("vs_5_1"))?, compile(s!("ps"), s!("ps_5_1"))?);
    // SAFETY: the blobs' own bytes, alive through the calls.
    unsafe {
        let bytes = |b: &ID3DBlob| std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize());
        let root: ID3D12RootSignature = host.device.CreateRootSignature(0, bytes(&vs))?;
        let code = |b: &ID3DBlob| D3D12_SHADER_BYTECODE { pShaderBytecode: b.GetBufferPointer(), BytecodeLength: b.GetBufferSize() };
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            VS: code(&vs),
            PS: code(&ps),
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        desc.RTVFormats[0] = format;
        // Premultiplied: what the picture covers, then what shows through.
        let target = &mut desc.BlendState.RenderTarget[0];
        target.BlendEnable = true.into();
        target.SrcBlend = D3D12_BLEND_ONE;
        target.DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
        target.BlendOp = D3D12_BLEND_OP_ADD;
        target.SrcBlendAlpha = D3D12_BLEND_ONE;
        target.DestBlendAlpha = D3D12_BLEND_INV_SRC_ALPHA;
        target.BlendOpAlpha = D3D12_BLEND_OP_ADD;
        target.LogicOp = D3D12_LOGIC_OP_NOOP;
        target.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        let pso = host.device.CreateGraphicsPipelineState(&desc)?;
        Ok((root, pso))
    }
}

fn texture(host: &Host, width: u32, height: u32, format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a texture.
    unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).ok()? };
    made
}

/// A format the swap chain's buffers can be read as, for the copy of the
/// screen.
fn readable(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        other => other,
    }
}

impl Textures {
    fn new(host: &Host, (width, height): (u32, u32), back: (DXGI_FORMAT, u32, u32)) -> Option<Textures> {
        let over = texture(host, width, height, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)?;
        let copy_of_back = texture(host, back.1, back.2, back.0, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)?;
        let pitch = (width * 4).next_multiple_of(256);
        let uploads = (0..UPLOADS).map(|_| host.upload_buffer(u64::from(pitch) * u64::from(height))).collect::<Option<Vec<_>>>()?;
        // SAFETY: a heap of our own and views of our live textures in it.
        unsafe {
            let views: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 2,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()?;
            let step = host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let start = views.GetCPUDescriptorHandleForHeapStart();
            for (i, (resource, format)) in [(&over, DXGI_FORMAT_R8G8B8A8_UNORM), (&copy_of_back, readable(back.0))].into_iter().enumerate() {
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: format,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
                };
                host.device.CreateShaderResourceView(Some(resource), Some(&desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + i * step });
            }
            Some(Textures { width, height, back, over, copy_of_back, views, pitch, uploads, turn: 0 })
        }
    }
}

impl Drawer {
    /// The column asked for ([`sample_column`]): the read-back written
    /// [`READ_BACKS`] presents ago is read, then this picture's column is
    /// copied into it. `back` is in the state to be copied into, and left so.
    fn read_column(&mut self, host: &Host, list: &HostList, back: &ID3D12Resource, (width, height): (u32, u32), format: DXGI_FORMAT) {
        let asked = *COLUMN.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((x, top, bottom)) = asked.filter(|&(x, top, bottom)| x < width && top < bottom && bottom <= height) else {
            return;
        };
        let rows = bottom - top;
        if self.read_backs.as_ref().is_none_or(|r| r.rows < rows) {
            // (What the card may still write stays: a column grows once or twice in a run.)
            std::mem::forget(self.read_backs.take());
            self.read_backs = ReadBacks::new(host, rows);
        }
        let Some(read_backs) = &mut self.read_backs else { return };
        read_backs.presents += 1;
        let turn = (read_backs.presents % READ_BACKS as u64) as usize;
        let (buffer, mapped, held) = &mut read_backs.buffers[turn];
        if let Some((present, rows, format)) = held.take() {
            let step = pixel_bytes(format) as usize;
            // SAFETY: the mapped buffer of `rows` rows of 256 bytes, written
            // by a copy recorded READ_BACKS presents ago.
            let values = (0..rows as usize)
                .map(|r| unsafe { brightness(format, std::slice::from_raw_parts(mapped.add(r * 256), step)) })
                .collect();
            *SAMPLED.lock().unwrap_or_else(PoisonError::into_inner) = Some((present, values));
        }
        let cmds = &list.list;
        // SAFETY: an open list; the swap chain's buffer in the state the
        // caller says, put back; our live buffer, kept until the list runs.
        unsafe {
            cmds.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&*buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: 1, Height: rows, Depth: 1, RowPitch: 256 },
                    },
                },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let part = D3D12_BOX { left: x, top, front: 0, right: x + 1, bottom, back: 1 };
            cmds.CopyTextureRegion(&to, 0, 0, 0, &from, Some(&part));
            cmds.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST)]);
            list.keep(&*buffer);
        }
        *held = Some((read_backs.presents, rows, format));
    }

    pub(crate) fn new() -> Drawer {
        Drawer { read_backs: None, pipeline: None, textures: None, sent: 0, mask: [0; 4], showing: false, last_upload: None, failed: false }
    }

    /// Records the picture's drawing over `back`, a buffer of the swap chain
    /// of that size and format, in the state to be copied into (and left
    /// so). Nothing while no picture is shown.
    pub(crate) fn draw(&mut self, host: &Host, list: &HostList, back: &ID3D12Resource, (width, height): (u32, u32), format: DXGI_FORMAT) {
        PRESENTED.store((u64::from(width) << 32) | u64::from(height), Ordering::Relaxed);
        self.read_column(host, list, back, (width, height), format);
        if self.failed {
            return;
        }
        // A new picture, at most every `EVERY`.
        let due = self.last_upload.is_none_or(|t| t.elapsed() >= EVERY);
        let fresh = {
            let wanted = WANTED.lock().unwrap_or_else(PoisonError::into_inner);
            (wanted.generation != self.sent && due).then(|| (wanted.generation, wanted.picture.clone()))
        };
        let mut upload = None;
        if let Some((generation, picture)) = fresh {
            self.sent = generation;
            match picture {
                None => self.showing = false,
                Some(picture) => upload = Some(picture),
            }
        }
        if upload.is_none() && !self.showing {
            return;
        }
        // Not the title's: the frame recorder leaves it out.
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        if self.pipeline.as_ref().is_none_or(|p| p.0 != format) {
            match pipeline(host, format) {
                Ok((root, pso)) => self.pipeline = Some((format, root, pso)),
                Err(e) => {
                    tracing::warn!(error = %e, format = format.0, "overlay: no pipeline, nothing drawn over the picture");
                    self.failed = true;
                    return;
                }
            }
        }
        if let Some(picture) = &upload {
            let size = (picture.width, picture.height);
            if self.textures.as_ref().is_none_or(|t| (t.width, t.height, t.back) != (size.0, size.1, (format, width, height))) {
                // (What the card may still read stays: a size changes once or twice in a run.)
                std::mem::forget(self.textures.take());
                self.textures = Textures::new(host, size, (format, width, height));
                if self.textures.is_none() {
                    tracing::warn!(width = size.0, height = size.1, "overlay: no textures, nothing drawn over the picture");
                    self.failed = true;
                    return;
                }
                tracing::info!(width = size.0, height = size.1, screen_width = width, screen_height = height, "overlay: textures made");
            }
        }
        let Some(textures) = &mut self.textures else { return };
        if textures.back != (format, width, height) {
            // The screen changed under a shown picture: wait for the next one.
            self.showing = false;
            return;
        }
        let Some((_, root, pso)) = &self.pipeline else { return };
        let cmds = &list.list;
        // SAFETY: an open list; our live resources, in the states recorded
        // here; the swap chain's buffer in the state the caller says.
        unsafe {
            let mut pre = vec![
                transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(&textures.copy_of_back, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST),
            ];
            if upload.is_some() {
                pre.push(transition(&textures.over, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST));
            }
            cmds.ResourceBarrier(&pre);
            cmds.CopyResource(&textures.copy_of_back, back);
            if let Some(picture) = &upload {
                textures.turn = (textures.turn + 1) % UPLOADS;
                let (buffer, mapped) = &textures.uploads[textures.turn];
                let row = picture.width as usize * 4;
                for y in 0..picture.height as usize {
                    std::ptr::copy_nonoverlapping(picture.pixels.as_ptr().add(y * row), mapped.add(y * textures.pitch as usize), row);
                }
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(buffer),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                                Width: picture.width,
                                Height: picture.height,
                                Depth: 1,
                                RowPitch: textures.pitch,
                            },
                        },
                    },
                };
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&textures.over),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                cmds.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                list.keep(buffer);
                self.mask = picture.mask;
                self.showing = true;
                self.last_upload = Some(Instant::now());
            }
            let mut post = vec![
                transition(&textures.copy_of_back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE),
                transition(back, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET),
            ];
            if upload.is_some() {
                post.push(transition(&textures.over, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE));
            }
            cmds.ResourceBarrier(&post);
            list.keep(&textures.over);
            list.keep(&textures.copy_of_back);
            list.keep(&textures.views);
            let rtv = host.rtv(Some(back), None);
            cmds.OMSetRenderTargets(1, Some(&rtv), false, None);
            cmds.SetDescriptorHeaps(&[Some(textures.views.clone())]);
            cmds.SetGraphicsRootSignature(root);
            cmds.SetPipelineState(pso);
            let mask = self.mask;
            let constants = [mask[0], mask[1], mask[2], mask[3], width, height, textures.width, textures.height];
            cmds.SetGraphicsRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
            cmds.SetGraphicsRootDescriptorTable(1, textures.views.GetGPUDescriptorHandleForHeapStart());
            cmds.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            cmds.RSSetViewports(&[D3D12_VIEWPORT { Width: width as f32, Height: height as f32, MaxDepth: 1.0, ..Default::default() }]);
            cmds.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 }]);
            cmds.DrawInstanced(3, 1, 0, 0);
            cmds.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_DEST)]);
        }
    }
}

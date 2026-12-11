//! Wire meshes (chain-link fences) in DLSS frame generation's frames.
//!
//! Frame generation is given one depth and one motion vector a render pixel. A mesh's wires are thinner than two of
//! them, so through a mesh neighbouring pixels are wire and background in turn, each with its own depth and its own
//! motion, and where the two move apart (a pan past a fence in front of anything farther) the generated frames
//! break up: what is behind the mesh is smeared into the wires, in swirls at the worst, and the wires are blurred.
//! Replayed outside the title on its own captured frames, through the same `nvngx_dlssg.dll`, the motion vectors
//! were right and none of DLSS-G's own inputs helped (dilated vectors made it worse); two things did:
//!
//! - The depth it is given, with the wires taken out of it inside a mesh ([`Context::prepare`]): what is behind the
//!   mesh is then one surface to it and is carried whole. The error behind the wires fell by a third. Done to every
//!   thin thing it broke up cables and palm fronds, so it is done only where thin texels are dense.
//! - The wires put back over its frame ([`Context::redraw`]): they are in both of the title's pictures and move as
//!   one sheet, with a motion the title gives, so each wire pixel of a generated frame is the two pictures' pixels
//!   along that motion. The error on the wires fell by two thirds, and what the depth change cost other thin things
//!   inside a mesh's area was made good.
//!
//! The copies of the title's depth and motion vectors are left as they are (they are not this module's alone): the
//! depth for frame generation is a texture of ours. With the wires redrawn, the redraw changes NGX's generated
//! picture where the wires go, in place (or, where the picture's format cannot be read where it is written, NGX
//! writes its frame into a texture of ours and the redraw writes the picture from it); the picture before is kept
//! in a texture of ours. Where there is a picture without the title's interface (`crate::hudless`) the wires are
//! taken from it and none is drawn where the interface is.
//!
//! The passes at render size are five a frame (four for the depth alone), each working on a tile of texels and
//! those around it in groupshared memory; what they give is what the passes they replaced gave, one neighbourhood
//! step at a time over whole textures, to the bit. The masks between them are a bit a texel.
//!
//! Both are done for NGX's frame generation ([`crate::dlssfg`]'s own present), whose frames are ours to write.
//! Streamline's (`crate::slfg`) makes and shows its frames inside its present and hands none back: it is given the
//! depth, from a list of ours sent before that present ([`Apart`]), and its wires are not redrawn.
//!
//! `LARP_FG_WIRES` (off unless set): `1` turns both on, `depth` the depth only. Off, nothing of this module is made
//! or recorded and frame generation is given what it was before.
//!
//! The shaders are compiled by `D3DCompile` when the first context is made, as `crate::mvfg`'s; a failure there
//! makes no context, said once, and frame generation goes on without this.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::transition;
use crate::mvfg::{read_format, write_format};

const SOURCE: &str = include_str!("fgwires.hlsl");

/// The passes, by the shader's PASS number.
const THIN: usize = 0;
const BOX: usize = 1;
const MESH: usize = 2;
const PICK: usize = 3;
const REDRAW: usize = 4;
const PASSES: usize = 5;

/// The side of the square of texels (or, for the redraw, pixels) each pass's thread group does (`TILE` in the
/// shader). The render-size masks' tiles are a word of them wide.
const TILE: [u32; PASSES] = [32, 32, 32, 16, 8];

/// Descriptors in one pass's table: t0-t6, then u0 to u3.
const SRVS: u32 = 7;
const UAVS: u32 = 4;
const TABLE: u32 = SRVS + UAVS;

/// Tables in our heap, used as a ring: each lasts until its list has run. A frame takes 4, or with the redraw 5
/// and one more for each frame generated to it.
const TABLES: u32 = 512;

/// The constants' 32-bit values (`Constants` in the shader).
const CONSTANTS: u32 = 20;

// The shader's flags.
const F_DEPTH_INVERTED: u32 = 1;
const F_HDR: u32 = 2;
const F_INTERFACE: u32 = 4;
const F_REDRAW: u32 = 8;
const F_IN_PLACE: u32 = 16;

// The box pass's modes.
const DENSITY: u32 = 0;
const LEAST: u32 = 1;

/// The widest square the box and mesh passes count over: texels each side of its middle (`BOX_MOST` in the shader).
const BOX_MOST: i32 = 12;

/// The state our textures are in between the passes that write them: a shader's read outside the pixel stage, which
/// is also what NGX reads its inputs in.
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

/// What is done to DLSS frame generation's frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wanted {
    Nothing,
    /// The depth only.
    Depth,
    /// The depth, and the wires redrawn.
    Both,
}

/// `LARP_FG_WIRES`'s value as what is wanted: nothing unless it asks for it (a value it does not know is warned
/// of and asks for nothing).
fn wanted_of(value: Option<&std::ffi::OsStr>) -> Wanted {
    const WORDS: [&str; 9] = ["0", "off", "false", "no", "1", "on", "true", "yes", "depth"];
    match larp_core::switch::word_in("LARP_FG_WIRES", value, &WORDS) {
        Some("1" | "on" | "true" | "yes") => Wanted::Both,
        Some("depth") => Wanted::Depth,
        _ => Wanted::Nothing,
    }
}

pub(crate) fn wanted() -> Wanted {
    static WANTED: OnceLock<Wanted> = OnceLock::new();
    *WANTED.get_or_init(|| {
        let wanted = wanted_of(std::env::var_os("LARP_FG_WIRES").as_deref());
        match wanted {
            Wanted::Nothing => {}
            Wanted::Depth => tracing::info!("frame generation: wire meshes taken out of its depth, not redrawn (LARP_FG_WIRES=depth)"),
            Wanted::Both => tracing::info!("frame generation: wire meshes taken out of its depth and redrawn on NGX (LARP_FG_WIRES=1)"),
        }
        wanted
    })
}

/// A mesh's area from the thin texels: where more than 15% of the 25x25 texels around are thin (texels each side,
/// what the count is multiplied by, what that must be above); less the parts no 21x21 square fits in (a cable, a
/// railing, a tree's edge are thin and are no mesh); widened by two texels, which with the opening's own widening
/// is one by 25x25.
const DENSE: (i32, f32, f32) = (12, 1.0 / 625.0, 0.15);
const OPENED: i32 = 10;
const WIDENED: i32 = 12;
const _: () = assert!(DENSE.0 <= BOX_MOST && OPENED <= BOX_MOST && WIDENED <= BOX_MOST);

/// The area's edge for the redraw: its mean over 7x7 texels (the shader's square), as what the count is multiplied by.
const FEATHER: f32 = 1.0 / 49.0;

/// The wire motion's blur over 5x5 texels: what a sum of five is multiplied by, along the rows and then the columns.
const SHEET: f32 = 0.2;

/// The time of generated frame `index` (from 1) of `count`, 0 at the picture before and 1 at this one.
pub(crate) fn time_of(index: u32, count: u32) -> f32 {
    index as f32 / (count + 1) as f32
}

/// `Constants` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Constants {
    rsz: [u32; 2],
    vsz: [u32; 2],
    osz: [u32; 2],
    tsz: [u32; 2],
    vscale: [f32; 2],
    near: f32,
    far: f32,
    t: f32,
    flags: u32,
    radius: i32,
    mode: u32,
    scale: f32,
    above: f32,
    feather: f32,
    sheet: f32,
}
const _: () = assert!(size_of::<Constants>() == CONSTANTS as usize * 4);

/// A frame's depth and motion vectors, as [`crate::dlssfg`] has them.
pub(crate) struct Guides<'a> {
    /// Our copies of the title's, in the state of a shader's read outside the pixel stage; left in it.
    pub depth: &'a ID3D12Resource,
    pub vectors: &'a ID3D12Resource,
    /// The part of each in use, and the vectors' scale to pixels of theirs.
    pub render: [u32; 2],
    pub vectors_size: [u32; 2],
    pub vectors_scale: [f32; 2],
    /// The two plane distances, in either order.
    pub planes: [f32; 2],
    pub depth_inverted: bool,
}

/// The root signature, the pipelines and the heap, made once for the run.
struct Shared {
    root: ID3D12RootSignature,
    pipelines: Vec<ID3D12PipelineState>,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

fn shared(device: &ID3D12Device) -> Result<&'static Shared, String> {
    static SHARED: OnceLock<Result<Shared, String>> = OnceLock::new();
    SHARED.get_or_init(|| Shared::new(device)).as_ref().map_err(Clone::clone)
}

/// One pass's code.
fn compile(pass: usize) -> Result<Vec<u8>, String> {
    let source = format!("#define PASS {pass}\n#define TILE {}\n{SOURCE}", TILE[pass]);
    crate::host::compile(&source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
        .map_err(|e| format!("its pass {pass} did not compile ({e})"))
}

impl Shared {
    fn new(device: &ID3D12Device) -> Result<Shared, String> {
        let range = |kind, count, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: count,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, SRVS, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, UAVS, SRVS)];
        let params = [
            crate::host::root_param_constants(0, CONSTANTS),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: ranges.len() as u32,
                        pDescriptorRanges: ranges.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            ..Default::default()
        };
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: the description points at the live parameters, ranges and sampler; the blob's bytes are used
        // before it is dropped; plain heap creation.
        let (root, views) = unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)
                .map_err(|e| format!("its root signature ({e})"))?;
            let blob = blob.ok_or("its root signature (no blob)")?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature =
                device.CreateRootSignature(0, bytes).map_err(|e| format!("its root signature ({e})"))?;
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: TABLE * TABLES,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("its heap ({e})"))?;
            (root, views)
        };
        let started = std::time::Instant::now();
        let mut pipelines = Vec::with_capacity(PASSES);
        for pass in 0..PASSES {
            let code = compile(pass)?;
            // SAFETY: the description points at the live code and root signature through the call.
            let pso = unsafe {
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
            }
            .map_err(|e| format!("its pass {pass}'s pipeline ({e})"))?;
            pipelines.push(pso);
        }
        tracing::info!(ms = started.elapsed().as_millis() as u64, "frame generation: the wire meshes' {PASSES} passes compiled");
        // SAFETY: plain queries of a live heap and device.
        unsafe {
            Ok(Shared {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                root,
                pipelines,
                next: AtomicU32::new(0),
            })
        }
    }

    /// Our heap and root signature on `list`: before the first pass, and again after anything else recorded there.
    fn begin(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: an open list; our heap and root signature, live for the run.
        unsafe {
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&self.root);
        }
    }

    /// Records one pass over `size`: `inputs` at t0 on and `outputs` at u0 on, each with the format it is seen in.
    /// The inputs are in the state of a shader's read, the outputs in that of unordered access.
    fn pass(
        &self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList,
        pass: usize,
        constants: &Constants,
        inputs: &[(&ID3D12Resource, DXGI_FORMAT)],
        outputs: &[(&ID3D12Resource, DXGI_FORMAT)],
        size: [u32; 2],
    ) {
        let slot = self.next.fetch_add(1, Relaxed) % TABLES * TABLE;
        let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((slot + at) * self.step) as usize };
        // A place nothing is bound at holds a null view: what an earlier use of the table left there may be gone.
        for at in 0..SRVS {
            let bound = inputs.get(at as usize);
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: bound.map_or(DXGI_FORMAT_R8_UNORM, |(_, format)| *format),
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
                },
            };
            // SAFETY: a live resource or none, and a slot of our heap.
            unsafe { device.CreateShaderResourceView(bound.map(|(resource, _)| *resource), Some(&desc), cpu(at)) };
        }
        for at in 0..UAVS {
            let bound = outputs.get(at as usize);
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: bound.map_or(DXGI_FORMAT_R8_UNORM, |(_, format)| *format),
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
            };
            // SAFETY: as above.
            unsafe {
                device.CreateUnorderedAccessView(bound.map(|(resource, _)| *resource), None::<&ID3D12Resource>, Some(&desc), cpu(SRVS + at));
            }
        }
        // SAFETY: an open list with our heap and root signature set ([`Self::begin`]); our pipeline; the table
        // written above; resources that live until the list has run (the context's and the caller's, kept by the
        // caller until then).
        unsafe {
            list.SetPipelineState(&self.pipelines[pass]);
            list.SetComputeRoot32BitConstants(0, CONSTANTS, (constants as *const Constants).cast(), 0);
            list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(slot * self.step) });
            list.Dispatch(size[0].div_ceil(TILE[pass]), size[1].div_ceil(TILE[pass]), 1);
        }
    }
}

/// A texture of ours of `size` and `format`, written by our passes or by NGX, at rest.
fn texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT, what: &str) -> Result<ID3D12Resource, String> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0].max(1)),
        Height: size[1].max(1),
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a texture.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, REST, None, &mut made) }
        .map_err(|e| format!("{what} could not be made ({e})"))?;
    let made = made.ok_or_else(|| format!("{what} could not be made"))?;
    crate::hostmem::committed(crate::hostmem::Pool::FrameGen, &heap, &made);
    crate::residency::set_resource(device, &made, crate::residency::Priority::Critical);
    Ok(made)
}

fn described(texture: &ID3D12Resource) -> ([u32; 2], DXGI_FORMAT) {
    // SAFETY: a live resource.
    let desc = unsafe { texture.GetDesc() };
    ([desc.Width.min(u64::from(u32::MAX)) as u32, desc.Height], desc.Format)
}

/// What the redraw keeps: the picture before, NGX's frame before the wires are put back over it where the picture
/// cannot be changed in place; and what it reads of the frame's meshes, at the render size.
struct Redrawn {
    before: ID3D12Resource,
    made: Option<ID3D12Resource>,
    size: [u32; 2],
    format: DXGI_FORMAT,
    /// The opened area, before it is widened, and the meshes' wire texels: masks.
    opened: ID3D12Resource,
    wires: ID3D12Resource,
    /// The wire texels as half floats (read filtered), their area's feather, and the wire motion.
    wire_texels: ID3D12Resource,
    feather: ID3D12Resource,
    motion: ID3D12Resource,
}

/// The passes' textures: for a depth texture of one size, and pictures of one size and format.
pub(crate) struct Context {
    shared: &'static Shared,
    /// The size of the title's depth texture, and of every render-size texture of ours.
    render: [u32; 2],
    /// The thin texels, and the dense ones (then, with the redraw, the meshes' area): masks.
    masks: [ID3D12Resource; 2],
    /// The depths frame generation is given, a frame's in the one after the last frame's, and which that was.
    depth: Vec<ID3D12Resource>,
    given: AtomicUsize,
    redrawn: Option<Redrawn>,
    /// The picture before is the one the last frame kept ([`Context::keep`]).
    fresh: AtomicBool,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Context {}
// SAFETY: as above.
unsafe impl Sync for Context {}

/// A mask, a bit a texel: bit i of the word at (x, y) is texel (32 x + i, y).
const MASK: DXGI_FORMAT = DXGI_FORMAT_R32_UINT;
const SCALAR: DXGI_FORMAT = DXGI_FORMAT_R16_FLOAT;
const VECTOR: DXGI_FORMAT = DXGI_FORMAT_R16G16_FLOAT;
const DEPTH_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32_FLOAT;

/// Whether a texture of `format` can be read through a view of unordered access (a typed load), as the redraw reads
/// the picture it changes in place.
fn read_in_place(device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
    // SAFETY: the structure the feature asks for, and its size.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_FORMAT_SUPPORT,
            (&mut support as *mut D3D12_FEATURE_DATA_FORMAT_SUPPORT).cast(),
            size_of::<D3D12_FEATURE_DATA_FORMAT_SUPPORT>() as u32,
        )
    };
    asked.is_ok() && (support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_LOAD.0) != 0
}

impl Context {
    /// A context for a depth texture like `depth`, with `depths` (one at least) depths of its own that its frames
    /// are given in turn; with `picture`, the size and format of the generated pictures, also what the redraw
    /// needs.
    pub(crate) fn make(
        device: &ID3D12Device,
        depth: &ID3D12Resource,
        picture: Option<([u32; 2], DXGI_FORMAT)>,
        depths: usize,
    ) -> Result<Context, String> {
        let in_place = picture.is_some_and(|(_, format)| read_in_place(device, write_format(format)));
        Self::made(device, depth, picture, depths, in_place)
    }

    /// As [`Self::make`], with the generated pictures changed in place or not.
    fn made(
        device: &ID3D12Device,
        depth: &ID3D12Resource,
        picture: Option<([u32; 2], DXGI_FORMAT)>,
        depths: usize,
        in_place: bool,
    ) -> Result<Context, String> {
        let shared = shared(device)?;
        let (render, _) = described(depth);
        let mask = |what| texture(device, [render[0].div_ceil(32), render[1]], MASK, what);
        let redrawn = match picture {
            Some((size, format)) => Some(Redrawn {
                before: texture(device, size, format, "the picture before")?,
                made: if in_place { None } else { Some(texture(device, size, format, "the generated frame before its wires")?) },
                size,
                format,
                opened: mask("the opened area")?,
                wires: mask("the wire texels")?,
                wire_texels: texture(device, render, SCALAR, "the wire texels")?,
                feather: texture(device, render, SCALAR, "the meshes' feather")?,
                motion: texture(device, render, VECTOR, "the wire motion")?,
            }),
            None => None,
        };
        let depth = (0..depths.max(1)).map(|_| texture(device, render, DEPTH_FORMAT, "frame generation's depth"));
        Ok(Context {
            shared,
            render,
            masks: [mask("the thin texels")?, mask("the dense texels")?],
            depth: depth.collect::<Result<_, _>>()?,
            given: AtomicUsize::new(0),
            redrawn,
            fresh: AtomicBool::new(false),
        })
    }

    /// Whether the context is for a depth texture like `depth` and for such pictures (none: no redraw).
    pub(crate) fn fits(&self, depth: &ID3D12Resource, picture: Option<([u32; 2], DXGI_FORMAT)>) -> bool {
        described(depth).0 == self.render && self.redrawn.as_ref().map(|r| (r.size, r.format)) == picture
    }

    /// The depth frame generation is given, after [`Self::prepare`]: in the state of a shader's read outside the
    /// pixel stage. The frame's until the next [`Self::prepare`], and written again only by the one `depths`
    /// ([`Self::make`]) frames on.
    pub(crate) fn depth(&self) -> &ID3D12Resource {
        &self.depth[self.given.load(Relaxed)]
    }

    /// Records on `list` the meshes found in the frame's depth, the depth without their wires and, for the redraw,
    /// their wires, their wires' motion and their area's feather. Err: the frame does not fit; nothing is recorded.
    pub(crate) fn prepare(&self, device: &ID3D12Device, list: &ID3D12GraphicsCommandList, g: &Guides) -> Result<(), String> {
        let base = self.constants(g)?;
        let (_, depth_format) = described(g.depth);
        let (_, vectors_format) = described(g.vectors);
        let depth_in = (g.depth, read_format(depth_format));
        let [thin, dense] = &self.masks;
        let shared = self.shared;
        let given = (self.given.load(Relaxed) + 1) % self.depth.len();
        self.given.store(given, Relaxed);
        // A pass that writes textures of ours, each at rest before and after it.
        let run = |pass: usize, constants: &Constants, inputs: &[(&ID3D12Resource, DXGI_FORMAT)], outputs: &[(&ID3D12Resource, DXGI_FORMAT)]| {
            let written = |from, to| outputs.iter().map(|(resource, _)| transition(resource, from, to)).collect::<Vec<_>>();
            // SAFETY: an open list; our textures at rest.
            unsafe { list.ResourceBarrier(&written(REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)) };
            shared.pass(device, list, pass, constants, inputs, outputs, g.render);
            // SAFETY: an open list; our textures as the barrier above left them.
            unsafe { list.ResourceBarrier(&written(D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST)) };
        };
        let (radius, scale, above) = DENSE;
        shared.begin(list);
        run(THIN, &base, &[depth_in], &[(thin, MASK)]);
        run(BOX, &Constants { radius, mode: DENSITY, scale, above, ..base }, &[(thin, MASK)], &[(dense, MASK)]);
        // Without the redraw the thin texels are not read again: the opened area takes their texture.
        let opened = self.redrawn.as_ref().map_or(thin, |r| &r.opened);
        run(BOX, &Constants { radius: OPENED, mode: LEAST, ..base }, &[(dense, MASK)], &[(opened, MASK)]);
        let widened = Constants { radius: WIDENED, ..base };
        match &self.redrawn {
            None => run(MESH, &widened, &[(opened, MASK), depth_in], &[(&self.depth[given], DEPTH_FORMAT)]),
            Some(r) => {
                let mesh = Constants { flags: base.flags | F_REDRAW, ..widened };
                let outputs = [(&self.depth[given], DEPTH_FORMAT), (dense, MASK), (&r.wires, MASK), (&r.wire_texels, SCALAR)];
                run(MESH, &mesh, &[(opened, MASK), depth_in, (thin, MASK)], &outputs);
                let pick = Constants { feather: FEATHER, sheet: SHEET, ..base };
                let inputs = [depth_in, (g.vectors, read_format(vectors_format)), (&r.wires, MASK), (dense, MASK)];
                run(PICK, &pick, &inputs, &[(&r.motion, VECTOR), (&r.feather, SCALAR)]);
            }
        }
        Ok(())
    }

    /// Whether this frame's generated pictures can have their wires redrawn: there is a picture before, kept by
    /// the frame before, and frame generation does not start anew. Asked once a frame, before [`Self::keep`].
    pub(crate) fn begin(&self, reset: bool) -> bool {
        self.fresh.swap(false, Relaxed) && !reset && self.redrawn.is_some()
    }

    /// Where NGX writes a frame whose wires are redrawn into `output` (in the state of unordered access), with
    /// `list` made ready for that write: `output` itself where the redraw changes it in place, else a texture of
    /// ours. None: no redraw. [`Self::close`] follows the write, whether or not it was recorded.
    pub(crate) fn open<'a>(&'a self, list: &ID3D12GraphicsCommandList, output: &'a ID3D12Resource) -> Option<&'a ID3D12Resource> {
        let redrawn = self.redrawn.as_ref()?;
        let Some(made) = &redrawn.made else { return Some(output) };
        // SAFETY: an open list; our texture at rest.
        unsafe { list.ResourceBarrier(&[transition(made, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]) };
        Some(made)
    }

    /// After NGX's write into `opened`, [`Self::open`]'s texture: a texture of ours at rest again, or the output's
    /// write done before the redraw reads it.
    pub(crate) fn close(&self, list: &ID3D12GraphicsCommandList, opened: &ID3D12Resource) {
        let Some(redrawn) = self.redrawn.as_ref() else { return };
        let barrier = match &redrawn.made {
            Some(made) => transition(made, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST),
            None => D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                        // SAFETY: a borrowed pointer; the barrier never releases it.
                        pResource: unsafe { std::mem::transmute_copy(opened) },
                    }),
                },
            },
        };
        // SAFETY: an open list; our texture in the state [`Self::open`] left it in, or the output NGX wrote.
        unsafe { list.ResourceBarrier(&[barrier]) };
    }

    /// Records on `list`, after NGX's write of the frame at `time` into [`Self::open`]'s texture, the generated
    /// picture `output` (in the state of unordered access): that frame with the wires put back over it from the
    /// picture before and `picture`, this frame's, both without the title's interface where `with_interface` is
    /// this frame's with it; in place, only the pixels the wires go to are written. `picture` and `with_interface`
    /// in the state of a shader's read outside the pixel stage. After a [`Self::prepare`] of the same frame on the
    /// same list.
    pub(crate) fn redraw(
        &self,
        device: &ID3D12Device,
        list: &ID3D12GraphicsCommandList,
        g: &Guides,
        time: f32,
        picture: &ID3D12Resource,
        with_interface: Option<&ID3D12Resource>,
        output: &ID3D12Resource,
    ) {
        let (Some(redrawn), Ok(base)) = (self.redrawn.as_ref(), self.constants(g)) else { return };
        let seen = write_format(redrawn.format);
        let mut flags = base.flags;
        if seen == DXGI_FORMAT_R16G16B16A16_FLOAT {
            flags |= F_HDR;
        }
        if with_interface.is_some() {
            flags |= F_INTERFACE;
        }
        if redrawn.made.is_none() {
            flags |= F_IN_PLACE;
        }
        let constants = Constants { osz: redrawn.size, t: time, flags, ..base };
        self.shared.begin(list);
        self.shared.pass(
            device,
            list,
            REDRAW,
            &constants,
            &[
                // In place NGX's frame is the output's, and this is not read.
                (redrawn.made.as_ref().unwrap_or(&redrawn.before), seen),
                (&redrawn.before, seen),
                (picture, seen),
                (with_interface.unwrap_or(picture), seen),
                (&redrawn.wire_texels, SCALAR),
                (&redrawn.feather, SCALAR),
                (&redrawn.motion, VECTOR),
            ],
            &[(output, seen)],
            redrawn.size,
        );
    }

    /// Records on `list` this frame's `picture` (as [`Self::redraw`] is given it) kept as the picture before of
    /// the next frame.
    pub(crate) fn keep(&self, list: &ID3D12GraphicsCommandList, picture: &ID3D12Resource) {
        let Some(redrawn) = self.redrawn.as_ref() else { return };
        // SAFETY: an open list; the caller's picture, a shader's read at rest, and ours.
        unsafe {
            list.ResourceBarrier(&[
                transition(picture, REST, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(&redrawn.before, REST, D3D12_RESOURCE_STATE_COPY_DEST),
            ]);
            list.CopyResource(&redrawn.before, picture);
            list.ResourceBarrier(&[
                transition(picture, D3D12_RESOURCE_STATE_COPY_SOURCE, REST),
                transition(&redrawn.before, D3D12_RESOURCE_STATE_COPY_DEST, REST),
            ]);
        }
        self.fresh.store(true, Relaxed);
    }

    /// What every pass of a frame is told. Err: the frame's sizes or planes are none the passes can work with.
    fn constants(&self, g: &Guides) -> Result<Constants, String> {
        let (vectors, _) = described(g.vectors);
        let within = |part: [u32; 2], whole: [u32; 2]| part[0] != 0 && part[1] != 0 && part[0] <= whole[0] && part[1] <= whole[1];
        if !within(g.render, self.render) || !within(g.vectors_size, vectors) {
            return Err(format!(
                "the frame (render {}x{}, motion vectors {}x{}) does not fit its textures ({}x{} and {}x{})",
                g.render[0], g.render[1], g.vectors_size[0], g.vectors_size[1], self.render[0], self.render[1], vectors[0], vectors[1]
            ));
        }
        let (near, far) = (g.planes[0].min(g.planes[1]), g.planes[0].max(g.planes[1]));
        if !(near > 0.0 && far > near) {
            return Err(format!("the frame's planes ({} and {}) are no camera's", g.planes[0], g.planes[1]));
        }
        let scale = |v: f32| if v == 0.0 || !v.is_finite() { 1.0 } else { v };
        Ok(Constants {
            rsz: g.render,
            vsz: g.vectors_size,
            osz: [1, 1],
            tsz: self.render,
            vscale: [scale(g.vectors_scale[0]), scale(g.vectors_scale[1])],
            near,
            far,
            flags: if g.depth_inverted { F_DEPTH_INVERTED } else { 0 },
            ..Default::default()
        })
    }
}

/// The depths of a context of [`Apart`]'s: Streamline is given a frame's at one present and may read it until the
/// present after (as `crate::dlssfg`'s copies, which it keeps as long), so the next frame's is another.
const APART_DEPTHS: usize = 2;

/// The depth passes on lists of their own, sent as they are recorded: for a frame generation that records no list
/// of ours (Streamline's).
#[derive(Default)]
pub(crate) struct Apart {
    context: Option<Arc<Context>>,
    fence: Option<ID3D12Fence>,
    /// The value last signalled behind a list of ours.
    sent: u64,
    /// Each list with its allocator and the fence's value behind its last run (0: never run).
    lists: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList, u64)>,
    /// Contexts lists of ours name, each until the fence passes its value.
    retiring: Vec<(u64, Arc<Context>)>,
    /// Something of ours could not be made or sent: not tried again.
    refused: bool,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Apart {}

impl Apart {
    /// Records the depth passes of the frame `g` on a list of ours and sends it with `run` (the list, our fence and
    /// the value to signal behind the list, on the queue the frame generation reads on). The context whose
    /// [`Context::depth`] the frame generation is then given, to be kept as long as it may read that; none where
    /// this failed (said once): it is given the copy as before. The caller asks only where [`wanted`] is not
    /// [`Wanted::Nothing`].
    pub(crate) fn depth_for(
        &mut self,
        device: &ID3D12Device,
        g: &Guides,
        run: impl FnOnce(&ID3D12GraphicsCommandList, &ID3D12Fence, u64) -> windows::core::Result<()>,
    ) -> Option<Arc<Context>> {
        if self.refused {
            return None;
        }
        self.sent_for(device, g, run).map_err(|why| said_failed(&why)).ok()
    }

    fn sent_for(
        &mut self,
        device: &ID3D12Device,
        g: &Guides,
        run: impl FnOnce(&ID3D12GraphicsCommandList, &ID3D12Fence, u64) -> windows::core::Result<()>,
    ) -> Result<Arc<Context>, String> {
        // What cannot be made now is not asked for at every present.
        self.refused = true;
        let fence = match &self.fence {
            Some(fence) => fence.clone(),
            // SAFETY: plain creation of a fence.
            None => self.fence.insert(unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(|e| format!("no fence ({e})"))?).clone(),
        };
        // SAFETY: a live fence, only queried.
        let finished = unsafe { fence.GetCompletedValue() };
        self.retiring.retain(|(sent, _)| *sent > finished);
        let context = match self.context.as_ref().filter(|c| c.fits(g.depth, None)) {
            Some(fits) => fits.clone(),
            None => {
                let made = Arc::new(Context::make(device, g.depth, None, APART_DEPTHS)?);
                if let Some(old) = self.context.replace(made.clone()) {
                    self.retiring.push((self.sent, old));
                }
                made
            }
        };
        let at = match self.lists.iter().position(|(_, _, sent)| *sent <= finished) {
            Some(free) => free,
            None => {
                // SAFETY: plain creation of a list and its allocator.
                let made = unsafe {
                    (|| -> windows::core::Result<_> {
                        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                        list.Close()?;
                        Ok((allocator, list, 0))
                    })()
                };
                self.lists.push(made.map_err(|e| format!("no list ({e})"))?);
                self.lists.len() - 1
            }
        };
        let (allocator, list, _) = &self.lists[at];
        // SAFETY: a list of ours and its allocator, whose last run has finished.
        unsafe { allocator.Reset().and_then(|()| list.Reset(allocator, None)) }.map_err(|e| format!("a list not reset ({e})"))?;
        let prepared = context.prepare(device, list, g);
        // SAFETY: the list opened above.
        unsafe { list.Close() }.map_err(|e| format!("a list not closed ({e})"))?;
        if let Err(why) = prepared {
            // This frame does not fit; the list, with nothing in it, is not sent.
            self.refused = false;
            return Err(why);
        }
        run(list, &fence, self.sent + 1).map_err(|e| format!("a list not sent ({e})"))?;
        self.sent += 1;
        self.lists[at].2 = self.sent;
        self.refused = false;
        Ok(context)
    }
}

/// Says once why the passes could not be made or recorded: frame generation goes on without them.
pub(crate) fn said_failed(why: &str) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::warn!("frame generation: wire meshes are left as they are: {why} (said once)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_wanted_unless_the_switch_asks_for_it() {
        let of = |v: &str| wanted_of(Some(std::ffi::OsStr::new(v)));
        assert_eq!(wanted_of(None), Wanted::Nothing);
        for off in ["", "0", "off", "false", "no", " OFF ", "2", "both"] {
            assert_eq!(of(off), Wanted::Nothing, "{off:?}");
        }
        for on in ["1", "on", "true", "yes", " On "] {
            assert_eq!(of(on), Wanted::Both, "{on:?}");
        }
        assert_eq!(of("depth"), Wanted::Depth);
        assert_eq!(of(" Depth "), Wanted::Depth);
    }

    #[test]
    fn generated_frames_are_at_even_steps_between_the_two_pictures() {
        assert_eq!(time_of(1, 1), 0.5);
        assert_eq!(time_of(1, 3), 0.25);
        assert_eq!(time_of(3, 3), 0.75);
    }

    /// The area's rules are the ones measured on the title's frames: a change here is a change of what was
    /// measured, not a tidy-up.
    #[test]
    fn a_meshs_area_is_dense_thin_texels_opened_and_widened() {
        // 25x25 texels, more than 15% of them thin.
        let (radius, scale, above) = DENSE;
        assert_eq!((radius * 2 + 1, scale, above), (25, 1.0 / 625.0, 0.15));
        // Opened by 21x21: the erosion, and a widening of 21x21 and then 5x5, which is one of 25x25.
        assert_eq!(OPENED * 2 + 1, 21);
        assert_eq!(WIDENED * 2 + 1, 21 + 5 - 1);
        // The shader's tiles are as wide as the squares need.
        assert!(SOURCE.lines().any(|line| line.trim_end() == format!("#define BOX_MOST {BOX_MOST}")));
        // The blurs are means: the feather's over 7x7, the wire motion's over 5 and then 5.
        assert_eq!(FEATHER, 1.0 / 49.0);
        assert!((SHEET * 5.0 - 1.0).abs() < 1e-6);
    }

    #[test]
    fn every_pass_compiles() {
        for pass in 0..PASSES {
            let code = compile(pass).unwrap_or_else(|why| panic!("{why}"));
            assert!(!code.is_empty());
        }
    }
}

/// The passes run on a card: a scene made here, with a mesh and with thin things that are no mesh.
#[cfg(test)]
mod card_tests {
    use std::cell::Cell;

    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::core::Interface;

    use super::*;

    /// A device with a queue and a list of its own, and the host's checks where they are installed.
    pub(super) struct Card {
        pub(super) device: ID3D12Device,
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        fence: ID3D12Fence,
        sent: Cell<u64>,
    }

    impl Card {
        pub(super) fn new() -> Card {
            // SAFETY: plain creation of host objects.
            unsafe {
                let mut debug: Option<ID3D12Debug> = None;
                if D3D12GetDebugInterface(&mut debug).is_ok() {
                    if let Some(debug) = &debug {
                        debug.EnableDebugLayer();
                    }
                }
                let mut device: Option<ID3D12Device> = None;
                D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).expect("D3D12CreateDevice failed");
                let device = device.expect("D3D12 device");
                let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() })
                    .expect("CreateCommandQueue");
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).expect("CreateCommandAllocator");
                let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None).expect("CreateCommandList");
                list.Close().expect("Close");
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("CreateFence");
                Card { device, queue, allocator, list, fence, sent: Cell::new(0) }
            }
        }

        /// Records with `record`, runs the list and waits until it has run.
        pub(super) fn run(&self, record: impl FnOnce(&ID3D12GraphicsCommandList)) {
            // SAFETY: our list, whose last run has finished; plain calls on our queue and fence.
            unsafe {
                self.allocator.Reset().expect("allocator Reset");
                self.list.Reset(&self.allocator, None).expect("list Reset");
                record(&self.list);
                self.list.Close().expect("Close");
                self.queue.ExecuteCommandLists(&[Some(self.list.cast().expect("a command list"))]);
                self.sent.set(self.sent.get() + 1);
                self.queue.Signal(&self.fence, self.sent.get()).expect("Signal");
                while self.fence.GetCompletedValue() < self.sent.get() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }

        /// Runs a closed list without waiting for it, and signals `fence` to `value` behind it.
        pub(super) fn send(&self, list: &ID3D12GraphicsCommandList, fence: &ID3D12Fence, value: u64) -> windows::core::Result<()> {
            // SAFETY: a closed list, our queue and the caller's fence.
            unsafe {
                self.queue.ExecuteCommandLists(&[Some(list.cast()?)]);
                self.queue.Signal(fence, value)
            }
        }

        /// A texture of `size` and `format` that holds `bytes` (its rows, one after another), at rest.
        pub(super) fn texture(&self, size: [u32; 2], format: DXGI_FORMAT, bytes: &[u8]) -> ID3D12Resource {
            let made = super::texture(&self.device, size, format, "a test texture").expect("a test texture");
            let row = bytes.len() / size[1] as usize;
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut total = 0;
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
            let mut buffer: Option<ID3D12Resource> = None;
            // SAFETY: plain queries and creation; the mapped buffer holds `total` bytes, and each row is written
            // inside its pitch.
            let buffer = unsafe {
                let desc = made.GetDesc();
                self.device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut footprint), None, None, Some(&mut total));
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: total,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                };
                self.device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut buffer)
                    .expect("an upload buffer");
                let buffer = buffer.expect("an upload buffer");
                let mut mapped = std::ptr::null_mut();
                buffer.Map(0, None, Some(&mut mapped)).expect("Map");
                for y in 0..size[1] as usize {
                    let to = mapped.cast::<u8>().add(footprint.Offset as usize + y * footprint.Footprint.RowPitch as usize);
                    std::ptr::copy_nonoverlapping(bytes[y * row..].as_ptr(), to, row);
                }
                buffer.Unmap(0, None);
                buffer
            };
            self.run(|list| {
                // SAFETY: an open list; locations that name live resources; our texture at rest.
                unsafe {
                    let to = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&made),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                    };
                    let from = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&buffer),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
                    };
                    list.ResourceBarrier(&[transition(&made, REST, D3D12_RESOURCE_STATE_COPY_DEST)]);
                    list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                    list.ResourceBarrier(&[transition(&made, D3D12_RESOURCE_STATE_COPY_DEST, REST)]);
                }
            });
            made
        }

        /// The bytes of `texture` (at rest), `texel` a texel: its rows, one after another.
        pub(super) fn read(&self, texture: &ID3D12Resource, texel: usize) -> Vec<u8> {
            let (size, _) = described(texture);
            let mut kept = None;
            self.run(|list| {
                // SAFETY: an open list; a texture at rest.
                unsafe {
                    list.ResourceBarrier(&[transition(texture, REST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                    kept = crate::capture::read_back(&self.device, list, texture);
                    list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, REST)]);
                }
            });
            let (buffer, footprint) = kept.expect("a read-back buffer");
            let row = size[0] as usize * texel;
            let mut bytes = vec![0u8; row * size[1] as usize];
            // SAFETY: the mapped buffer holds every row at its pitch.
            unsafe {
                let mut mapped = std::ptr::null_mut();
                buffer.Map(0, None, Some(&mut mapped)).expect("Map");
                for y in 0..size[1] as usize {
                    let from = mapped.cast::<u8>().add(footprint.Offset as usize + y * footprint.Footprint.RowPitch as usize);
                    std::ptr::copy_nonoverlapping(from, bytes[y * row..].as_mut_ptr(), row);
                }
                buffer.Unmap(0, None);
            }
            bytes
        }

        /// What the host's checks have against what ran so far; nothing where they are not installed.
        pub(super) fn errors(&self) -> Vec<String> {
            let Ok(queue) = self.device.cast::<ID3D12InfoQueue>() else { return Vec::new() };
            let mut errors = Vec::new();
            // SAFETY: each message is read into a buffer of the length the queue says it has.
            unsafe {
                for index in 0..queue.GetNumStoredMessages() {
                    let mut length = 0;
                    let _ = queue.GetMessage(index, None, &mut length);
                    let mut buffer = vec![0u64; length.div_ceil(8)];
                    let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    if queue.GetMessage(index, Some(message), &mut length).is_ok()
                        && matches!((*message).Severity, D3D12_MESSAGE_SEVERITY_CORRUPTION | D3D12_MESSAGE_SEVERITY_ERROR)
                    {
                        let text = std::slice::from_raw_parts((*message).pDescription, (*message).DescriptionByteLength);
                        errors.push(String::from_utf8_lossy(text).trim_end_matches('\0').to_owned());
                    }
                }
            }
            errors
        }
    }

    const RENDER: [u32; 2] = [320, 200];
    const PICTURE: [u32; 2] = [640, 400];
    const NEAR_PLANE: f32 = 0.05;
    /// The depth, plane distance over distance, of the scene's background and of everything in front of it.
    const BEHIND: f32 = NEAR_PLANE / 40.0;
    const FRONT: f32 = NEAR_PLANE / 12.0;
    /// How far the mesh moves from one picture to the next, in render texels to the left (its vectors point
    /// right, to where it was).
    const MOVED: i32 = 6;
    /// The same as a half float.
    const MOVED_HALF: u16 = 0x4600;

    /// A mesh of one-texel wires every four texels both ways.
    fn mesh(x: i32, y: i32) -> bool {
        (60..200).contains(&x) && (40..160).contains(&y) && ((x + y) % 4 == 0 || (x - y) % 4 == 0)
    }
    /// A thin thing that is no mesh, and a thing that is not thin.
    fn pole(x: i32, y: i32) -> bool {
        x == 260 && (20..180).contains(&y)
    }
    fn block(x: i32, y: i32) -> bool {
        (230..250).contains(&x) && (60..100).contains(&y)
    }

    fn floats(of: impl Fn(i32, i32) -> f32) -> Vec<u8> {
        let mut bytes = Vec::new();
        for y in 0..RENDER[1] as i32 {
            for x in 0..RENDER[0] as i32 {
                bytes.extend(of(x, y).to_ne_bytes());
            }
        }
        bytes
    }

    /// A picture at twice the render size: white where `wire` says so, dark elsewhere.
    fn picture(wire: impl Fn(i32, i32) -> bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        for y in 0..PICTURE[1] as i32 {
            for x in 0..PICTURE[0] as i32 {
                let v = if wire(x / 2, y / 2) { 255 } else { 40 };
                bytes.extend([v, v, v, 255]);
            }
        }
        bytes
    }

    #[test]
    #[ignore = "requires a D3D12 device"]
    fn a_meshs_wires_leave_the_depth_and_are_drawn_where_they_move_to() {
        let card = Card::new();
        assert!(read_in_place(&card.device, DXGI_FORMAT_R8G8B8A8_UNORM), "the card reads RGBA8 where it writes it");
        for in_place in [true, false] {
            wires_drawn(&card, in_place);
        }
    }

    /// The scene's frames through the passes, with the generated picture changed in place or written from NGX's
    /// frame in a texture of ours.
    fn wires_drawn(card: &Card, in_place: bool) {
        let depth = card.texture(RENDER, DXGI_FORMAT_R32_FLOAT, &floats(|x, y| {
            if mesh(x, y) || pole(x, y) || block(x, y) { FRONT } else { BEHIND }
        }));
        // Half floats, two a texel: the mesh's motion and nothing else's.
        let mut moves = Vec::new();
        for y in 0..RENDER[1] as i32 {
            for x in 0..RENDER[0] as i32 {
                moves.extend((if mesh(x, y) { MOVED_HALF } else { 0 }).to_ne_bytes());
                moves.extend(0u16.to_ne_bytes());
            }
        }
        let vectors = card.texture(RENDER, DXGI_FORMAT_R16G16_FLOAT, &moves);
        let format = DXGI_FORMAT_R8G8B8A8_UNORM;
        let before = card.texture(PICTURE, format, &picture(|x, y| mesh(x - MOVED, y)));
        let now = card.texture(PICTURE, format, &picture(mesh));
        // What frame generation made, as far as this test goes: one grey.
        let made = card.texture(PICTURE, format, &vec![100u8; (PICTURE[0] * PICTURE[1] * 4) as usize]);
        let output = card.texture(PICTURE, format, &vec![0u8; (PICTURE[0] * PICTURE[1] * 4) as usize]);
        let context = Context::made(&card.device, &depth, Some((PICTURE, format)), 1, in_place).unwrap_or_else(|why| panic!("{why}"));
        let guides = Guides {
            depth: &depth,
            vectors: &vectors,
            render: RENDER,
            vectors_size: RENDER,
            vectors_scale: [1.0, 1.0],
            planes: [10_000.0, NEAR_PLANE],
            depth_inverted: true,
        };
        // The frame before: nothing to draw the wires from yet.
        card.run(|list| {
            context.prepare(&card.device, list, &guides).unwrap_or_else(|why| panic!("{why}"));
            assert!(!context.begin(false));
            context.keep(list, &before);
        });
        card.run(|list| {
            context.prepare(&card.device, list, &guides).unwrap_or_else(|why| panic!("{why}"));
            assert!(context.begin(false));
            // SAFETY: an open list; the output at rest.
            unsafe { list.ResourceBarrier(&[transition(&output, REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]) };
            let through = context.open(list, &output).expect("a texture for the generated frame");
            assert_eq!(through == &output, in_place, "NGX writes the output itself where the redraw is in place");
            // SAFETY: an open list; our textures, at rest but for the one just opened.
            unsafe {
                list.ResourceBarrier(&[
                    transition(through, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST),
                    transition(&made, REST, D3D12_RESOURCE_STATE_COPY_SOURCE),
                ]);
                list.CopyResource(through, &made);
                list.ResourceBarrier(&[
                    transition(through, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
                    transition(&made, D3D12_RESOURCE_STATE_COPY_SOURCE, REST),
                ]);
                context.close(list, through);
                context.redraw(&card.device, list, &guides, time_of(1, 1), &now, None, &output);
                list.ResourceBarrier(&[transition(&output, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, REST)]);
            }
            context.keep(list, &now);
        });

        let fixed = card.read(context.depth(), 4);
        let depth_at = |x: i32, y: i32| {
            let at = (y as usize * RENDER[0] as usize + x as usize) * 4;
            f32::from_ne_bytes([fixed[at], fixed[at + 1], fixed[at + 2], fixed[at + 3]])
        };
        // Inside the mesh no wire is left in the depth.
        for y in 50..150 {
            for x in 70..190 {
                assert_eq!(depth_at(x, y), BEHIND, "the depth at {x},{y}");
            }
        }
        // A thin thing that is no mesh and a thing that is not thin keep theirs, as does what is around them.
        for (x, y) in [(260, 100), (260, 21), (240, 80), (230, 60), (249, 99)] {
            assert_eq!(depth_at(x, y), FRONT, "the depth at {x},{y}");
        }
        for (x, y) in [(258, 100), (262, 100), (228, 80), (10, 10), (300, 190)] {
            assert_eq!(depth_at(x, y), BEHIND, "the depth at {x},{y}");
        }

        let shown = card.read(&output, 4);
        let shown_at = |x: i32, y: i32| shown[(y as usize * PICTURE[0] as usize + x as usize) * 4];
        // Half-way, a wire is half its motion from where it is now, towards where it was: the crossing at render
        // 100,80 is picture 200,160 now and 206,160 in the generated frame.
        assert!(mesh(100, 80) && !mesh(100 + MOVED / 2, 80) && !mesh(100 - MOVED / 2, 80));
        let wire = shown_at(200 + MOVED, 160);
        assert!(wire > 190, "the wire is drawn where it moves to ({wire})");
        let other_way = shown_at(200 - MOVED, 160);
        assert!(other_way < 150, "and not where it would be with the motion the other way round ({other_way})");
        // Away from the mesh the generated frame is frame generation's, to the bit.
        for (x, y) in [(20, 20), (520, 200), (480, 160), (600, 380), (60, 380)] {
            assert_eq!(shown_at(x, y), 100, "the generated frame at {x},{y}");
        }
        assert_eq!(card.errors(), Vec::<String>::new());
    }
    /// Streamline's frame generation records no list of ours: each frame's depth comes from a list sent at once,
    /// and is not the texture the frame before was given, which it may still read.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn apart_each_frame_is_given_a_depth_of_its_own_from_a_list_sent_at_once() {
        let card = Card::new();
        let vectors = card.texture(RENDER, DXGI_FORMAT_R16G16_FLOAT, &vec![0u8; (RENDER[0] * RENDER[1] * 4) as usize]);
        // The mesh, and a thin thing that is no mesh and is ten texels on in each frame: it stays in the depth.
        let pole_of = |frame: i32| 260 + 10 * frame;
        let depth_at = |texture: &ID3D12Resource, x: i32, y: i32| {
            let bytes = card.read(texture, 4);
            let at = (y as usize * RENDER[0] as usize + x as usize) * 4;
            f32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let mut apart = Apart::default();
        let mut given: Vec<ID3D12Resource> = Vec::new();
        let mut contexts = Vec::new();
        for frame in 0..3 {
            let depth = card.texture(RENDER, DXGI_FORMAT_R32_FLOAT, &floats(|x, y| {
                if mesh(x, y) || (x == pole_of(frame) && (20..180).contains(&y)) { FRONT } else { BEHIND }
            }));
            let guides = Guides {
                depth: &depth,
                vectors: &vectors,
                render: RENDER,
                vectors_size: RENDER,
                vectors_scale: [1.0, 1.0],
                planes: [10_000.0, NEAR_PLANE],
                depth_inverted: true,
            };
            let context = apart.depth_for(&card.device, &guides, |list, fence, value| card.send(list, fence, value)).expect("a depth");
            let fixed = context.depth().clone();
            // The frame's own: no wire inside the mesh, and its pole.
            assert_eq!(depth_at(&fixed, 100, 80), BEHIND, "frame {frame}: the depth inside the mesh");
            assert_eq!(depth_at(&fixed, pole_of(frame), 100), FRONT, "frame {frame}: the depth of its pole");
            if let Some(before) = given.last() {
                assert!(*before != fixed, "frame {frame} is given another texture than the frame before");
                // The frame before's still holds the frame before.
                assert_eq!(depth_at(before, pole_of(frame - 1), 100), FRONT, "frame {frame}: the depth the frame before was given");
                assert_eq!(depth_at(before, pole_of(frame), 100), BEHIND, "frame {frame}: the depth the frame before was given");
            }
            given.push(fixed);
            contexts.push(context);
        }
        assert!(given[2] == given[0], "the depths are given in turn");
        assert!(Arc::ptr_eq(&contexts[0], &contexts[2]), "frames of one size share a context");
        // Each list had run before the next frame (the reads above wait): one list did for all.
        assert_eq!(apart.lists.len(), 1);
        assert_eq!(apart.sent, 3);

        // A depth of another size: another context, the old one kept while a list of ours may name it.
        let small = [RENDER[0] / 2, RENDER[1] / 2];
        let depth = card.texture(small, DXGI_FORMAT_R32_FLOAT, &vec![0u8; (small[0] * small[1] * 4) as usize]);
        let few = card.texture(small, DXGI_FORMAT_R16G16_FLOAT, &vec![0u8; (small[0] * small[1] * 4) as usize]);
        let guides = Guides {
            depth: &depth,
            vectors: &few,
            render: small,
            vectors_size: small,
            vectors_scale: [1.0, 1.0],
            planes: [10_000.0, NEAR_PLANE],
            depth_inverted: true,
        };
        let context = apart.depth_for(&card.device, &guides, |list, fence, value| card.send(list, fence, value)).expect("a depth");
        assert!(!Arc::ptr_eq(&context, &contexts[0]));
        assert_eq!(described(context.depth()).0, small);
        assert_eq!(apart.retiring.len(), 1);
        // A frame that fits no context's textures is given none, and the next one is served again.
        let unfit = Guides { render: [small[0] + 1, small[1]], ..guides };
        assert!(apart.depth_for(&card.device, &unfit, |list, fence, value| card.send(list, fence, value)).is_none());
        let guides = Guides { render: small, ..unfit };
        assert!(apart.depth_for(&card.device, &guides, |list, fence, value| card.send(list, fence, value)).is_some());
        assert_eq!(card.errors(), Vec::<String>::new());
    }
}

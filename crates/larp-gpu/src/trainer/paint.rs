//! egui meshes drawn with D3D12 for the F4/Insert trainer and speedometer.
//! Supports SDR, linear FP16, and HDR10 PQ (`DXGI_FORMAT_R10G10B10A2_UNORM`
//! when `crate::hdr::hdr_active()`), and works safely across both direct
//! present (`Host::present`) and async Frame Generation (`dlssfg::Runner::show`)
//! by returning transient upload/freed resources for caller fence retirement.

use std::collections::HashMap;

use egui::epaint::{ClippedPrimitive, ImageData, Primitive, Vertex};
use egui::{TextureId, TexturesDelta};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::{Host, transition};

const SOURCE: &str = r#"
#define RS "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT), RootConstants(num32BitConstants=6, b0), DescriptorTable(SRV(t0), visibility=SHADER_VISIBILITY_PIXEL), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, visibility=SHADER_VISIBILITY_PIXEL)"
cbuffer Screen : register(b0) { float2 size; uint linear_out; uint pq_out; float paper_white; uint unused; };
Texture2D<float4> image : register(t0);
SamplerState smooth_ : register(s0);
static const float PQ_M1 = 0.1593017578125, PQ_M2 = 78.84375;
static const float PQ_C1 = 0.8359375, PQ_C2 = 18.8515625, PQ_C3 = 18.6875;
static const float3x3 BT709_TO_BT2020 = {
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953,
};
struct In { float2 at : POSITION; float2 uv : TEXCOORD0; float4 color : COLOR0; };
struct V { float4 at : SV_Position; float2 uv : TEXCOORD0; float4 color : COLOR0; };
[RootSignature(RS)]
V vs(In i) {
    V v;
    v.at = float4(i.at.x / size.x * 2.0 - 1.0, 1.0 - i.at.y / size.y * 2.0, 0.0, 1.0);
    v.uv = i.uv;
    v.color = i.color;
    return v;
}
float3 linear_from_gamma(float3 c) {
    return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4);
}
[RootSignature(RS)]
float4 ps(V v) : SV_Target {
    float4 c = v.color * image.Sample(smooth_, v.uv);
    if (c.a > 0.0) {
        if (linear_out != 0) {
            c.rgb = linear_from_gamma(saturate(c.rgb / c.a)) * c.a;
        } else if (pq_out != 0) {
            float3 srgb = saturate(c.rgb / c.a);
            float3 lin2020 = mul(BT709_TO_BT2020, pow(srgb, 2.2)) * (paper_white / 10000.0);
            float3 q = pow(saturate(lin2020), PQ_M1);
            float3 pq = pow((PQ_C1 + PQ_C2 * q) / (1.0 + PQ_C3 * q), PQ_M2);
            c.rgb = pq * c.a;
        }
    }
    return c;
}
"#;

const VIEWS: u32 = 64;
const VIEW_REST: u64 = 16;

struct Texture {
    resource: ID3D12Resource,
    view: u32,
    size: [u32; 2],
}

pub(crate) struct Painter {
    root: ID3D12RootSignature,
    vs: Vec<u8>,
    ps: Vec<u8>,
    pipelines: Vec<(DXGI_FORMAT, ID3D12PipelineState)>,
    heap: ID3D12DescriptorHeap,
    step: u32,
    textures: HashMap<TextureId, Texture>,
    free_views: Vec<u32>,
    resting: Vec<(u64, u32)>,
    next_view: u32,
    frame: u64,
}

// SAFETY: D3D12 objects are free-threaded; Painter is serialized under RENDERER Mutex.
unsafe impl Send for Painter {}

fn linear(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R32G32B32A32_FLOAT
            | DXGI_FORMAT_R11G11B10_FLOAT
    )
}

fn scissor(clip: egui::Rect, pixels_per_point: f32, (width, height): (u32, u32)) -> Option<RECT> {
    let left = (clip.min.x * pixels_per_point).round().clamp(0.0, width as f32) as i32;
    let top = (clip.min.y * pixels_per_point).round().clamp(0.0, height as f32) as i32;
    let right = (clip.max.x * pixels_per_point).round().clamp(0.0, width as f32) as i32;
    let bottom = (clip.max.y * pixels_per_point).round().clamp(0.0, height as f32) as i32;
    (right > left && bottom > top).then_some(RECT { left, top, right, bottom })
}

impl Painter {
    pub(crate) fn new(device: &ID3D12Device) -> windows::core::Result<Painter> {
        let vs = crate::host::compile(SOURCE, s!("vs"), s!("vs_5_1"))?;
        let ps = crate::host::compile(SOURCE, s!("ps"), s!("ps_5_1"))?;
        unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &vs[..])?;
            let heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            Ok(Painter {
                root,
                vs,
                ps,
                pipelines: Vec::new(),
                heap,
                step,
                textures: HashMap::new(),
                free_views: Vec::new(),
                resting: Vec::new(),
                next_view: 0,
                frame: 0,
            })
        }
    }

    fn pipeline(&mut self, device: &ID3D12Device, format: DXGI_FORMAT) -> windows::core::Result<ID3D12PipelineState> {
        if let Some((_, pso)) = self.pipelines.iter().find(|(f, _)| *f == format) {
            return Ok(pso.clone());
        }
        let elements = [
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 8,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                InputSlot: 0,
                AlignedByteOffset: 16,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];
        let code = |b: &[u8]| D3D12_SHADER_BYTECODE {
            pShaderBytecode: b.as_ptr().cast(),
            BytecodeLength: b.len(),
        };
        let pso: ID3D12PipelineState = unsafe {
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.root),
                VS: code(&self.vs),
                PS: code(&self.ps),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                InputLayout: D3D12_INPUT_LAYOUT_DESC {
                    pInputElementDescs: elements.as_ptr(),
                    NumElements: elements.len() as u32,
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            desc.RTVFormats[0] = format;
            desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                LogicOpEnable: false.into(),
                SrcBlend: D3D12_BLEND_ONE,
                DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D12_BLEND_OP_ADD,
                SrcBlendAlpha: D3D12_BLEND_INV_DEST_ALPHA,
                DestBlendAlpha: D3D12_BLEND_ONE,
                BlendOpAlpha: D3D12_BLEND_OP_ADD,
                LogicOp: D3D12_LOGIC_OP_NOOP,
                RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            device.CreateGraphicsPipelineState(&desc)?
        };
        self.pipelines.push((format, pso.clone()));
        Ok(pso)
    }

    fn take_view(&mut self) -> Option<u32> {
        let frame = self.frame;
        if let Some(i) = self.resting.iter().position(|&(at, _)| frame >= at + VIEW_REST) {
            let (_, view) = self.resting.swap_remove(i);
            self.free_views.push(view);
        }
        if let Some(view) = self.free_views.pop() {
            return Some(view);
        }
        (self.next_view < VIEWS).then(|| {
            self.next_view += 1;
            self.next_view - 1
        })
    }

    fn cpu_view(&self, view: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        let start = unsafe { self.heap.GetCPUDescriptorHandleForHeapStart() };
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + (view * self.step) as usize }
    }

    fn gpu_view(&self, view: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        let start = unsafe { self.heap.GetGPUDescriptorHandleForHeapStart() };
        D3D12_GPU_DESCRIPTOR_HANDLE { ptr: start.ptr + u64::from(view * self.step) }
    }

    pub(crate) fn set_textures(
        &mut self,
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        delta: &TexturesDelta,
        retired: &mut Vec<ID3D12Resource>,
    ) {
        for (id, image) in &delta.set {
            if let Err(e) = self.set_texture(host, list, *id, image, retired) {
                tracing::warn!(error = %e, ?id, "trainer: a texture not updated");
            }
        }
    }

    fn set_texture(
        &mut self,
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        id: TextureId,
        delta: &egui::epaint::ImageDelta,
        retired: &mut Vec<ID3D12Resource>,
    ) -> windows::core::Result<()> {
        let ImageData::Color(image) = &delta.image;
        let [w, h] = [image.size[0] as u32, image.size[1] as u32];
        if w == 0 || h == 0 {
            return Ok(());
        }
        let pitch = w
            .checked_mul(4)
            .and_then(|b| b.checked_next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT))
            .ok_or_else(windows::core::Error::empty)?;
        let size = u64::from(pitch).checked_mul(u64::from(h)).ok_or_else(windows::core::Error::empty)?;
        let upload = host.upload_buffer(crate::hostmem::Pool::Upload, size);
        let whole = delta.pos.is_none();
        let fresh = whole && self.textures.get(&id).is_none_or(|t| t.size != [w, h]);
        let [x, y] = delta.pos.map_or([0, 0], |p| [p[0] as u32, p[1] as u32]);
        let Some(right) = x.checked_add(w) else { return Ok(()) };
        let Some(bottom) = y.checked_add(h) else { return Ok(()) };
        if !fresh {
            let Some(existing) = self.textures.get(&id) else {
                return Ok(());
            };
            if right > existing.size[0] || bottom > existing.size[1] {
                return Ok(());
            }
        }
        let (upload, data) = upload.ok_or_else(windows::core::Error::empty)?;
        let fresh_tex = if fresh {
            let view = self.take_view().ok_or_else(windows::core::Error::empty)?;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(w),
                Height: h,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            let mut resource: Option<ID3D12Resource> = None;
            let created = unsafe {
                host.device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        None,
                        &mut resource,
                    )
                    .and_then(|()| resource.ok_or_else(windows::core::Error::empty))
            };
            let resource = match created {
                Ok(r) => r,
                Err(err) => {
                    self.free_views.push(view);
                    return Err(err);
                }
            };
            let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
                },
            };
            unsafe {
                host.device.CreateShaderResourceView(&resource, Some(&srv), self.cpu_view(view));
            }
            Some(Texture { resource, view, size: [w, h] })
        } else {
            None
        };
        unsafe {
            for (row, pixels) in image.pixels.chunks_exact(w as usize).take(h as usize).enumerate() {
                let to = data.add(row * pitch as usize);
                std::ptr::copy_nonoverlapping(pixels.as_ptr().cast::<u8>(), to, w as usize * 4);
            }
        }
        let target_res = fresh_tex
            .as_ref()
            .map(|t| &t.resource)
            .or_else(|| self.textures.get(&id).map(|t| &t.resource))
            .ok_or_else(windows::core::Error::empty)?;
        unsafe {
            if !fresh {
                list.ResourceBarrier(&[transition(
                    target_res,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
            }
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&upload),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                            Width: w,
                            Height: h,
                            Depth: 1,
                            RowPitch: pitch,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(target_res),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&to, x, y, 0, &from, None);
            list.ResourceBarrier(&[transition(
                target_res,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            )]);
        }
        retired.push(upload);
        if let Some(new_tex) = fresh_tex
            && let Some(old) = self.textures.insert(id, new_tex)
        {
            retired.push(old.resource);
            self.resting.push((self.frame, old.view));
        }
        Ok(())
    }

    pub(crate) fn free_textures(&mut self, delta: &TexturesDelta, retired: &mut Vec<ID3D12Resource>) {
        for id in &delta.free {
            if let Some(old) = self.textures.remove(id) {
                retired.push(old.resource);
                self.resting.push((self.frame, old.view));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint(
        &mut self,
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        target: &ID3D12Resource,
        format: DXGI_FORMAT,
        (width, height): (u32, u32),
        pixels_per_point: f32,
        primitives: &[ClippedPrimitive],
        retired: &mut Vec<ID3D12Resource>,
    ) -> windows::core::Result<()> {
        self.frame += 1;
        let meshes: Vec<(&egui::Rect, &egui::epaint::Mesh)> = primitives
            .iter()
            .filter_map(|p| match &p.primitive {
                Primitive::Mesh(mesh) if !mesh.indices.is_empty() => Some((&p.clip_rect, mesh)),
                _ => None,
            })
            .collect();
        if meshes.is_empty() {
            return Ok(());
        }
        let vertex_bytes: usize = meshes.iter().map(|(_, m)| m.vertices.len() * size_of::<Vertex>()).sum();
        let index_bytes: usize = meshes.iter().map(|(_, m)| m.indices.len() * 4).sum();
        let index_at = vertex_bytes.next_multiple_of(256);
        let need = (index_at + index_bytes) as u64;
        let (buffer, data) = host
            .upload_buffer(crate::hostmem::Pool::Upload, need.max(4096))
            .ok_or_else(windows::core::Error::empty)?;
        let pso = self.pipeline(&host.device, format)?;
        unsafe {
            let (mut v, mut i) = (0usize, index_at);
            for (_, mesh) in &meshes {
                let n = mesh.vertices.len() * size_of::<Vertex>();
                std::ptr::copy_nonoverlapping(mesh.vertices.as_ptr().cast::<u8>(), data.add(v), n);
                v += n;
                let n = mesh.indices.len() * 4;
                std::ptr::copy_nonoverlapping(mesh.indices.as_ptr().cast::<u8>(), data.add(i), n);
                i += n;
            }
        }
        let points = [width as f32 / pixels_per_point, height as f32 / pixels_per_point];
        let pq_out = u32::from(format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active());
        let constants = [
            points[0].to_bits(),
            points[1].to_bits(),
            u32::from(linear(format)),
            pq_out,
            crate::hdr::paper_white().to_bits(),
            0,
        ];
        unsafe {
            let base = buffer.GetGPUVirtualAddress();
            let rtv = host.rtv(0, Some(target), None);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            list.SetGraphicsRootSignature(&self.root);
            list.SetPipelineState(&pso);
            list.SetGraphicsRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.IASetVertexBuffers(
                0,
                Some(&[D3D12_VERTEX_BUFFER_VIEW {
                    BufferLocation: base,
                    SizeInBytes: vertex_bytes as u32,
                    StrideInBytes: size_of::<Vertex>() as u32,
                }]),
            );
            list.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: base + index_at as u64,
                SizeInBytes: index_bytes as u32,
                Format: DXGI_FORMAT_R32_UINT,
            }));
            list.RSSetViewports(&[D3D12_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]);
            let (mut first_vertex, mut first_index) = (0i32, 0u32);
            let mut bound: Option<u32> = None;
            for (clip, mesh) in &meshes {
                let count = mesh.indices.len() as u32;
                let texture = self.textures.get(&mesh.texture_id);
                if let (Some(rect), Some(texture)) = (scissor(**clip, pixels_per_point, (width, height)), texture) {
                    if bound != Some(texture.view) {
                        list.SetGraphicsRootDescriptorTable(1, self.gpu_view(texture.view));
                        bound = Some(texture.view);
                    }
                    list.RSSetScissorRects(&[rect]);
                    list.DrawIndexedInstanced(count, 1, first_index, first_vertex, 0);
                }
                first_vertex += mesh.vertices.len() as i32;
                first_index += count;
            }
        }
        retired.push(buffer);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scissors_stay_on_the_target() {
        let clip = egui::Rect::from_min_max(egui::pos2(-10.0, 5.0), egui::pos2(50.0, 2000.0));
        let r = scissor(clip, 2.0, (80, 100)).unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 10, 80, 100));
        let off = egui::Rect::from_min_max(egui::pos2(100.0, 0.0), egui::pos2(120.0, 10.0));
        assert!(scissor(off, 1.0, (80, 100)).is_none());
    }

    #[test]
    fn a_vertex_is_what_the_layout_says() {
        assert_eq!(size_of::<Vertex>(), 20);
        assert!(linear(DXGI_FORMAT_R16G16B16A16_FLOAT));
        assert!(!linear(DXGI_FORMAT_R10G10B10A2_UNORM));
    }
}

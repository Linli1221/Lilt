use std::sync::Arc;

use gpui::RenderImage;

use crate::color::bgra_to_render_image;

/// Embedded offline-compiled DXBC shader bytecode (zero runtime HLSL compilation).
pub const FULLSCREEN_VS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fullscreen.vs.cso"));
pub const BACKDROP_PS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/backdrop.ps.cso"));
pub const FLOW_PS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flow.ps.cso"));
pub const FOG_PS_CSO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fog.ps.cso"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderKind {
    Backdrop,
    Flow,
    Fog,
}

/// Constant buffer matching `cbuffer BackdropParams : register(b0)` in `shaders/common.hlsli`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ShaderParams {
    pub top: [f32; 4],
    pub foot: [f32; 4],
    pub shade: [f32; 4],
    pub cover_rect: [f32; 4],
    pub base_and_time: [f32; 4],
    pub fog_deep: [f32; 4],
    pub fog_color: [f32; 4],
    pub rect_size: [f32; 2],
    pub image0_size: [f32; 2],
    pub bass: f32,
    pub _pad: [f32; 3],
}

#[derive(Debug, thiserror::Error)]
pub enum D3d11Error {
    #[error("D3D11 initialization failed: {0}")]
    Init(String),
    #[error("D3D11 resource error: {0}")]
    Resource(String),
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use std::ptr;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
        D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
        ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState,
        ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER,
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC,
        D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CULL_NONE, D3D11_FILL_SOLID,
        D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_MAP_WRITE_DISCARD, D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_VIEW_DESC,
        D3D11_RESOURCE_MISC_FLAG, D3D11_RTV_DIMENSION_TEXTURE2D, D3D11_SAMPLER_DESC,
        D3D11_SDK_VERSION, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SUBRESOURCE_DATA,
        D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT,
        D3D11_USAGE_DYNAMIC, D3D11_USAGE_IMMUTABLE, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::IDXGIDevice3;
    use windows_core::Interface;

    struct RenderTargets {
        width: u32,
        height: u32,
        rt_tex: ID3D11Texture2D,
        rtv: ID3D11RenderTargetView,
        staging_tex: ID3D11Texture2D,
    }

    struct CoverTexture {
        key: u64,
        width: u32,
        height: u32,
        _tex: ID3D11Texture2D,
        srv: ID3D11ShaderResourceView,
    }

    /// Offscreen D3D11 shader pipeline using precompiled `.cso` bytecode.
    pub struct D3d11BackdropRenderer {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        is_warp: bool,
        vs: ID3D11VertexShader,
        ps_backdrop: ID3D11PixelShader,
        ps_flow: ID3D11PixelShader,
        ps_fog: ID3D11PixelShader,
        cbuffer: ID3D11Buffer,
        sampler: ID3D11SamplerState,
        rasterizer: ID3D11RasterizerState,
        targets: Option<RenderTargets>,
        cover: Option<CoverTexture>,
        trim_calls: u64,
    }

    impl D3d11BackdropRenderer {
        pub fn new() -> Result<Self, D3d11Error> {
            let (device, context, is_warp) = create_device()?;

            let vs = unsafe {
                let mut out: Option<ID3D11VertexShader> = None;
                device
                    .CreateVertexShader(FULLSCREEN_VS_CSO, None, Some(&mut out))
                    .map_err(|e| D3d11Error::Init(format!("CreateVertexShader: {e}")))?;
                out.ok_or_else(|| D3d11Error::Init("null vertex shader".into()))?
            };

            let ps_backdrop = create_ps(&device, BACKDROP_PS_CSO, "backdrop")?;
            let ps_flow = create_ps(&device, FLOW_PS_CSO, "flow")?;
            let ps_fog = create_ps(&device, FOG_PS_CSO, "fog")?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<ShaderParams>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let cbuffer = unsafe {
                let mut out: Option<ID3D11Buffer> = None;
                device
                    .CreateBuffer(&cb_desc, None, Some(&mut out))
                    .map_err(|e| D3d11Error::Init(format!("CreateBuffer: {e}")))?;
                out.ok_or_else(|| D3d11Error::Init("null constant buffer".into()))?
            };

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let sampler = unsafe {
                let mut out: Option<ID3D11SamplerState> = None;
                device
                    .CreateSamplerState(&samp_desc, Some(&mut out))
                    .map_err(|e| D3d11Error::Init(format!("CreateSamplerState: {e}")))?;
                out.ok_or_else(|| D3d11Error::Init("null sampler".into()))?
            };

            let rast_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                FrontCounterClockwise: false.into(),
                DepthBias: 0,
                DepthBiasClamp: 0.0,
                SlopeScaledDepthBias: 0.0,
                DepthClipEnable: false.into(),
                ScissorEnable: false.into(),
                MultisampleEnable: false.into(),
                AntialiasedLineEnable: false.into(),
            };
            let rasterizer = unsafe {
                let mut out: Option<ID3D11RasterizerState> = None;
                device
                    .CreateRasterizerState(&rast_desc, Some(&mut out))
                    .map_err(|e| D3d11Error::Init(format!("CreateRasterizerState: {e}")))?;
                out.ok_or_else(|| D3d11Error::Init("null rasterizer".into()))?
            };

            Ok(Self {
                device,
                context,
                is_warp,
                vs,
                ps_backdrop,
                ps_flow,
                ps_fog,
                cbuffer,
                sampler,
                rasterizer,
                targets: None,
                cover: None,
                trim_calls: 0,
            })
        }

        pub fn is_warp(&self) -> bool {
            self.is_warp
        }

        pub fn has_allocated_targets(&self) -> bool {
            self.targets.is_some() || self.cover.is_some()
        }

        pub fn target_dimensions(&self) -> Option<(u32, u32)> {
            self.targets.as_ref().map(|t| (t.width, t.height))
        }

        pub fn trim_calls(&self) -> u64 {
            self.trim_calls
        }

        pub fn upload_cover_rgba(
            &mut self,
            key: u64,
            width: u32,
            height: u32,
            rgba: &[u8],
        ) -> Result<(), D3d11Error> {
            if width == 0 || height == 0 || rgba.len() < (width * height * 4) as usize {
                self.cover = None;
                return Ok(());
            }
            if let Some(existing) = &self.cover {
                if existing.key == key && existing.width == width && existing.height == height {
                    return Ok(());
                }
            }
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: rgba.as_ptr().cast(),
                SysMemPitch: width * 4,
                SysMemSlicePitch: 0,
            };
            let tex = unsafe {
                let mut out: Option<ID3D11Texture2D> = None;
                self.device
                    .CreateTexture2D(&desc, Some(&init), Some(&mut out))
                    .map_err(|e| D3d11Error::Resource(format!("CreateTexture2D cover: {e}")))?;
                out.ok_or_else(|| D3d11Error::Resource("null cover texture".into()))?
            };
            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D.MostDetailedMip = 0;
            srv_desc.Anonymous.Texture2D.MipLevels = 1;
            let srv = unsafe {
                let mut out: Option<ID3D11ShaderResourceView> = None;
                self.device
                    .CreateShaderResourceView(&tex, Some(&srv_desc), Some(&mut out))
                    .map_err(|e| D3d11Error::Resource(format!("CreateSRV cover: {e}")))?;
                out.ok_or_else(|| D3d11Error::Resource("null cover SRV".into()))?
            };
            self.cover = Some(CoverTexture {
                key,
                width,
                height,
                _tex: tex,
                srv,
            });
            Ok(())
        }

        pub fn clear_cover(&mut self) {
            self.cover = None;
        }

        fn ensure_targets(&mut self, width: u32, height: u32) -> Result<(), D3d11Error> {
            let width = width.max(1);
            let height = height.max(1);
            if let Some(t) = &self.targets {
                if t.width == width && t.height == height {
                    return Ok(());
                }
            }
            self.targets = None;

            let rt_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let rt_tex = unsafe {
                let mut out: Option<ID3D11Texture2D> = None;
                self.device
                    .CreateTexture2D(&rt_desc, None, Some(&mut out))
                    .map_err(|e| D3d11Error::Resource(format!("CreateTexture2D RT: {e}")))?;
                out.ok_or_else(|| D3d11Error::Resource("null RT texture".into()))?
            };

            let rtv_desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let rtv = unsafe {
                let mut out: Option<ID3D11RenderTargetView> = None;
                self.device
                    .CreateRenderTargetView(&rt_tex, Some(&rtv_desc), Some(&mut out))
                    .map_err(|e| D3d11Error::Resource(format!("CreateRenderTargetView: {e}")))?;
                out.ok_or_else(|| D3d11Error::Resource("null RTV".into()))?
            };

            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: D3D11_RESOURCE_MISC_FLAG(0).0 as u32,
            };
            let staging_tex = unsafe {
                let mut out: Option<ID3D11Texture2D> = None;
                self.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut out))
                    .map_err(|e| D3d11Error::Resource(format!("CreateTexture2D staging: {e}")))?;
                out.ok_or_else(|| D3d11Error::Resource("null staging texture".into()))?
            };

            self.targets = Some(RenderTargets {
                width,
                height,
                rt_tex,
                rtv,
                staging_tex,
            });
            Ok(())
        }

        /// Renders the chosen shader offscreen to `DXGI_FORMAT_B8G8R8A8_UNORM` and reads back BGRA bytes.
        pub fn render_offscreen_bgra(
            &mut self,
            kind: ShaderKind,
            width: u32,
            height: u32,
            params: &ShaderParams,
        ) -> Result<Vec<u8>, D3d11Error> {
            self.ensure_targets(width, height)?;
            let targets = self.targets.as_ref().expect("targets ensured");

            let mut actual_params = *params;
            actual_params.rect_size = [targets.width as f32, targets.height as f32];
            if let Some(cover) = &self.cover {
                actual_params.image0_size = [cover.width as f32, cover.height as f32];
            } else {
                actual_params.image0_size = [0.0, 0.0];
            }

            unsafe {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(
                        &self.cbuffer,
                        0,
                        D3D11_MAP_WRITE_DISCARD,
                        0,
                        Some(&mut mapped),
                    )
                    .map_err(|e| D3d11Error::Resource(format!("Map cbuffer: {e}")))?;
                ptr::copy_nonoverlapping(
                    (&actual_params as *const ShaderParams).cast::<u8>(),
                    mapped.pData.cast::<u8>(),
                    std::mem::size_of::<ShaderParams>(),
                );
                self.context.Unmap(&self.cbuffer, 0);

                self.context.IASetInputLayout(None);
                self.context
                    .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.context.RSSetState(&self.rasterizer);
                let vp = [D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: targets.width as f32,
                    Height: targets.height as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }];
                self.context.RSSetViewports(Some(&vp));
                let rtvs = [Some(targets.rtv.clone())];
                self.context.OMSetRenderTargets(Some(&rtvs), None);
                self.context.OMSetBlendState(None, None, u32::MAX);

                self.context.VSSetShader(&self.vs, None);
                let ps = match kind {
                    ShaderKind::Backdrop => &self.ps_backdrop,
                    ShaderKind::Flow => &self.ps_flow,
                    ShaderKind::Fog => &self.ps_fog,
                };
                self.context.PSSetShader(ps, None);
                let cbs = [Some(self.cbuffer.clone())];
                self.context.PSSetConstantBuffers(0, Some(&cbs));
                let samps = [Some(self.sampler.clone())];
                self.context.PSSetSamplers(0, Some(&samps));
                let srvs = [self.cover.as_ref().map(|c| c.srv.clone())];
                self.context.PSSetShaderResources(0, Some(&srvs));

                self.context.Draw(3, 0);

                // Unbind SRV/RTV before staging copy.
                self.context.PSSetShaderResources(0, Some(&[None]));
                self.context.OMSetRenderTargets(Some(&[None]), None);

                self.context
                    .CopyResource(&targets.staging_tex, &targets.rt_tex);

                let mut read_mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(
                        &targets.staging_tex,
                        0,
                        D3D11_MAP_READ,
                        0,
                        Some(&mut read_mapped),
                    )
                    .map_err(|e| D3d11Error::Resource(format!("Map staging: {e}")))?;

                let row_bytes = (targets.width as usize) * 4;
                let mut bgra = vec![0u8; row_bytes * (targets.height as usize)];
                let pitch = read_mapped.RowPitch as usize;
                let src_base = read_mapped.pData.cast::<u8>();
                for y in 0..(targets.height as usize) {
                    let src_row = src_base.add(y * pitch);
                    let dst_row = bgra.as_mut_ptr().add(y * row_bytes);
                    ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
                }
                self.context.Unmap(&targets.staging_tex, 0);
                Ok(bgra)
            }
        }

        pub fn render_to_render_image(
            &mut self,
            kind: ShaderKind,
            width: u32,
            height: u32,
            params: &ShaderParams,
        ) -> Result<Arc<RenderImage>, D3d11Error> {
            let w = width.max(1);
            let h = height.max(1);
            let bgra = self.render_offscreen_bgra(kind, w, h, params)?;
            bgra_to_render_image(w, h, bgra)
                .ok_or_else(|| D3d11Error::Resource("failed to construct GPUI RenderImage".into()))
        }

        /// Releases offscreen render targets, staging buffer, and cover texture.
        pub fn release_render_targets(&mut self) {
            self.targets = None;
            self.cover = None;
            unsafe {
                self.context.ClearState();
                self.context.Flush();
            }
        }

        /// Flushes pending D3D11 work and invokes `IDXGIDevice3::Trim()` to shed DXGI working set.
        pub fn trim_dxgi(&mut self) {
            unsafe {
                self.context.Flush();
                if let Ok(dxgi_dev3) = self.device.cast::<IDXGIDevice3>() {
                    dxgi_dev3.Trim();
                    self.trim_calls += 1;
                }
            }
        }
    }

    fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext, bool), D3d11Error> {
        let feature_levels = [D3D_FEATURE_LEVEL_11_0];
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        for (driver, is_warp) in [
            (D3D_DRIVER_TYPE_HARDWARE, false),
            (D3D_DRIVER_TYPE_WARP, true),
        ] {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let res = unsafe {
                D3D11CreateDevice(
                    None,
                    driver,
                    HMODULE::default(),
                    flags,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
            };
            if res.is_ok() {
                if let (Some(d), Some(c)) = (device, context) {
                    return Ok((d, c, is_warp));
                }
            }
        }
        Err(D3d11Error::Init(
            "neither hardware nor WARP D3D11 device could be created".into(),
        ))
    }

    fn create_ps(
        device: &ID3D11Device,
        cso: &[u8],
        label: &str,
    ) -> Result<ID3D11PixelShader, D3d11Error> {
        unsafe {
            let mut out: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(cso, None, Some(&mut out))
                .map_err(|e| D3d11Error::Init(format!("CreatePixelShader({label}): {e}")))?;
            out.ok_or_else(|| D3d11Error::Init(format!("null pixel shader ({label})")))
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::*;

    pub struct D3d11BackdropRenderer {
        trim_calls: u64,
    }

    impl D3d11BackdropRenderer {
        pub fn new() -> Result<Self, D3d11Error> {
            Ok(Self { trim_calls: 0 })
        }

        pub fn is_warp(&self) -> bool {
            false
        }

        pub fn has_allocated_targets(&self) -> bool {
            false
        }

        pub fn target_dimensions(&self) -> Option<(u32, u32)> {
            None
        }

        pub fn trim_calls(&self) -> u64 {
            self.trim_calls
        }

        pub fn upload_cover_rgba(
            &mut self,
            _key: u64,
            _width: u32,
            _height: u32,
            _rgba: &[u8],
        ) -> Result<(), D3d11Error> {
            Ok(())
        }

        pub fn clear_cover(&mut self) {}

        pub fn render_offscreen_bgra(
            &mut self,
            _kind: ShaderKind,
            width: u32,
            height: u32,
            _params: &ShaderParams,
        ) -> Result<Vec<u8>, D3d11Error> {
            Ok(vec![255u8; (width.max(1) * height.max(1) * 4) as usize])
        }

        pub fn render_to_render_image(
            &mut self,
            kind: ShaderKind,
            width: u32,
            height: u32,
            params: &ShaderParams,
        ) -> Result<Arc<RenderImage>, D3d11Error> {
            let w = width.max(1);
            let h = height.max(1);
            let bgra = self.render_offscreen_bgra(kind, w, h, params)?;
            bgra_to_render_image(w, h, bgra)
                .ok_or_else(|| D3d11Error::Resource("failed to construct GPUI RenderImage".into()))
        }

        pub fn release_render_targets(&mut self) {}

        pub fn trim_dxgi(&mut self) {
            self.trim_calls += 1;
        }
    }
}

pub use imp::D3d11BackdropRenderer;

//! Draws YUV pictures with the shader that production uses and checks the
//! colours against the formula, for both ranges and both matrices.

use super::*;
use crate::draw_support;
use device_manager::YuvColorRange;

const WIDTH: u32 = 64;

/// Y, U and V of one column: steps through dark, bright and coloured values.
fn yuv(column: u32) -> [u8; 3] {
    [(column * 4) as u8, (column * 29 % 256) as u8, (column * 83 % 256) as u8]
}

fn expected([y, u, v]: [u8; 3], range: YuvColorRange, [kv_r, ku_g, kv_g, ku_b]: [f32; 4]) -> [f32; 3] {
    let (y, u, v) = (f32::from(y), f32::from(u), f32::from(v));
    let (y, u, v) = match range {
        YuvColorRange::Full => (y / 255.0, u / 255.0 - 0.5, v / 255.0 - 0.5),
        YuvColorRange::Limited => ((y - 16.0) / 219.0, (u - 16.0) / 224.0 - 0.5, (v - 16.0) / 224.0 - 0.5),
    };
    [y + kv_r * v, y + ku_g * u + kv_g * v, y + ku_b * u].map(|c| c.clamp(0.0, 1.0) * 255.0)
}

fn plane(gpu: &(wgpu::Device, wgpu::Queue), format: TextureFormat, bytes: &[u8]) -> wgpu::TextureView {
    let size = Extent3d { width: WIDTH, height: 1, depth_or_array_layers: 1 };
    let texture = gpu.0.create_texture_with_data(
        &gpu.1,
        &wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        bytes,
    );
    texture.create_view(&TextureViewDescriptor::default())
}

/// Draws one row with a triangle over the whole target.
fn draw(gpu: &(wgpu::Device, wgpu::Queue), shader: &str, y: &wgpu::TextureView, uv: &wgpu::TextureView) -> Vec<u8> {
    let (device, queue) = gpu;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(shader.into()),
    });
    let whole = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(
            "struct Out { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }
            @vertex fn main(@builtin(vertex_index) i: u32) -> Out {
                let uv = vec2<f32>(f32(i & 1u) * 2.0, f32(i >> 1u) * 2.0);
                return Out(vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv);
            }"
            .into(),
        ),
    });
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: VertexState {
            module: &whole,
            entry_point: Some("main"),
            buffers: &[],
            compilation_options: PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            targets: &[Some(TextureFormat::Rgba8Unorm.into())],
            compilation_options: PipelineCompilationOptions::default(),
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..Default::default()
    });
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            entry(0, wgpu::BindingResource::TextureView(y)),
            entry(1, wgpu::BindingResource::TextureView(uv)),
            entry(2, wgpu::BindingResource::Sampler(&sampler)),
            entry(3, wgpu::BindingResource::Sampler(&sampler)),
        ],
    });
    draw_support::render_and_read(device, queue, [WIDTH, 1], Vec::new(), &mut |pass| {
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    })
}

#[test]
fn yuv_pictures_have_the_colours_of_the_formula() {
    let Some(gpu) = draw_support::gpu() else {
        eprintln!("no wgpu adapter — skipping YUV colour test");
        return;
    };
    let y: Vec<u8> = (0..WIDTH).map(|column| yuv(column)[0]).collect();
    let uv: Vec<u8> = (0..WIDTH).flat_map(|column| [yuv(column)[1], yuv(column)[2]]).collect();
    let y = plane(&gpu, TextureFormat::R8Unorm, &y);
    let uv = plane(&gpu, TextureFormat::Rg8Unorm, &uv);
    let bt709 = [BT709_KV_R, BT709_KU_G, BT709_KV_G, BT709_KU_B];
    let bt601 = [BT601_KV_R, BT601_KU_G, BT601_KV_G, BT601_KU_B];
    for range in [YuvColorRange::Full, YuvColorRange::Limited] {
        for matrix in [bt709, bt601] {
            let [kv_r, ku_g, kv_g, ku_b] = matrix;
            let shader = generate_yuv_shader(range, 0.0, 1.0, kv_r, ku_g, kv_g, ku_b);
            let pixels = draw(&gpu, &shader, &y, &uv);
            for (column, pixel) in (0..WIDTH).zip(pixels.chunks_exact(4)) {
                let want = expected(yuv(column), range, matrix);
                let close = want.iter().zip(pixel).all(|(want, got)| (want - f32::from(*got)).abs() <= 1.0);
                assert!(close, "{range:?} {matrix:?} column {column}: {want:?}, drawn {pixel:?}");
            }
        }
    }
}

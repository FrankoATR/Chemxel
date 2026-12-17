//! Frame orchestration: uploads, raymarch compute pass, blit, overlay, present.

use glam::{DVec3, Vec3};
use mv_core::ChunkPos;
use mv_world::Chunk;

use crate::blit::BlitPass;
use crate::bodies::{BodyInstance, BodyVolume};
use crate::camera::Camera;
use crate::context::{GpuContext, SurfaceSize};
use crate::gpu_volume::{GpuVolume, MaterialGpu, UploadStats, VolumeDesc, VolumeStats};
use crate::heat::{HeatField, HeatVolume};
use crate::particles::{DropGpu, ParticleGpu, ParticlePass};
use crate::raymarch::{FrameUniform, RaymarchPass};

/// Per-frame information returned to the caller (for overlays and logs).
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameStats {
    /// Whether a frame was actually presented (false when the surface was skipped).
    pub presented: bool,
}

/// Brush sphere highlighted in the frame, in world microvoxel coordinates.
#[derive(Debug, Clone, Copy)]
pub struct BrushPreview {
    pub center: DVec3,
    pub radius: f32,
    /// A cube of half edge `radius` instead of a sphere.
    pub cube: bool,
}

/// What an overlay (e.g. the debug UI) needs to draw on top of the frame.
#[derive(Debug)]
pub struct OverlayTarget<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    /// Swapchain view (format [`GpuContext::overlay_format`], i.e. not sRGB),
    /// already containing the tonemapped frame.
    pub view: &'a wgpu::TextureView,
    pub size: SurfaceSize,
}

/// Top-level renderer. Owns the GPU context, the voxel volume and every pass.
#[derive(Debug)]
pub struct Renderer {
    ctx: GpuContext,
    volume: GpuVolume,
    raymarch: RaymarchPass,
    blit: BlitPass,
    heat: HeatVolume,
    bodies: BodyVolume,
    particles: ParticlePass,
    /// Scratch buffer for the particles converted to the GPU layout.
    particle_scratch: Vec<ParticleGpu>,
    drop_scratch: Vec<DropGpu>,
    /// Seconds, for animations (the blinking outline of dropped items).
    time: f32,
    heat_view: bool,
    ambient: f32,
    sky: Sky,
    /// Fog: distance where it starts and coefficient k (see `set_view_distance`).
    fog_start: f32,
    fog_k: f32,
    lighting: Lighting,
    /// Camera of the previous frame (world position and axes), for reprojecting
    /// the indirect light history (ADR 016).
    prev_camera: Option<(DVec3, Vec3, Vec3, Vec3)>,
    frame_index: u32,
}

/// Weight of each new indirect light sample in the accumulated history. A pixel
/// takes a new sample one frame in four, so the result averages about its last
/// 1/GI_BLEND samples, over 4/GI_BLEND frames (ADR 016).
const GI_BLEND: f32 = 0.2;

/// A dropped item to draw this frame (ADR 017).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropInstance {
    /// Centre in world microvoxels.
    pub position: DVec3,
    /// Half the edge of its cube, in voxels.
    pub half: f32,
    /// Linear RGB.
    pub color: [f32; 4],
}

/// A particle to draw this frame (ADR 015).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParticleInstance {
    /// Centre in world microvoxels.
    pub position: DVec3,
    /// Radius in voxels.
    pub radius: f32,
    /// Linear RGB (above 1 glows) and opacity.
    pub color: [f32; 4],
}

/// Sun, moon and sky colours (ADR 019). The default is the fixed daylight of
/// earlier milestones; the game sets one per frame from the time of day.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sky {
    /// Direction towards the light that casts shadows (the sun, or the moon at
    /// night).
    pub light_dir: Vec3,
    /// Its colour times its strength (linear RGB).
    pub light_color: Vec3,
    /// Whether the light is the sun (drawn as a bright disk) or the moon.
    pub sun: bool,
    pub zenith: Vec3,
    pub horizon: Vec3,
    /// Strength of the ambient sky light, 1 by day.
    pub ambient: f32,
    /// 0..1: how dark the sky is (stars fade in).
    pub night: f32,
}

impl Sky {
    /// Daylight with the sun towards `dir`.
    pub fn day(dir: Vec3) -> Self {
        Self {
            light_dir: dir.try_normalize().unwrap_or(Vec3::Y),
            light_color: Vec3::new(1.0, 0.92, 0.78),
            sun: true,
            zenith: Vec3::new(0.18, 0.36, 0.72),
            horizon: Vec3::new(0.62, 0.74, 0.88),
            ambient: 1.0,
            night: 0.0,
        }
    }
}

impl Default for Sky {
    fn default() -> Self {
        Self::day(Lighting::default().sun_dir)
    }
}

/// Lighting quality settings (milestone 7, ADR 010).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lighting {
    /// Direction towards the sun (normalised by the renderer).
    pub sun_dir: Vec3,
    /// Max length of shadow rays, in voxels (0 disables shadows).
    pub shadow_distance: f32,
    /// Ambient occlusion strength, 0..1 (0 disables it and the emissive glow).
    pub ao_strength: f32,
    /// How much the shading normal is smoothed over neighbouring voxels, 0..1
    /// (0 = flat voxel faces).
    pub smooth_normals: f32,
    /// Per-voxel brightness noise, 0..1 (1 = the original strong noise).
    pub color_noise: f32,
    /// Global illumination: max length of the bounce rays in voxels (0 = off, ADR
    /// 016).
    pub gi_distance: f32,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            sun_dir: Vec3::new(0.55, 0.62, 0.32),
            shadow_distance: 768.0,
            ao_strength: 0.8,
            smooth_normals: 0.5,
            color_noise: 0.3,
            gi_distance: 96.0,
        }
    }
}

impl Renderer {
    pub fn new(ctx: GpuContext, volume: &VolumeDesc) -> Self {
        let heat = HeatVolume::new(&ctx.device, volume.dims, volume.heat_capacity);
        let bodies = BodyVolume::new(
            &ctx.device,
            volume.body_capacity,
            volume.body_voxel_capacity,
        );
        let particle_capacity = volume.particle_capacity;
        let volume = GpuVolume::new(&ctx.device, volume);
        let raymarch = RaymarchPass::new(&ctx.device, &volume, &heat, &bodies, ctx.size());
        let particles = ParticlePass::new(
            &ctx.device,
            particle_capacity,
            raymarch.uniform(),
            raymarch.output_view(),
            ctx.size(),
        );
        let blit = BlitPass::new(
            &ctx.device,
            ctx.surface_format(),
            raymarch.output_view(),
            particles.target(),
        );
        Self {
            ctx,
            volume,
            raymarch,
            blit,
            heat,
            bodies,
            particles,
            particle_scratch: Vec::new(),
            drop_scratch: Vec::new(),
            time: 0.0,
            heat_view: false,
            ambient: 20.0,
            sky: Sky::default(),
            fog_start: 0.0,
            fog_k: 0.0,
            lighting: Lighting::default(),
            prev_camera: None,
            frame_index: 0,
        }
    }

    pub fn context(&self) -> &GpuContext {
        &self.ctx
    }

    pub fn volume_stats(&self) -> VolumeStats {
        self.volume.stats()
    }

    pub fn resize(&mut self, size: SurfaceSize) {
        if size.is_empty() {
            return;
        }
        self.ctx.resize(size);
        self.raymarch.resize(
            &self.ctx.device,
            &self.volume,
            &self.heat,
            &self.bodies,
            size,
        );
        self.particles.resize(
            &self.ctx.device,
            self.raymarch.uniform(),
            self.raymarch.output_view(),
            size,
        );
        self.blit.set_source(
            &self.ctx.device,
            self.raymarch.output_view(),
            self.particles.target(),
        );
    }

    /// Dropped items to draw from now on (ADR 017), and the time in seconds for
    /// their blinking outline.
    pub fn set_drops(&mut self, drops: &[DropInstance], time: f32) {
        let origin = self.volume.origin().origin().0.as_dvec3();
        self.time = time;
        self.drop_scratch.clear();
        self.drop_scratch.extend(drops.iter().map(|d| {
            let c = (d.position - origin).as_vec3();
            DropGpu {
                pos_half: [c.x, c.y, c.z, d.half],
                color: d.color,
            }
        }));
        self.particles
            .set_drops(&self.ctx.queue, &self.drop_scratch);
    }

    /// Particles to draw from now on (ADR 015), in world coordinates.
    pub fn set_particles(&mut self, particles: &[ParticleInstance]) {
        let origin = self.volume.origin().origin().0.as_dvec3();
        self.particle_scratch.clear();
        self.particle_scratch.extend(particles.iter().map(|p| {
            let c = (p.position - origin).as_vec3();
            ParticleGpu {
                pos_size: [c.x, c.y, c.z, p.radius],
                color: p.color,
            }
        }));
        self.particles.set(&self.ctx.queue, &self.particle_scratch);
    }

    pub fn set_materials(&mut self, materials: &[MaterialGpu]) {
        self.volume.set_materials(&self.ctx.queue, materials);
    }

    /// Distance in microvoxels at which fog fully hides the scene (the edge of the
    /// loaded world). Fog starts at half of it.
    pub fn set_view_distance(&mut self, voxels: f32) {
        // 1 - exp(-((t - start) * k)^2) reaches ~0.97 at t = distance.
        self.fog_start = 0.5 * voxels;
        let span = voxels - self.fog_start;
        self.fog_k = if span > 0.0 { 1.9 / span } else { 0.0 };
    }

    /// Sets the sun direction and the shadow / ambient occlusion quality. The sun
    /// is fixed daylight until `set_sky` changes it.
    pub fn set_lighting(&mut self, lighting: Lighting) {
        self.lighting = lighting;
        self.sky = Sky::day(lighting.sun_dir);
    }

    /// Sun or moon and sky colours for this frame (day and night, ADR 019).
    pub fn set_sky(&mut self, sky: Sky) {
        self.sky = Sky {
            light_dir: sky.light_dir.try_normalize().unwrap_or(Vec3::Y),
            ..sky
        };
    }

    pub fn lighting(&self) -> Lighting {
        self.lighting
    }

    /// Enables the heat-map view. While on, call `upload_heat` each frame.
    pub fn set_heat_view(&mut self, on: bool) {
        self.heat_view = on;
    }

    pub fn heat_view(&self) -> bool {
        self.heat_view
    }

    /// Uploads the temperature fields shown by the heat view; chunks without one
    /// are drawn at `ambient`.
    pub fn upload_heat<'a>(
        &mut self,
        ambient: f32,
        fields: impl Iterator<Item = (ChunkPos, &'a HeatField)>,
    ) {
        self.ambient = ambient;
        self.heat.upload(
            &self.ctx.queue,
            self.volume.origin(),
            self.volume.dims(),
            fields,
        );
    }

    /// Sets the rigid bodies drawn from now on (call every frame they move).
    pub fn set_bodies(&mut self, bodies: &[BodyInstance<'_>]) {
        let origin = self.volume.origin().origin().0.as_dvec3();
        self.bodies.upload(&self.ctx.queue, origin, bodies);
    }

    /// Moves the rendered window of chunks so its minimum corner is `origin`.
    pub fn set_volume_origin(&mut self, origin: ChunkPos) {
        self.volume.set_origin(origin);
    }

    /// Size of the rendered window, in chunks.
    pub fn volume_dims(&self) -> glam::UVec3 {
        self.volume.dims()
    }

    /// Uploads the dirty bricks of a chunk. Cheap if nothing changed.
    pub fn upload_chunk(&mut self, pos: ChunkPos, chunk: &mut Chunk) -> UploadStats {
        self.volume.upload_chunk(&self.ctx.queue, pos, chunk)
    }

    /// Frees the GPU copy of a chunk.
    pub fn remove_chunk(&mut self, pos: ChunkPos) -> UploadStats {
        self.volume.remove_chunk(pos)
    }

    /// Renders and presents one frame from `camera`'s point of view. `overlay` records
    /// extra drawing onto the swapchain view after the voxel image and returns command
    /// buffers that must run before the frame's main encoder.
    pub fn render(
        &mut self,
        camera: &Camera,
        brush: Option<BrushPreview>,
        overlay: impl FnOnce(&OverlayTarget<'_>, &mut wgpu::CommandEncoder) -> Vec<wgpu::CommandBuffer>,
    ) -> FrameStats {
        let _span = tracing::trace_span!("render").entered();
        self.volume.flush(&self.ctx.queue);

        let Some(frame) = self.ctx.acquire_frame() else {
            return FrameStats { presented: false };
        };
        let target = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let uniform = self.frame_uniform(camera, brush);
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        self.raymarch
            .dispatch(&self.ctx.queue, &mut encoder, &uniform);
        self.prev_camera = Some((
            camera.position,
            camera.forward(),
            camera.right(),
            camera.up(),
        ));
        self.frame_index = self.frame_index.wrapping_add(1);
        self.particles.draw(&mut encoder);
        self.blit.draw(&mut encoder, &target);
        let overlay_view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.ctx.overlay_format()),
            ..Default::default()
        });
        let mut before = overlay(
            &OverlayTarget {
                device: &self.ctx.device,
                queue: &self.ctx.queue,
                view: &overlay_view,
                size: self.ctx.size(),
            },
            &mut encoder,
        );
        before.push(encoder.finish());
        self.ctx.queue.submit(before);
        self.ctx.queue.present(frame);
        FrameStats { presented: true }
    }

    fn frame_uniform(&self, camera: &Camera, brush: Option<BrushPreview>) -> FrameUniform {
        let size = self.ctx.size();
        // Subtract in f64 so the shader works with small, precise coordinates.
        let origin = self.volume.origin().origin().0.as_dvec3();
        let rel = (camera.position - origin).as_vec3();
        let dims = self.volume.dims();
        let v4 = |v: Vec3| [v.x, v.y, v.z, 0.0];
        // The previous camera relative to the current origin (the volume window may
        // have moved since).
        let (pp, pf, pr, pu) = self.prev_camera.unwrap_or((
            camera.position,
            camera.forward(),
            camera.right(),
            camera.up(),
        ));
        let prev = ((pp - origin).as_vec3(), pf, pr, pu);
        let brush_cube = brush.is_some_and(|b| b.cube);
        let brush = brush.map_or([0.0; 4], |b| {
            let c = (b.center - origin).as_vec3();
            [c.x, c.y, c.z, b.radius]
        });
        FrameUniform {
            camera_pos: v4(rel),
            forward: v4(camera.forward()),
            right: v4(camera.right()),
            up: v4(camera.up()),
            projection: [
                (camera.fov_y * 0.5).tan(),
                size.width as f32 / size.height.max(1) as f32,
                size.width as f32,
                size.height as f32,
            ],
            sun_dir: v4(self.sky.light_dir),
            brush,
            fog: [self.fog_k, self.fog_start, self.ambient, 0.0],
            volume_dims: [
                dims.x,
                dims.y,
                dims.z,
                u32::from(self.heat_view) | (u32::from(brush_cube) << 1),
            ],
            bodies: [self.bodies.count(), 0, 0, 0],
            lighting: [
                self.lighting.shadow_distance.max(0.0),
                self.lighting.ao_strength.clamp(0.0, 1.0),
                self.lighting.smooth_normals.clamp(0.0, 1.0),
                self.lighting.color_noise.clamp(0.0, 1.0),
            ],
            gi: [
                self.lighting.gi_distance.max(0.0),
                GI_BLEND,
                self.frame_index as f32,
                self.time,
            ],
            prev_pos: v4(prev.0),
            prev_forward: v4(prev.1),
            prev_right: v4(prev.2),
            prev_up: v4(prev.3),
            light_color: [
                self.sky.light_color.x,
                self.sky.light_color.y,
                self.sky.light_color.z,
                f32::from(u8::from(self.sky.sun)),
            ],
            sky_zenith: [
                self.sky.zenith.x,
                self.sky.zenith.y,
                self.sky.zenith.z,
                self.sky.night.clamp(0.0, 1.0),
            ],
            sky_horizon: [
                self.sky.horizon.x,
                self.sky.horizon.y,
                self.sky.horizon.z,
                self.sky.ambient.max(0.0),
            ],
        }
    }
}

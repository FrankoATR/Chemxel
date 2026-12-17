// Dropped items (ADR 017): small cubes of their material with a bright, blinking,
// semi-transparent white outline about two pixels wide on screen. Drawn into the
// particle target (premultiplied alpha) before the particles, hidden behind voxels
// with the distance the raymarch keeps in its alpha channel. An item with a
// negative alpha is a crack overlay instead (ADR 018): dark jagged lines on a voxel
// being broken, more of them as `-alpha` (the progress, 0..1) grows. An alpha of 2
// or more is a part of a creature (ADR 019): lit like the items but without the
// outline, and self-lit by `alpha - 2` (1: glowing eyes).

struct Frame {
    camera_pos: vec4<f32>,
    forward: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    projection: vec4<f32>,  // x: tan(fov_y / 2), y: aspect ratio, z: width, w: height
    sun_dir: vec4<f32>,
    brush: vec4<f32>,
    fog: vec4<f32>,         // x: k, y: start
    volume_dims: vec4<u32>,
    bodies: vec4<u32>,
    lighting: vec4<f32>,
    gi: vec4<f32>,          // w: time in seconds (blinking)
    prev_pos: vec4<f32>,
    prev_forward: vec4<f32>,
    prev_right: vec4<f32>,
    prev_up: vec4<f32>,
    light_color: vec4<f32>, // rgb: sun or moon light (ADR 019)
    sky_zenith: vec4<f32>,
    sky_horizon: vec4<f32>, // w: ambient sky light
};

struct DropItem {
    pos_half: vec4<f32>,  // xyz: centre (volume-relative voxels), w: half edge
    color: vec4<f32>,     // linear rgb; a < 0: crack overlay with progress -a; a >= 2: creature
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> items: array<DropItem>;
@group(0) @binding(2) var scene: texture_2d<f32>;

// The 36 vertices of a cube (two triangles per face), as corner indices.
const CORNERS: array<u32, 36> = array<u32, 36>(
    0u, 2u, 1u, 1u, 2u, 3u,   // -z
    4u, 5u, 6u, 5u, 7u, 6u,   // +z
    0u, 1u, 4u, 1u, 5u, 4u,   // -y
    2u, 6u, 3u, 3u, 6u, 7u,   // +y
    0u, 4u, 2u, 2u, 4u, 6u,   // -x
    1u, 3u, 5u, 3u, 7u, 5u,   // +x
);

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec3<f32>,   // -1..1 on the cube
    @location(1) world: vec3<f32>,   // volume-relative position
    @location(2) color: vec3<f32>,
    @location(3) @interpolate(flat) face: u32,
    @location(4) @interpolate(flat) crack: f32,
    // < 0: dropped item (outline); >= 0: creature part, self-lit by this much.
    @location(5) @interpolate(flat) glow: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    let item = items[ii];
    let c = CORNERS[vi];
    let local = vec3<f32>(f32(c & 1u), f32((c >> 1u) & 1u), f32((c >> 2u) & 1u)) * 2.0 - 1.0;
    let world = item.pos_half.xyz + local * item.pos_half.w;
    let d = world - frame.camera_pos.xyz;
    let z = dot(d, frame.forward.xyz);
    var out: VsOut;
    out.local = local;
    out.world = world;
    out.color = item.color.rgb;
    out.face = vi / 6u;
    out.crack = max(-item.color.a, 0.0);
    out.glow = select(-1.0, item.color.a - 2.0, item.color.a >= 2.0);
    if z < 0.05 {
        out.clip = vec4<f32>(0.0, 0.0, -1.0, 1.0);
        return out;
    }
    let tan_half = frame.projection.x;
    let aspect = frame.projection.y;
    out.clip = vec4<f32>(dot(d, frame.right.xyz) / (tan_half * aspect), dot(d, frame.up.xyz) / tan_half, 0.5 * z, z);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let dist = length(in.world - frame.camera_pos.xyz);
    let depth = textureLoad(scene, vec2<i32>(in.clip.xy), 0).a;
    if dist > depth + 0.3 {
        discard;
    }
    // Face normal and the two coordinates along the face.
    let axis = in.face / 2u;
    var n = vec3<f32>(0.0);
    n[axis] = select(-1.0, 1.0, (in.face & 1u) == 1u);
    var uv: vec2<f32>;
    if axis == 0u {
        uv = in.local.yz;
    } else if axis == 1u {
        uv = in.local.xz;
    } else {
        uv = in.local.xy;
    }
    if in.crack > 0.0 {
        // Jagged lines across the face, wider and more of them with progress.
        let w = 0.04 + 0.08 * in.crack;
        let a = abs(fract((uv.x * 1.7 + uv.y * 0.9 + 0.25 * sin(uv.y * 9.0)) * 1.5) - 0.5);
        let b = abs(fract((uv.y * 1.3 - uv.x * 0.6 + 0.25 * sin(uv.x * 11.0)) * 1.2) - 0.5);
        var line = step(a, w);
        if in.crack > 0.5 {
            line = max(line, step(b, w * 0.8));
        }
        if line <= 0.0 {
            discard;
        }
        let dark = 0.35 + 0.45 * in.crack;
        return vec4<f32>(vec3<f32>(0.0), dark);
    }
    // Distance to the nearest edge of the face, and its size in pixels.
    let edge = 1.0 - max(abs(uv.x), abs(uv.y));
    let px = max(fwidth(edge), 1e-4);
    let outline = 1.0 - smoothstep(1.5 * px, 2.5 * px, edge);
    // Plain lighting: sun (or moon) and sky.
    let sky = (0.45 + 0.15 * n.y) * frame.sky_horizon.w;
    let light = vec3<f32>(sky) + 0.6 * frame.light_color.rgb * max(dot(n, frame.sun_dir.xyz), 0.0);
    var color = in.color * light;
    if in.glow >= 0.0 {
        color = mix(color, in.color, clamp(in.glow, 0.0, 1.0));
    } else {
        // The outline blinks between faint and bright white.
        let blink = 0.5 + 0.5 * sin(frame.gi.w * 6.0);
        color = mix(color, vec3<f32>(1.6), outline * (0.35 + 0.5 * blink));
    }
    let ft = max(dist - frame.fog.y, 0.0) * frame.fog.x;
    let a = exp(-ft * ft);
    return vec4<f32>(color * a, a);
}

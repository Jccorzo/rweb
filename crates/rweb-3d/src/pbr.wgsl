// rweb's forward PBR shader: metallic-roughness, GGX specular, Lambert diffuse,
// ambient + directional + point + spot lights. Shading is linear; the target encodes sRGB.

struct Camera {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    ambient: vec4<f32>,
    light_count: vec4<u32>,
}

struct Light {
    color: vec4<f32>,
    // xyz position, w kind (1 directional, 2 point, 3 spot).
    position: vec4<f32>,
    // xyz direction the light travels, w range (0: none).
    direction: vec4<f32>,
    // cosines of the spot's inner and outer angles.
    cone: vec4<f32>,
}

struct Material {
    base_color: vec4<f32>,
    // rgb emissive, w alpha cutoff (negative: none).
    emissive: vec4<f32>,
    // metallic, roughness, normal scale, occlusion strength.
    params: vec4<f32>,
    // base, metallic-roughness, normal, occlusion textures present.
    has: vec4<u32>,
    // emissive texture present, blended.
    has2: vec4<u32>,
}

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<uniform> lights: array<Light, 8>;

@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_tex: texture_2d<f32>;
@group(1) @binding(2) var mr_tex: texture_2d<f32>;
@group(1) @binding(3) var normal_tex: texture_2d<f32>;
@group(1) @binding(4) var occlusion_tex: texture_2d<f32>;
@group(1) @binding(5) var emissive_tex: texture_2d<f32>;
@group(1) @binding(6) var tex_sampler: sampler;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) m0: vec4<f32>,
    @location(4) m1: vec4<f32>,
    @location(5) m2: vec4<f32>,
    @location(6) m3: vec4<f32>,
    @location(7) n0: vec4<f32>,
    @location(8) n1: vec4<f32>,
    @location(9) n2: vec4<f32>,
}

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}

@vertex
fn vs_main(v: VertexIn) -> VertexOut {
    let model = mat4x4<f32>(v.m0, v.m1, v.m2, v.m3);
    let normal_matrix = mat3x3<f32>(v.n0.xyz, v.n1.xyz, v.n2.xyz);
    let world = model * vec4<f32>(v.position, 1.0);
    var out: VertexOut;
    out.clip = camera.view_proj * world;
    out.world = world.xyz;
    out.normal = normal_matrix * v.normal;
    out.uv = v.uv;
    return out;
}

const PI: f32 = 3.14159265;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn distribution_ggx(n_dot_h: f32, a: f32) -> f32 {
    let a2 = a * a;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / max(PI * d * d, 1e-7);
}

fn visibility_smith(n_dot_v: f32, n_dot_l: f32, a: f32) -> f32 {
    let a2 = a * a;
    let gv = n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0 - a2) + a2);
    let gl = n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0 - a2) + a2);
    return 0.5 / max(gv + gl, 1e-7);
}

fn fresnel_schlick(v_dot_h: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - v_dot_h, 5.0);
}

// The normal map's frame from screen-space derivatives (no tangents needed).
fn perturb(n: vec3<f32>, world: vec3<f32>, uv: vec2<f32>, sample: vec3<f32>, scale: f32) -> vec3<f32> {
    let dp1 = dpdx(world);
    let dp2 = dpdy(world);
    let duv1 = dpdx(uv);
    let duv2 = dpdy(uv);
    let dp2perp = cross(dp2, n);
    let dp1perp = cross(n, dp1);
    let t = dp2perp * duv1.x + dp1perp * duv2.x;
    let b = dp2perp * duv1.y + dp1perp * duv2.y;
    let inv = inverseSqrt(max(max(dot(t, t), dot(b, b)), 1e-20));
    let tbn = mat3x3<f32>(t * inv, b * inv, n);
    let m = (sample * 2.0 - vec3<f32>(1.0)) * vec3<f32>(scale, scale, 1.0);
    return normalize(tbn * m);
}

@fragment
fn fs_main(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var base = material.base_color;
    let base_sample = textureSample(base_tex, tex_sampler, in.uv);
    if material.has.x == 1u {
        base = base * vec4<f32>(srgb_to_linear(base_sample.rgb), base_sample.a);
    }
    if material.emissive.w >= 0.0 && base.a < material.emissive.w {
        discard;
    }
    let mr = textureSample(mr_tex, tex_sampler, in.uv);
    var metallic = material.params.x;
    var roughness = material.params.y;
    if material.has.y == 1u {
        metallic = metallic * mr.b;
        roughness = roughness * mr.g;
    }
    roughness = clamp(roughness, 0.04, 1.0);
    var n = normalize(in.normal);
    if !front {
        n = -n;
    }
    let normal_sample = textureSample(normal_tex, tex_sampler, in.uv).rgb;
    if material.has.z == 1u {
        n = perturb(n, in.world, in.uv, normal_sample, material.params.z);
    }
    var occlusion = 1.0;
    let occlusion_sample = textureSample(occlusion_tex, tex_sampler, in.uv).r;
    if material.has.w == 1u {
        occlusion = 1.0 + material.params.w * (occlusion_sample - 1.0);
    }
    var emissive = material.emissive.rgb;
    let emissive_sample = textureSample(emissive_tex, tex_sampler, in.uv).rgb;
    if material.has2.x == 1u {
        emissive = emissive * srgb_to_linear(emissive_sample);
    }

    let v = normalize(camera.eye.xyz - in.world);
    let n_dot_v = max(dot(n, v), 1e-4);
    let a = roughness * roughness;
    let f0 = mix(vec3<f32>(0.04), base.rgb, metallic);
    let diffuse_color = base.rgb * (1.0 - metallic);

    var color = camera.ambient.rgb * diffuse_color * occlusion;
    let count = min(camera.light_count.x, 8u);
    for (var i = 0u; i < count; i = i + 1u) {
        let light = lights[i];
        let kind = u32(light.position.w);
        var l = -light.direction.xyz;
        var attenuation = 1.0;
        if kind != 1u {
            let to_light = light.position.xyz - in.world;
            let d2 = max(dot(to_light, to_light), 1e-8);
            l = to_light * inverseSqrt(d2);
            attenuation = 1.0 / d2;
            let range = light.direction.w;
            if range > 0.0 {
                let r = sqrt(d2) / range;
                attenuation = attenuation * clamp(1.0 - r * r * r * r, 0.0, 1.0);
            }
        }
        if kind == 3u {
            let cos_angle = dot(-l, normalize(light.direction.xyz));
            attenuation = attenuation * smoothstep(light.cone.y, light.cone.x, cos_angle);
        }
        let n_dot_l = max(dot(n, l), 0.0);
        if n_dot_l <= 0.0 {
            continue;
        }
        let h = normalize(v + l);
        let n_dot_h = max(dot(n, h), 0.0);
        let v_dot_h = max(dot(v, h), 0.0);
        let f = fresnel_schlick(v_dot_h, f0);
        let specular = f * distribution_ggx(n_dot_h, a) * visibility_smith(n_dot_v, n_dot_l, a);
        let diffuse = (vec3<f32>(1.0) - f) * diffuse_color / PI;
        color = color + (diffuse + specular) * light.color.rgb * n_dot_l * attenuation;
    }
    color = color + emissive;
    var alpha = 1.0;
    if material.has2.y == 1u {
        alpha = clamp(base.a, 0.0, 1.0);
    }
    // Premultiplied, for blending and for the compositor.
    return vec4<f32>(color * alpha, alpha);
}

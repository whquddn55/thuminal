// I420(BT.709 좁은 범위) 그림을 화면 색으로 바꿔 그린다. 숫자는 thuminal-screen-core 의 convert.rs 와 같다.

@group(0) @binding(0) var luma: texture_2d<f32>;
@group(0) @binding(1) var blue: texture_2d<f32>;
@group(0) @binding(2) var red: texture_2d<f32>;
@group(0) @binding(3) var smooth_sampler: sampler;

struct Corner {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

// 그릴 자리(viewport)를 덮는 큰 세모 하나
@vertex
fn corner(@builtin(vertex_index) i: u32) -> Corner {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Corner(vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv);
}

fn color(uv: vec2f) -> vec3f {
    let y = 1.164384 * (textureSample(luma, smooth_sampler, uv).r - 16.0 / 255.0);
    let u = textureSample(blue, smooth_sampler, uv).r - 128.0 / 255.0;
    let v = textureSample(red, smooth_sampler, uv).r - 128.0 / 255.0;
    return clamp(vec3f(y + 1.792741 * v, y - 0.213249 * u - 0.532909 * v, y + 2.112402 * u), vec3f(0.0), vec3f(1.0));
}

@fragment
fn plain(c: Corner) -> @location(0) vec4f {
    return vec4f(color(c.uv), 1.0);
}

// 창이 sRGB 형식이면 GPU 가 한 번 더 바꾸므로 미리 되돌린다
@fragment
fn srgb(c: Corner) -> @location(0) vec4f {
    let s = color(c.uv);
    return vec4f(select(pow((s + 0.055) / 1.055, vec3f(2.4)), s / 12.92, s <= vec3f(0.04045)), 1.0);
}

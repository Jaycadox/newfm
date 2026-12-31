// Dual-filter downsample and tent reconstruction. All four channels travel
// together so translucent surfaces retain premultiplied coverage.
struct Vertex {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> Vertex {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return Vertex(vec4<f32>(uv * vec2<f32>(2., -2.) + vec2<f32>(-1., 1.), 0., 1.), uv);
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var tap: sampler;

fn read_at(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(source, tap, uv, 0.);
}

@fragment
fn reduce(v: Vertex) -> @location(0) vec4<f32> {
    let uv = v.uv;
    let d = 1. / vec2<f32>(textureDimensions(source));
    let e = vec2<f32>(d.x, -d.y);
    return (4. * read_at(uv) + read_at(uv - d) + read_at(uv + d) +
            read_at(uv - e) + read_at(uv + e)) * 0.125;
}

@fragment
fn expand(v: Vertex) -> @location(0) vec4<f32> {
    let uv = v.uv;
    let d = 0.5 / vec2<f32>(textureDimensions(source));
    let e = vec2<f32>(d.x, -d.y);
    let x = vec2<f32>(d.x * 2., 0.);
    let y = vec2<f32>(0., d.y * 2.);
    return (read_at(uv - x) + read_at(uv + x) + read_at(uv - y) + read_at(uv + y) +
        2. * (read_at(uv - d) + read_at(uv + d) + read_at(uv - e) + read_at(uv + e))) / 12.;
}

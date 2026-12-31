// The longest motion in a window of a velocity texture, for the three passes that tell the
// motion-blur gather what moves near a pixel: the longest along each row of a tile, then down those
// rows for the tile's, then the longest among the tiles around.
//
// A tile is reduced in two steps: measured several times faster than one, likely because a few
// thousand fragments with hundreds of loads each run on too little of the GPU.
//
// The result stays unscaled uv motion, as the velocity target holds it; only the comparison corrects
// for the aspect.
//
// `VsOut` + `vs_main` come from `shaders/snippets/fullscreen_vs.wgsl`.

struct MotionMaxParams {
    // Width over height of the render extent.
    aspect: f32,
    pad0: f32,
    // The window of cell `c` starts at `c * stride + start` and is `count` texels in size.
    stride: vec2<i32>,
    start: vec2<i32>,
    count: vec2<i32>,
};

@group(0) @binding(0) var max_source: texture_2d<f32>;
// Never sampled: the fullscreen binding convention puts a sampler before the uniform.
@group(0) @binding(1) var max_samp: sampler;
@group(0) @binding(2) var<uniform> max_params: MotionMaxParams;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let first = vec2<i32>(in.pos.xy) * max_params.stride + max_params.start;
    let dims = vec2<i32>(textureDimensions(max_source));
    var longest = vec2<f32>(0.0);
    var reach = 0.0;
    for (var y = 0; y < max_params.count.y; y = y + 1) {
        for (var x = 0; x < max_params.count.x; x = x + 1) {
            let texel = first + vec2<i32>(x, y);
            if (any(texel < vec2<i32>(0)) || any(texel >= dims)) {
                continue;
            }
            let velocity = textureLoad(max_source, texel, 0).rg;
            let corrected = velocity * vec2<f32>(max_params.aspect, 1.0);
            let squared = dot(corrected, corrected);
            // Strict, so a tie keeps the first texel.
            if (squared > reach) {
                longest = velocity;
                reach = squared;
            }
        }
    }
    return vec4<f32>(longest, 0.0, 0.0);
}

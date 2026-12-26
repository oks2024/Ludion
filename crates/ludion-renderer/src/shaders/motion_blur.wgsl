// The motion-blur gather: taps of `scene` along each pixel's motion, in linear HDR, centred on the
// pixel so a spinning part drifts least along its radius.
//
// Two layers meet in a pixel. Its own layer is every tap that is not a nearer or level surface moving
// unlike it: those stay out, so a sharp followed object never leaks into the moving background. Such a
// tap is taken one whole streak further back or on instead, which keeps the window at full length and
// evenly weighted beside the object (a mirrored tap would only weigh half of it twice). A tap off
// the screen is only dropped: shifted, it would bring in colour from past the streak. Over that lie
// the nearer surfaces whose own streak reaches the pixel, found along the longest motion nearby, each
// for the share of the time it spent there: that carries a blur past its outline.
//
// Lengths are in units of the frame's height, so a render scale changes no look. The 4x4 ordered
// pattern offsets each pixel's taps, so a long streak does not band.
//
// `VsOut` + `vs_main` come from `shaders/snippets/fullscreen_vs.wgsl`, `BAYER4` from
// `snippets/bayer.wgsl`, `hdr_safe` from `snippets/hdr.wgsl`.

struct MotionBlurParams {
    // Width over height of the render extent.
    aspect: f32,
    // Share of one tick's motion that is blurred.
    shutter: f32,
    // Longest streak, as a fraction of the height.
    max_streak: f32,
    samples: u32,
    // One render pixel, as a fraction of the height.
    texel: f32,
    // The frame's viewmodel depth slice (0 without a viewmodel): depth below it is the gun, which
    // neither blurs nor smears into anything.
    viewmodel_slice: f32,
    // Edge of a `motion_neighbourhood` tile, in render pixels.
    tile: f32,
    pad0: f32,
    // The `z` and `w` rows of the inverse projection that turn a depth into a view distance.
    view_z: vec4<f32>,
};

@group(0) @binding(0) var motion_scene: texture_2d<f32>;
@group(0) @binding(1) var motion_velocity: texture_2d<f32>;
@group(0) @binding(2) var motion_depth: texture_depth_2d;
@group(0) @binding(3) var motion_neighbourhood: texture_2d<f32>;
// Never sampled: the fullscreen binding convention puts a sampler before the uniform.
@group(0) @binding(4) var motion_samp: sampler;
@group(0) @binding(5) var<uniform> motion_params: MotionBlurParams;

// A velocity as a streak, in height units.
fn motion_streak(velocity: vec2<f32>) -> vec2<f32> {
    let streak = velocity * vec2<f32>(motion_params.aspect, 1.0) * motion_params.shutter;
    let reach = length(streak);
    if (reach <= motion_params.max_streak) {
        return streak;
    }
    return streak * (motion_params.max_streak / reach);
}

fn motion_view_distance(depth: f32) -> f32 {
    let z = motion_params.view_z;
    let w = z.z * depth + z.w;
    // The far plane.
    if (abs(w) < 1e-9) {
        return 1e6;
    }
    return clamp(-(z.x * depth + z.y) / w, 0.0, 1e6);
}

// The pixel a gather is for.
struct Pixel {
    uv: vec2<f32>,
    // Its streak and view distance.
    streak: vec2<f32>,
    distance: f32,
};

// One tap, weighed against the pixel.
struct Tap {
    texel: vec2<i32>,
    // How far it is kept out of the pixel's own layer.
    apart: f32,
    // How much it is a nearer surface moving unlike the pixel, and that surface's streak.
    over: f32,
    streak: vec2<f32>,
};

fn motion_tap(pixel: Pixel, at: vec2<f32>) -> Tap {
    var tap = Tap(vec2<i32>(0), 1.0, 0.0, vec2<f32>(0.0));
    if (any(at < vec2<f32>(0.0)) || any(at > vec2<f32>(1.0))) {
        return tap;
    }
    let dims = vec2<i32>(textureDimensions(motion_depth));
    tap.texel = clamp(vec2<i32>(at * vec2<f32>(dims)), vec2<i32>(0), dims - vec2<i32>(1));
    let depth = textureLoad(motion_depth, tap.texel, 0);
    if (depth < motion_params.viewmodel_slice) {
        return tap;
    }
    let relative = (motion_view_distance(depth) - pixel.distance) / pixel.distance;
    let behind = smoothstep(0.01, 0.05, relative);
    // A farther surface is the pixel's own layer whatever its motion.
    if (behind >= 1.0) {
        tap.apart = 0.0;
        return tap;
    }
    tap.streak = motion_streak(textureLoad(motion_velocity, tap.texel, 0).rg);
    let longer = max(max(length(tap.streak), length(pixel.streak)), 1e-6);
    let differs = smoothstep(0.3, 0.7, length(tap.streak - pixel.streak) / longer);
    tap.apart = differs * (1.0 - behind);
    tap.over = differs * smoothstep(0.01, 0.05, -relative);
    return tap;
}

// The share of the pixel a tap at `t` along a line of length `run` covers: a nearer surface arrives
// as far as its own streak along that line does, and a still one not at all.
fn motion_cover(tap: Tap, direction: vec2<f32>, run: f32, t: f32) -> f32 {
    if (tap.over <= 0.0) {
        return 0.0;
    }
    let own = abs(dot(tap.streak, direction));
    let arrives = clamp((0.5 * own - abs(t) * run) / motion_params.texel + 1.0, 0.0, 1.0)
        // Nothing under half a texel: a followed surface's velocity is zero only to rounding.
        * clamp(own / motion_params.texel - 0.5, 0.0, 1.0);
    // A streak shorter than the line fills few of its taps.
    return tap.over * arrives * run / max(own, motion_params.texel);
}

// The colour of the texel that classified a tap: a filtered fetch would blend in a neighbour whose
// depth and motion were never weighed, and fringe a sharp silhouette.
fn motion_colour(texel: vec2<i32>) -> vec3<f32> {
    return hdr_safe(textureLoad(motion_scene, texel, 0).rgb);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let here = vec2<i32>(in.pos.xy);
    let centre = textureLoad(motion_scene, here, 0);
    let depth = textureLoad(motion_depth, here, 0);
    if (depth < motion_params.viewmodel_slice) {
        return centre;
    }
    let mine = motion_streak(textureLoad(motion_velocity, here, 0).rg);
    let around = motion_streak(
        textureLoad(motion_neighbourhood, vec2<i32>(in.pos.xy / motion_params.tile), 0).rg,
    );
    let still = 0.5 * motion_params.texel;
    let travels = length(mine) >= still;
    // Returned untouched, so a still pixel keeps its exact bytes.
    if (!travels && length(around) < still) {
        return centre;
    }
    let dims = vec2<f32>(textureDimensions(motion_depth));
    let pixel = Pixel(in.pos.xy / dims, mine, motion_view_distance(depth));
    let to_uv = vec2<f32>(1.0 / motion_params.aspect, 1.0);
    let phase = BAYER4[(here.y % 4) * 4 + here.x % 4] + 1.0 / 32.0;
    let samples = f32(motion_params.samples);
    // One line serves both layers where the pixel moves as its surroundings do.
    let shared_line = travels && length(around - mine) < 0.25 * length(around);

    var base = hdr_safe(centre.rgb);
    var cover = 0.0;
    var covering = vec3<f32>(0.0);
    if (travels) {
        let run = length(mine);
        let direction = mine / run;
        var sum = vec3<f32>(0.0);
        var weight = 0.0;
        for (var i = 0u; i < motion_params.samples; i = i + 1u) {
            let t = (f32(i) + phase) / samples - 0.5;
            let at = pixel.uv + t * mine * to_uv;
            // Dropped, not shifted: the frame's edge hides nothing to stand in for.
            if (any(at < vec2<f32>(0.0)) || any(at > vec2<f32>(1.0))) {
                continue;
            }
            let tap = motion_tap(pixel, at);
            if (tap.apart < 1.0) {
                let colour = motion_colour(tap.texel);
                sum = sum + (1.0 - tap.apart) * colour;
                weight = weight + (1.0 - tap.apart);
            }
            if (tap.apart > 0.0) {
                let shifted = t + select(-1.0, 1.0, t < 0.0);
                let other = motion_tap(pixel, pixel.uv + shifted * mine * to_uv);
                let share = tap.apart * (1.0 - other.apart);
                if (share > 0.0) {
                    sum = sum + share * motion_colour(other.texel);
                    weight = weight + share;
                }
            }
            if (shared_line) {
                let covers = motion_cover(tap, direction, run, t);
                if (covers > 0.0) {
                    covering = covering + covers * motion_colour(tap.texel);
                    cover = cover + covers;
                }
            }
        }
        if (weight > 0.0) {
            base = sum / weight;
        }
    }
    if (!shared_line) {
        let run = length(around);
        let direction = around / run;
        for (var i = 0u; i < motion_params.samples; i = i + 1u) {
            let t = (f32(i) + phase) / samples - 0.5;
            let tap = motion_tap(pixel, pixel.uv + t * around * to_uv);
            let covers = motion_cover(tap, direction, run, t);
            if (covers > 0.0) {
                covering = covering + covers * motion_colour(tap.texel);
                cover = cover + covers;
            }
        }
    }
    if (cover <= 0.0) {
        if (!travels) {
            return centre;
        }
        return vec4<f32>(base, centre.a);
    }
    return vec4<f32>(mix(base, covering / cover, min(cover / samples, 1.0)), centre.a);
}

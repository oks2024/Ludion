// The far field of a sky: the stars and nebula (`star_field.wgsl`), then the sky bodies, discs at
// infinity, over them. Reads the `sky` uniform of the shader it is composed into. A body's lanes
// (`sky_body_lanes`):
//   place = (unit direction, half angle)
//   front = (centre radiance or albedo, 1 when lit)
//   back  = (limb or unlit radiance, rim width in radii)
//   rim   = (glow radiance, 0)

const MAX_SKY_BODIES: u32 = 8u;

// One body over `far`. The angle comes from atan2: acos loses a small body's edge in f32.
fn sky_body_over(far: vec3<f32>, dir: vec3<f32>, pixel_angle: f32, place: vec4<f32>,
    front: vec4<f32>, back: vec4<f32>, rim: vec3<f32>, to_light: vec3<f32>) -> vec3<f32> {
    let px = max(pixel_angle, 1e-6);
    let cos_a = dot(dir, place.xyz);
    let across = dir - place.xyz * cos_a;
    let sin_a = length(across);
    let angle = atan2(sin_a, cos_a);
    // Under a pixel the disc keeps a pixel's radius and gives up strength, so it does not flicker.
    let radius = max(place.w, px);
    let share = (place.w / radius) * (place.w / radius);
    let glow_reach = 4.0 * back.w * radius;
    if (angle >= radius + glow_reach + px) {
        return far;
    }
    let cover = saturate((radius - angle) / px + 0.5);
    let edge = sin(radius);
    let r = min(sin_a / edge, 1.0);
    let height = sqrt(1.0 - r * r);
    var light = mix(back.rgb, front.rgb, height);
    if (front.w > 0.5) {
        // The normal of the sphere's side that faces the eye.
        let n = across / max(sin_a, edge) - place.xyz * height;
        light = front.rgb * max(dot(n, to_light), 0.0) + back.rgb;
    }
    var glow = vec3<f32>(0.0);
    if (back.w > 0.0) {
        let beyond = max(angle - radius, 0.0);
        glow = rim * exp(-beyond / (back.w * radius))
            * (1.0 - smoothstep(0.0, glow_reach, beyond)) * (1.0 - cover);
        if (front.w > 0.5) {
            glow *= saturate(0.5 + 0.5 * dot(across / max(sin_a, 1e-6), to_light));
        }
    }
    return mix(far, light, cover * share) + glow * share;
}

// Whether anything lies beyond the sky's gradient or air.
fn sky_has_far() -> bool {
    return sky.stars.x > 0.0 || sky.nebula_a.w > 0.0 || sky.far_seed.z > 0u;
}

// What the far field adds to the sky at a pixel: stars, nebula and bodies along `far_dir`, hidden by
// the sun's disc along `dir`.
fn sky_far(dir: vec3<f32>, far_dir: vec3<f32>, pixel_angle: f32) -> vec3<f32> {
    var far = vec3<f32>(0.0);
    if (sky.stars.x > 0.0 || sky.nebula_a.w > 0.0) {
        far = sky_far_light(
            far_dir, pixel_angle, sky.stars, sky.nebula_a, sky.nebula_b, sky.far_seed);
    }
    let bodies = min(sky.far_seed.z, MAX_SKY_BODIES);
    for (var i = 0u; i < bodies; i++) {
        let at = 4u * i;
        far = sky_body_over(far, far_dir, pixel_angle, sky.bodies[at], sky.bodies[at + 1u],
            sky.bodies[at + 2u], sky.bodies[at + 3u].rgb, sky.sun_dir.xyz);
    }
    return far * sky_disc_clear(dir, sky.sun_dir, sky.disc.xy);
}

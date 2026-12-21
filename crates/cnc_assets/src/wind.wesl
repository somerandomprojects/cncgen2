// Vegetation sway. The flutter is the game's own: its terrain mesh-scatter vertex shaders (level
// shaderdb, `windParams`) move each vertex by
//     xz += sin((dot(p, 1) * 1000 + t) * frequency) * max(p.y, 0) * amplitude
// in the mesh's frame, so the jitter grows with height and differs vertex to vertex. The slow
// bend along the wind direction, phased by the plant's position, is this port's addition.

struct WindParams {
    // xz: horizontal direction the wind blows toward; y: gust rate (rad/s).
    direction: vec4<f32>,
    // x: flutter frequency; y: flutter per metre of height; z: bend per square metre of height.
    params: vec4<f32>,
};

// World position of a vertex at `local` in a mesh placed by `world_from_local`.
fn sway(wind: WindParams, time: f32, local: vec3<f32>, world_from_local: mat4x4<f32>) -> vec3<f32> {
    let height = max(local.y, 0.0);
    let flutter = sin((dot(local, vec3(1.0)) * 1000.0 + time) * wind.params.x) * height * wind.params.y;
    let world = (world_from_local * vec4(local + vec3(flutter, 0.0, flutter), 1.0)).xyz;
    let origin = world_from_local[3].xz;
    let gust = 0.6 + 0.4 * sin(time * wind.direction.y + dot(origin, vec2(0.05, 0.08)));
    return world + vec3(wind.direction.x, 0.0, wind.direction.z) * gust * height * height * wind.params.z;
}

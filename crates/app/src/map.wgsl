struct Globals { view_proj: mat4x4f, fog: vec4f };
@group(0) @binding(0) var<uniform> g: Globals;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;

struct Out {
  @builtin(position) pos: vec4f,
  @location(0) normal: vec3f,
  @location(1) uv: vec2f,
  @location(2) color: vec4f,
  @location(3) rel: vec3f,
};

fn turn(q: vec4f, v: vec3f) -> vec3f {
  let t = 2.0 * cross(q.xyz, v);
  return v + q.w * t + cross(q.xyz, t);
}

@vertex fn vs(@location(0) p: vec3f, @location(1) n: vec3f, @location(2) uv: vec2f, @location(3) c: vec4f,
              @location(4) at: vec3f, @location(5) rot: vec4f, @location(6) scale: vec2f) -> Out {
  var o: Out;
  let s = scale.xxy;
  // `at` is relative to the camera, so distant corners of the map don't jitter.
  o.rel = turn(rot, p * s) + at;
  o.pos = g.view_proj * vec4f(o.rel, 1.0);
  o.normal = turn(rot, n / s);
  o.uv = uv;
  o.color = c;
  return o;
}

fn shade(i: Out, front: bool, base: vec3f, glow: f32) -> vec3f {
  var n = normalize(i.normal + vec3f(0.0, 0.0, 1e-5));
  if (!front) { n = -n; }
  // Vertex red and green are baked occlusion from natural and artificial light.
  let ao = mix(0.45, 1.0, max(i.color.r, i.color.g));
  let sun = max(dot(n, normalize(vec3f(0.5, -0.35, 0.65))), 0.0);
  let sky = mix(vec3f(0.30, 0.28, 0.25), vec3f(0.50, 0.58, 0.70), n.z * 0.5 + 0.5);
  let lit = base * (sky * ao + vec3f(1.0, 0.93, 0.82) * sun * 0.75);
  let c = mix(lit, base * 1.6, glow);
  let f = 1.0 - exp(-length(i.rel) * g.fog.w);
  return mix(c, g.fog.rgb, f);
}

override GLOW: f32 = 0.0;
@fragment fn solid(i: Out, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  return vec4f(shade(i, front, textureSample(tex, smp, i.uv).rgb, GLOW), 1.0);
}
@fragment fn cutout(i: Out, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let t = textureSample(tex, smp, i.uv);
  if (t.a < 0.35) { discard; }
  return vec4f(shade(i, front, t.rgb, GLOW), 1.0);
}
@fragment fn blended(i: Out, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let t = textureSample(tex, smp, i.uv);
  return vec4f(shade(i, front, t.rgb, GLOW), t.a * i.color.a);
}

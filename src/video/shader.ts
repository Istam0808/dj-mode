// The compositor: two pictures (the left and right side of the mixer),
// the transition between them, the effects, and drawn visuals for tracks
// without a picture. One full-screen pass.

/** In the order of the app's lists (src-tauri/src/video.rs). */
export const TRANSITIONS = ["fade", "wipe", "slide", "blinds", "pixelate", "dissolve", "zoom", "iris"];
export const EFFECTS = ["negative", "mono", "blur", "strobe", "shake", "boom", "mirror"];
export const VISUALS = ["rings", "tunnel", "bars"];

/** What a side shows. */
export const KIND = { black: 0, picture: 1, visuals: 2, cover: 3 } as const;

export const VERTEX = `#version 300 es
void main() {
  // One triangle over the whole screen.
  vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}`;

export const FRAGMENT = `#version 300 es
precision highp float;
out vec4 outColor;
uniform vec2 u_res;
uniform float u_time, u_mix, u_beat, u_beatOn;
uniform int u_transition, u_fx, u_visual;
uniform sampler2D u_tex0, u_tex1;
uniform ivec2 u_kind;
uniform vec2 u_fit0, u_fit1;
uniform vec3 u_col0, u_col1;
uniform vec2 u_level, u_phase;

float hash(float n) { return fract(sin(n) * 43758.5453); }
float hash2(vec2 p) { return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }

vec3 visuals(vec2 uv, vec3 col, float level, float phase, float seed) {
  float aspect = u_res.x / u_res.y;
  vec2 p = (uv - 0.5) * vec2(aspect, 1.0);
  float t = u_time + seed * 10.0;
  float kick = pow(1.0 - phase, 3.0);
  vec3 col2 = col.gbr * 0.8 + 0.2;
  if (u_visual == 1) {
    // Tunnel.
    float r = max(length(p), 0.001);
    float a = atan(p.y, p.x) / 6.2831853;
    float z = 0.25 / r + t * 0.6;
    float c = mod(floor(z * 4.0) + floor(a * 16.0 + t * 0.3), 2.0);
    float fade = smoothstep(0.0, 0.45, r);
    return mix(col * 0.15, mix(col, col2, c), c * 0.8 + 0.2) * fade * (0.35 + 0.65 * level + 0.3 * kick);
  }
  if (u_visual == 2) {
    // Bars.
    float n = 40.0;
    float i = floor(uv.x * n);
    float h = (0.08 + 0.75 * level) * (0.55 + 0.45 * sin(i * 0.9 + t * 2.3 + sin(i * 0.37 + t))) * (0.75 + 0.25 * kick);
    float y = 1.0 - uv.y;
    float gap = step(fract(uv.x * n), 0.78);
    float bar = step(y, h) * gap;
    vec3 c = mix(col, col2, y / max(h, 0.01));
    float glow = exp(-abs(y - h) * 40.0) * 0.5 * gap;
    return c * bar + col * glow + col * 0.05 * (1.0 - y);
  }
  // Rings.
  float r = length(p);
  float w = sin(r * 28.0 - t * 3.0 - phase * 6.2831853);
  float ring = pow(0.5 + 0.5 * w, 10.0);
  float glow = exp(-r * 3.0) * (0.15 + 0.6 * kick * level);
  return (col * ring * (0.25 + 0.9 * level) + col2 * glow) * smoothstep(1.1, 0.0, r);
}

vec3 layer(sampler2D tex, int kind, vec2 fit, vec3 col, float level, float phase, float seed, vec2 uv) {
  if (kind == 0) return vec3(0.0);
  if (kind == 2) return visuals(uv, col, level, phase, seed);
  // A picture, whole and centred; a cover a little smaller, on dim visuals.
  vec2 f = kind == 3 ? fit * 0.72 : fit;
  vec2 cu = (uv - 0.5) / f + 0.5;
  if (all(greaterThanEqual(cu, vec2(0.0))) && all(lessThanEqual(cu, vec2(1.0)))) return texture(tex, cu).rgb;
  return kind == 3 ? visuals(uv, col, level, phase, seed) * 0.35 : vec3(0.0);
}

vec3 A(vec2 uv) { return layer(u_tex0, u_kind.x, u_fit0, u_col0, u_level.x, u_phase.x, 0.0, uv); }
vec3 B(vec2 uv) { return layer(u_tex1, u_kind.y, u_fit1, u_col1, u_level.y, u_phase.y, 1.0, uv); }

vec3 mixed(vec2 uv) {
  float x = u_mix;
  if (x <= 0.001) return A(uv);
  if (x >= 0.999) return B(uv);
  float aspect = u_res.x / u_res.y;
  if (u_transition == 1) return mix(B(uv), A(uv), smoothstep(x - 0.005, x + 0.005, uv.x));
  if (u_transition == 2) return uv.x < x ? B(vec2(uv.x - x + 1.0, uv.y)) : A(vec2(uv.x - x, uv.y));
  if (u_transition == 3) return fract(uv.x * 12.0) < x ? B(uv) : A(uv);
  if (u_transition == 4) {
    float px = 1.0 + 60.0 * sin(3.14159265 * x) * max(1.0, u_res.y / 720.0);
    vec2 cell = px / u_res;
    vec2 q = (floor(uv / cell) + 0.5) * cell;
    return mix(A(q), B(q), smoothstep(0.4, 0.6, x));
  }
  if (u_transition == 5) return hash2(floor(uv * u_res / 4.0)) < x ? B(uv) : A(uv);
  if (u_transition == 6) {
    vec2 ua = (uv - 0.5) / (1.0 + 2.0 * x) + 0.5;
    vec2 ub = (uv - 0.5) / (0.2 + 0.8 * x) + 0.5;
    float inB = step(abs(ub.x - 0.5), 0.5) * step(abs(ub.y - 0.5), 0.5);
    return mix(A(ua) * (1.0 - x), B(ub) * inB, x);
  }
  if (u_transition == 7) {
    float r = length((uv - 0.5) * vec2(aspect, 1.0));
    float R = x * 0.51 * length(vec2(aspect, 1.0));
    return mix(B(uv), A(uv), smoothstep(R - 0.01, R + 0.01, r));
  }
  return mix(A(uv), B(uv), x);
}

void main() {
  vec2 uv = vec2(gl_FragCoord.x / u_res.x, 1.0 - gl_FragCoord.y / u_res.y);
  float kick = u_beatOn * pow(1.0 - u_beat, 3.0);
  if ((u_fx & 32) != 0) uv = (uv - 0.5) * (1.0 - 0.08 * kick) + 0.5;
  if ((u_fx & 16) != 0) {
    float k = floor(u_time * 24.0);
    uv += (vec2(hash(k), hash(k + 7.1)) - 0.5) * 0.04 * kick;
  }
  if ((u_fx & 64) != 0) uv.x = uv.x < 0.5 ? uv.x : 1.0 - uv.x;
  vec3 c;
  if ((u_fx & 4) != 0) {
    vec2 d = 3.0 / u_res * max(1.0, u_res.y / 360.0);
    c = vec3(0.0);
    for (int j = -1; j <= 1; j++)
      for (int i = -1; i <= 1; i++) c += mixed(uv + vec2(float(i), float(j)) * d);
    c /= 9.0;
  } else {
    c = mixed(uv);
  }
  if ((u_fx & 2) != 0) c = vec3(dot(c, vec3(0.299, 0.587, 0.114)));
  if ((u_fx & 1) != 0) c = 1.0 - c;
  if ((u_fx & 8) != 0) c = mix(c, vec3(1.0), u_beatOn * step(u_beat, 0.1) * 0.9);
  outColor = vec4(c, 1.0);
}`;

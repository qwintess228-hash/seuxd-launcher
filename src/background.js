"use strict";
/*
 * Фон главного экрана. Воксельная долина строится в JS, затем один раз
 * трассируется на видеокарте: солнце, мягкий туман, тени, отражения в воде.
 * Картинка рисуется плитками, чтобы не подвешивать слабые видеокарты,
 * после чего WebGL-контекст освобождается и остаётся обычное изображение.
 */
(() => {
  const SX = 192, SY = 64, SZ = 224, WATER = 9;
  const AIR = 0, GRASS = 1, DIRT = 2, SAND = 3, LOG = 4, LEAF = 5, CHERRY = 6, LAMP = 7, STONE = 8;

  const hash = (x, z, s = 0) => {
    let n = (x * 374761393 + z * 668265263 + s * 1274126177) | 0;
    n = Math.imul(n ^ (n >>> 13), 1274126177);
    return ((n ^ (n >>> 16)) >>> 0) / 4294967296;
  };
  const smooth = (a, b, v) => {
    const t = Math.min(1, Math.max(0, (v - a) / (b - a)));
    return t * t * (3 - 2 * t);
  };
  const noise = (x, z, s) => {
    const ix = Math.floor(x), iz = Math.floor(z), fx = smooth(0, 1, x - ix), fz = smooth(0, 1, z - iz);
    const a = hash(ix, iz, s), b = hash(ix + 1, iz, s), c = hash(ix, iz + 1, s), d = hash(ix + 1, iz + 1, s);
    return a + (b - a) * fx + (c - a) * fz + (a - b - c + d) * fx * fz;
  };

  function buildWorld() {
    const world = new Uint8Array(SX * SY * SZ * 2);
    const at = (x, y, z) => (x + SX * (y + SY * z)) * 2;
    const inside = (x, y, z) => x >= 0 && y >= 0 && z >= 0 && x < SX && y < SY && z < SZ;
    const put = (x, y, z, m, soft) => {
      if (!inside(x, y, z)) return;
      const i = at(x, y, z);
      if (!soft || world[i] === AIR) world[i] = m;
    };
    const heights = new Int16Array(SX * SZ);
    for (let z = 0; z < SZ; z++) for (let x = 0; x < SX; x++) {
      const river = 96 + Math.sin(z * 0.035) * 9;
      const width = 7 + noise(z * 0.06, 3, 1) * 9 + smooth(20, 90, z) * 12;
      const bank = smooth(width, width + 34, Math.abs(x - river));
      const hills = 2 + noise(x * 0.05, z * 0.05, 2) * 11 + noise(x * 0.13, z * 0.13, 3) * 4;
      const far = smooth(110, 205, z) * (noise(x * 0.035, z * 0.03, 4) * 34 + 2);
      const h = Math.round(5 + smooth(width - 3, width + 4, Math.abs(x - river)) * 5 + bank * hills + far * (0.35 + bank));
      heights[x + z * SX] = Math.min(SY - 14, h);
    }
    for (let z = 0; z < SZ; z++) for (let x = 0; x < SX; x++) {
      const h = heights[x + z * SX];
      for (let y = 0; y <= h; y++) {
        const top = h <= WATER ? SAND : h > 36 ? STONE : GRASS;
        world[at(x, y, z)] = y === h ? top : y > h - 3 ? (top === STONE ? STONE : DIRT) : STONE;
      }
    }
    for (let cz = 1; cz < SZ / 8 - 1; cz++) for (let cx = 0; cx < SX / 8; cx++) {
      const x = cx * 8 + 2 + Math.floor(hash(cx, cz, 5) * 5), z = cz * 8 + 2 + Math.floor(hash(cx, cz, 6) * 5);
      const h = heights[x + z * SX];
      if (h <= WATER || h > 34 || hash(cx, cz, 7) > 0.62 || (z < 26 && Math.abs(x - 96) < 24)) continue;
      const leaf = hash(cx, cz, 8) > 0.8 ? CHERRY : LEAF, tall = 4 + Math.floor(hash(cx, cz, 9) * 4);
      for (let dy = -2; dy <= 2; dy++) {
        const r = dy < 1 ? 2 : 1;
        for (let dx = -r; dx <= r; dx++) for (let dz = -r; dz <= r; dz++) {
          if (Math.abs(dx) === r && Math.abs(dz) === r && hash(x + dx, z + dz, dy + 20) > 0.35) continue;
          put(x + dx, h + tall + dy, z + dz, leaf, true);
        }
      }
      for (let y = 1; y <= tall; y++) put(x, h + y, z, LOG);
    }
    // Фонари вдоль берега: столбик, светящийся блок и тёплый свет вокруг.
    const lamps = [];
    for (let z = 22; z < 130; z += 11) for (const side of [-1, 1]) {
      const river = 96 + Math.sin(z * 0.035) * 9;
      for (let d = 6; d < 46; d++) {
        const x = Math.round(river + side * d);
        if (!inside(x, 0, z) || heights[x + z * SX] <= WATER) continue;
        if (hash(x, z, 11) < 0.25) break;
        const y = heights[x + z * SX];
        put(x, y + 1, z, LOG); put(x, y + 2, z, LOG); put(x, y + 3, z, LAMP);
        lamps.push([x, y + 3, z]);
        break;
      }
    }
    const R = 9;
    for (const [lx, ly, lz] of lamps) {
      for (let z = lz - R; z <= lz + R; z++) for (let y = ly - R; y <= ly + R; y++) for (let x = lx - R; x <= lx + R; x++) {
        if (!inside(x, y, z)) continue;
        const d = Math.hypot(x - lx, y - ly, z - lz);
        if (d >= R) continue;
        const i = at(x, y, z) + 1;
        world[i] = Math.max(world[i], Math.round(255 * (1 - d / R) ** 2));
      }
    }
    return world;
  }

  const VERT = `#version 300 es
void main(){ vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2); gl_Position = vec4(p * 2. - 1., 0., 1.); }`;

  const FRAG = `#version 300 es
precision highp float; precision highp int; precision highp usampler3D;
uniform usampler3D uWorld; uniform vec2 uRes; out vec4 outColor;
const ivec3 SIZE = ivec3(${SX}, ${SY}, ${SZ});
const float WATER = ${WATER}.0 + .85;
const vec3 SUN = normalize(vec3(.50, .205, .80));

float h13(vec3 p){ p = fract(p * .1031); p += dot(p, p.zyx + 31.32); return fract((p.x + p.y) * p.z); }
float h12(vec2 p){ return h13(vec3(p, 7.)); }
uvec2 voxel(ivec3 p){
  if (any(lessThan(p, ivec3(0))) || any(greaterThanEqual(p, SIZE))) return uvec2(0u);
  return texelFetch(uWorld, p, 0).rg;
}
struct Hit { float t; uint m; vec3 n; ivec3 c; };

Hit trace(vec3 ro, vec3 rd, int steps){
  ivec3 c = ivec3(floor(ro)); vec3 inv = 1. / (abs(rd) + 1e-6); ivec3 s = ivec3(sign(rd));
  vec3 side = mix(fract(ro), 1. - fract(ro), step(0., rd)) * inv; vec3 n = vec3(0.); float t = 0.;
  for (int i = 0; i < steps; i++){
    if (side.x < side.y && side.x < side.z){ t = side.x; side.x += inv.x; c.x += s.x; n = vec3(-s.x, 0, 0); }
    else if (side.y < side.z){ t = side.y; side.y += inv.y; c.y += s.y; n = vec3(0, -s.y, 0); }
    else { t = side.z; side.z += inv.z; c.z += s.z; n = vec3(0, 0, -s.z); }
    if ((c.y >= SIZE.y && s.y > 0) || c.y < 0 || c.z >= SIZE.z || c.z < -2 || c.x < -40 || c.x > SIZE.x + 40) break;
    uint m = voxel(c).r;
    if (m > 0u) return Hit(t, m, n, c);
  }
  return Hit(1e5, 0u, n, c);
}

vec3 sky(vec3 rd){
  float y = max(rd.y, 0.), s = max(dot(rd, SUN), 0.);
  vec3 c = mix(vec3(.98, .58, .33), vec3(.50, .42, .62), smoothstep(0., .22, y));
  c = mix(c, vec3(.13, .22, .46), smoothstep(.12, .62, y));
  c += vec3(1., .55, .22) * (pow(s, 7.) * .42 + pow(s, 50.) * .55);
  vec3 u = normalize(cross(SUN, vec3(0, 1, 0))), v = cross(u, SUN);
  vec2 q = abs(vec2(dot(rd, u), dot(rd, v)));
  if (dot(rd, SUN) > 0. && max(q.x, q.y) < .042) c = vec3(2.2, 1.9, 1.3);
  if (rd.y > .03){
    vec2 k = floor((rd.xz * (46. / rd.y)) / 7.);
    float f = h12(floor(k / 3.)) * .62 + h12(k) * .38;
    float a = step(.63, f) * smoothstep(.04, .18, rd.y);
    c = mix(c, vec3(1., .74, .60) + s * s * .35, a * .5);
  }
  return c;
}

vec3 texel(uint m, vec3 p, vec3 n, ivec3 c){
  vec3 f = p - vec3(c);
  vec2 uv = abs(n.y) > .5 ? f.xz : vec2(abs(n.x) > .5 ? f.z : f.x, f.y);
  vec2 px = floor(clamp(uv, 0., .999) * 16.);
  float r = h13(vec3(px, 1.) + vec3(c) * 3.17), b = .78 + .36 * r;
  vec3 green = mix(vec3(.25, .44, .12), vec3(.36, .50, .15), h12(floor(vec2(c.xz) / 9.)));
  if (m == 1u){ if (n.y > .5 || px.y > 12. - floor(h12(vec2(px.x, c.x + c.z)) * 3.)) return green * b; return vec3(.36, .23, .14) * b; }
  if (m == 2u) return vec3(.36, .23, .14) * b;
  if (m == 3u) return vec3(.78, .67, .44) * (.9 + .15 * r);
  if (m == 4u) return vec3(.30, .20, .11) * (.7 + .5 * h12(vec2(px.x, float(c.x))));
  if (m == 5u) return vec3(.17, .36, .09) * (.45 + .9 * r);
  if (m == 6u) return vec3(.90, .44, .58) * (.62 + .55 * r);
  if (m == 7u) return vec3(1., .74, .34) * (.7 + .5 * r);
  return vec3(.43, .44, .47) * b;
}

float occlusion(vec3 p, vec3 n, ivec3 c){
  ivec3 b = c + ivec3(n); ivec3 u = ivec3(abs(n.yzx)), v = ivec3(abs(n.zxy));
  vec3 f = fract(p); vec2 q = vec2(dot(f, vec3(u)), dot(f, vec3(v))); float o = 0.;
  for (int i = -1; i <= 1; i++) for (int j = -1; j <= 1; j++){
    if (i == 0 && j == 0) continue;
    if (voxel(b + u * i + v * j).r == 0u) continue;
    vec2 d = max(vec2(i < 0 ? q.x : i > 0 ? 1. - q.x : 0., j < 0 ? q.y : j > 0 ? 1. - q.y : 0.), 0.);
    o = max(o, 1. - clamp(length(d), 0., 1.));
  }
  return 1. - .55 * o * o;
}

vec3 shade(vec3 ro, vec3 rd, Hit h){
  vec3 p = ro + rd * h.t, base = texel(h.m, p - h.n * .001, h.n, h.c);
  base *= base * 1.5;
  if (h.m == 7u) return base * 1.5;
  float glow = float(voxel(h.c + ivec3(h.n)).g) / 255.;
  float d = max(dot(h.n, SUN), 0.);
  if (h.m == 5u || h.m == 6u) d = d * .7 + .3;
  if (d > 0. && trace(p + h.n * .01, SUN, 110).m > 0u) d *= .06;
  float ao = occlusion(p + h.n * .001, h.n, h.c);
  vec3 ambient = mix(vec3(.36, .31, .36), vec3(.48, .52, .76), h.n.y * .5 + .5);
  return base * (ambient * ao + vec3(2.9, 1.75, .95) * d + vec3(3.4, 1.6, .5) * glow);
}

vec3 haze(vec3 c, vec3 rd, float t){
  float f = 1. - exp(-pow(t * .0062, 1.5));
  vec3 far = sky(normalize(vec3(rd.x, .03, rd.z)));
  return mix(c, far, f);
}

vec3 render(vec2 frag){
  vec2 uv = (frag - .5 * uRes) / uRes.y;
  vec3 ro = vec3(97.5, 17.2, 2.5), fw = normalize(vec3(-.03, -.085, 1.));
  vec3 rt = normalize(cross(vec3(0, 1, 0), fw)), up = cross(fw, rt);
  vec3 rd = normalize(fw * .98 + rt * uv.x + up * uv.y);
  Hit h = trace(ro, rd, 460);
  float tw = rd.y < 0. ? (WATER - ro.y) / rd.y : 1e5; vec3 c; float t = h.t;
  if (tw < h.t && tw < 400.){
    vec3 p = ro + rd * tw; vec2 cell = floor(p.xz * 4.);
    vec2 w = (vec2(h12(cell), h12(cell + 31.)) - .5) * .035 + vec2(sin(p.z * 1.7 + p.x * .6), cos(p.x * 1.3)) * .012;
    vec3 n = normalize(vec3(w.x, 1., w.y)), rr = reflect(rd, n); rr.y = abs(rr.y);
    Hit r = trace(p + vec3(0, .02, 0), rr, 190);
    vec3 refl = r.m > 0u ? haze(shade(p, rr, r), rr, r.t) : sky(rr);
    float fr = .12 + .88 * pow(1. - max(dot(-rd, n), 0.), 3.);
    float depth = h.m > 0u ? h.t - tw : 20.;
    vec3 bed = h.m > 0u ? shade(ro, rd, h) * vec3(.30, .62, .66) : vec3(0.);
    vec3 body = mix(vec3(.02, .10, .14), bed, exp(-depth * .35));
    c = mix(body, refl, fr); c += vec3(2., 1.1, .5) * pow(max(dot(rr, SUN), 0.), 260.); t = tw;
  } else if (h.m > 0u) c = shade(ro, rd, h);
  else return sky(rd);
  c = haze(c, rd, t);
  // Лучи солнца в воздухе.
  float beam = 0., jitter = h12(frag), reach = min(t, 90.);
  for (int i = 0; i < 9; i++){
    vec3 p = ro + rd * reach * (float(i) + jitter) / 9.;
    if (trace(p, SUN, 50).m == 0u) beam += 1. / 9.;
  }
  return c + vec3(1., .55, .24) * beam * pow(max(dot(rd, SUN), 0.), 3.) * .22 * reach / 90.;
}

void main(){
  vec3 c = vec3(0.);
  for (int i = 0; i < 2; i++) for (int j = 0; j < 2; j++) c += min(render(gl_FragCoord.xy + vec2(i, j) * .5 - .25), vec3(3.));
  c *= .25;
  c = c * (2.51 * c + .03) / (c * (2.43 * c + .59) + .14);
  c = pow(clamp(c, 0., 1.), vec3(.88));
  vec2 q = gl_FragCoord.xy / uRes - .5; c *= 1. - dot(q, q) * .55;
  outColor = vec4(c, 1.);
}`;

  const frame = () => new Promise(resolve => setTimeout(resolve, 8));

  async function renderValley(width = 1600, height = 760) {
    const source = document.createElement("canvas");
    source.width = width; source.height = height;
    const gl = source.getContext("webgl2", { preserveDrawingBuffer: true, antialias: false, alpha: false });
    if (!gl) throw new Error("WebGL2 недоступен");
    const program = gl.createProgram();
    for (const [type, text] of [[gl.VERTEX_SHADER, VERT], [gl.FRAGMENT_SHADER, FRAG]]) {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, text); gl.compileShader(shader); gl.attachShader(program, shader);
      if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(shader) || "Ошибка шейдера");
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program));
    gl.useProgram(program);
    gl.bindVertexArray(gl.createVertexArray());
    gl.bindTexture(gl.TEXTURE_3D, gl.createTexture());
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    gl.texImage3D(gl.TEXTURE_3D, 0, gl.RG8UI, SX, SY, SZ, 0, gl.RG_INTEGER, gl.UNSIGNED_BYTE, buildWorld());
    for (const key of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_3D, key, gl.NEAREST);
    for (const key of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T, gl.TEXTURE_WRAP_R]) gl.texParameteri(gl.TEXTURE_3D, key, gl.CLAMP_TO_EDGE);
    gl.uniform2f(gl.getUniformLocation(program, "uRes"), width, height);
    gl.viewport(0, 0, width, height);
    gl.enable(gl.SCISSOR_TEST);
    const tile = 160, pixel = new Uint8Array(4);
    for (let y = 0; y < height; y += tile) for (let x = 0; x < width; x += tile) {
      gl.scissor(x, y, tile, tile);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      gl.readPixels(x, y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel); // ждём плитку, не копим очередь
      if (gl.isContextLost()) throw new Error("Видеокарта сбросила контекст");
      await frame();
    }
    const result = document.createElement("canvas");
    result.width = width; result.height = height;
    result.getContext("2d").drawImage(source, 0, 0);
    gl.getExtension("WEBGL_lose_context")?.loseContext();
    return result;
  }

  window.LauncherBackground = { renderValley };
})();

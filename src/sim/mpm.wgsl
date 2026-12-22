// Nieve como material elastoplástico: MLS-MPM en 2D con el modelo de
// Stomakhin et al. 2013. Un nodo de malla = un subpíxel = una unidad.
//
// WGSL no tiene atómicos de coma flotante: las partículas suman a la malla en
// punto fijo. Cada subpaso son dos despachos: `particles` lee las velocidades
// de la malla (G2P), actualiza y vuelve a volcar (P2G); `grid` convierte
// momento en velocidad y deja los acumuladores a cero para el siguiente.

struct Params {
    waves: array<vec4f, 3>, // kx, ky, amplitud, fase
    size: vec2u,            // malla, con márgenes
    visible_h: u32,
    top: u32,               // filas de margen sobre la pantalla
    stir: vec4f,            // x, y, vx, vy
    stir_radius: f32,       // 0 = sin ratón
    wind: f32,
    dt: f32,
    shift_y: f32,           // solo para `rebase`
}

struct Particle {
    pos: vec2f,
    vel: vec2f,
    c: vec4f,   // campo afín, por columnas
    f: vec4f,   // deformación elástica, por columnas
    jp: f32,    // compactación plástica; 0 = partícula inexistente
    rho: f32,   // densidad local; < 0 = aún no ha pasado por la malla
    fall: f32,  // velocidad terminal
    light: f32, // brillo en el aire
}

@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read_write> particles: array<Particle>;
@group(0) @binding(2) var<storage, read_write> accum: array<atomic<i32>>; // mx, my, m
@group(0) @binding(3) var<storage, read_write> nodes: array<vec4f>;       // vx, vy, m
@group(0) @binding(4) var<storage, read_write> image: array<atomic<u32>>;

const FIXED = 131072.0;      // 2^17
const IMAGE_FIXED = 65536.0;
const MASS = 0.25;           // 4 partículas por subpíxel en reposo
const GRAVITY = 60.0;
const DRAG_TIME = 0.3;

const YOUNG = 1.0e5;
const POISSON = 0.2;
const MU = YOUNG / (2.0 * (1.0 + POISSON));
const LAMBDA = YOUNG * POISSON / ((1.0 + POISSON) * (1.0 - 2.0 * POISSON));
const HARDENING = 10.0;
const MAX_HARDENING = 6.0;
const COMPRESS = 0.025;      // deformación antes de aplastarse
const STRETCH = 0.0045;      // deformación antes de romperse
// Los copos sueltos llegan sin historia de deformación; esta presión evita
// que se amontonen más partículas de las que caben.
const PACKED = 1.3;
const PACK_PRESSURE = 3.0e4;

const IDENTITY = vec4f(1.0, 0.0, 0.0, 1.0);

fn weights(fx: f32) -> vec3f {
    let a = 1.5 - fx;
    let b = fx - 1.0;
    let c = fx - 0.5;
    return vec3f(0.5 * a * a, 0.75 - b * b, 0.5 * c * c);
}

// La malla es periódica en x; en y las partículas nunca tocan el borde.
fn node_index(base: vec2i, i: i32, j: i32) -> u32 {
    let w = i32(P.size.x);
    return u32(base.y + j) * P.size.x + u32((base.x + i + w) % w);
}

// 1 = copo suelto en el aire, 0 = nieve apoyada.
fn airborne(rho: f32) -> f32 {
    return 1.0 - smoothstep(0.45, 0.75, rho);
}

fn wind_at(p: vec2f) -> vec2f {
    var u = vec2f(P.wind, 0.0);
    for (var i = 0; i < 3; i++) {
        let w = P.waves[i];
        u += w.z * cos(dot(w.xy, p) + w.w) * vec2f(w.y, -w.x);
    }
    return u;
}

@compute @workgroup_size(64)
fn step_particles(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= arrayLength(&particles)) { return; }
    var p = particles[id.x];
    if (p.jp == 0.0) { return; }

    var elastic = p.f;
    if (p.rho >= 0.0) {
        // --- G2P ---
        let base = vec2i(floor(p.pos - 0.5));
        let fx = p.pos - vec2f(base);
        let wx = weights(fx.x);
        let wy = weights(fx.y);
        var v = vec2f(0.0);
        var c = mat2x2f(0.0, 0.0, 0.0, 0.0);
        var rho = 0.0;
        for (var j = 0; j < 3; j++) {
            for (var i = 0; i < 3; i++) {
                let node = nodes[node_index(base, i, j)];
                let w = wx[i] * wy[j];
                let d = vec2f(f32(i), f32(j)) - fx;
                v += w * node.xy;
                rho += w * node.z;
                c += 4.0 * w * mat2x2f(node.xy * d.x, node.xy * d.y);
            }
        }
        let air = airborne(rho);
        let target_v = wind_at(p.pos - vec2f(0.0, f32(P.top))) + vec2f(0.0, p.fall);
        v += P.dt * (air * (target_v - v) / DRAG_TIME + vec2f(0.0, (1.0 - air) * GRAVITY));

        // Nunca más de media celda por subpaso.
        let limit = 0.5 / P.dt;
        v = clamp(v, vec2f(-limit), vec2f(limit));
        p.vel = v;
        p.rho = rho;
        p.pos += P.dt * v;
        let w = f32(P.size.x);
        p.pos.x -= floor(p.pos.x / w) * w;
        if (p.pos.x >= w) { p.pos.x = 0.0; }
        p.pos.y = clamp(p.pos.y, 1.5, f32(P.size.y) - 2.5);

        if (air > 0.9) {
            // En el aire no hay tensión que recordar.
            elastic = IDENTITY;
            p.jp = 1.0;
            c = mat2x2f(0.0, 0.0, 0.0, 0.0);
        } else {
            let f = mat2x2f(elastic.xy, elastic.zw);
            let g = f + P.dt * (c * f);
            elastic = vec4f(g[0], g[1]);
        }
        p.c = vec4f(c[0], c[1]);
    }

    // --- Plasticidad: F = R·S; se limitan los autovalores de S ---
    let f = mat2x2f(elastic.xy, elastic.zw);
    let rot = vec2f(f[0].x + f[1].y, f[0].y - f[1].x);
    let len = max(length(rot), 1e-6);
    let cs = rot / len;
    let r = mat2x2f(cs.x, cs.y, -cs.y, cs.x);
    let s = transpose(r) * f;
    let mean = 0.5 * (s[0].x + s[1].y);
    let dev = vec2f(0.5 * (s[0].x - s[1].y), 0.5 * (s[0].y + s[1].x));
    let radius = length(dev);
    let s1 = clamp(mean + radius, 1.0 - COMPRESS, 1.0 + STRETCH);
    let s2 = clamp(mean - radius, 1.0 - COMPRESS, 1.0 + STRETCH);
    let m2 = 0.5 * (s1 + s2);
    var d2 = vec2f(0.0);
    if (radius > 1e-7) { d2 = dev * (0.5 * (s1 - s2) / radius); }
    let clamped = mat2x2f(m2 + d2.x, d2.y, d2.y, m2 - d2.x);
    let fe = r * clamped;
    let j_old = mean * mean - radius * radius;
    let j_new = s1 * s2;
    p.jp = clamp(p.jp * j_old / j_new, 0.6, 1.1);
    p.f = vec4f(fe[0], fe[1]);

    // --- Tensión de Kirchhoff ---
    let hard = min(exp(HARDENING * (1.0 - p.jp)), MAX_HARDENING);
    let pressure = LAMBDA * hard * (j_new - 1.0) * j_new
        - PACK_PRESSURE * clamp(p.rho - PACKED, 0.0, 2.0);
    let tau = 2.0 * MU * hard * ((fe - r) * transpose(fe))
        + mat2x2f(pressure, 0.0, 0.0, pressure);
    let affine = MASS * (mat2x2f(p.c.xy, p.c.zw) - (4.0 * P.dt) * tau);

    // --- P2G ---
    let base = vec2i(floor(p.pos - 0.5));
    let fx = p.pos - vec2f(base);
    let wx = weights(fx.x);
    let wy = weights(fx.y);
    for (var j = 0; j < 3; j++) {
        for (var i = 0; i < 3; i++) {
            let w = wx[i] * wy[j];
            let d = vec2f(f32(i), f32(j)) - fx;
            let mom = vec2i(round(w * (MASS * p.vel + affine * d) * FIXED));
            let at = 3u * node_index(base, i, j);
            atomicAdd(&accum[at], mom.x);
            atomicAdd(&accum[at + 1u], mom.y);
            atomicAdd(&accum[at + 2u], i32(round(w * MASS * FIXED)));
        }
    }
    if (p.rho < 0.0) { p.rho = 0.0; }
    particles[id.x] = p;
}

@compute @workgroup_size(64)
fn step_grid(@builtin(global_invocation_id) id: vec3u) {
    let n = P.size.x * P.size.y;
    if (id.x >= n) { return; }
    let mx = atomicExchange(&accum[3u * id.x], 0);
    let my = atomicExchange(&accum[3u * id.x + 1u], 0);
    let m = atomicExchange(&accum[3u * id.x + 2u], 0);
    if (m <= 0) {
        nodes[id.x] = vec4f(0.0);
        return;
    }
    let cell = vec2u(id.x % P.size.x, id.x / P.size.x);
    var v = vec2f(f32(mx), f32(my)) / f32(m);
    if (P.stir_radius > 0.0) {
        let away = distance(vec2f(cell), P.stir.xy + vec2f(0.0, f32(P.top)));
        let grip = 1.0 - smoothstep(0.6 * P.stir_radius, P.stir_radius, away);
        v = mix(v, P.stir.zw, 0.3 * grip);
    }
    if (cell.y >= P.top + P.visible_h) {
        v = vec2f(0.0); // suelo adherente
    }
    nodes[id.x] = vec4f(v, f32(m) / FIXED, 0.0);
}

// Imagen: nieve posada desde la malla (> 1), copos sueltos uno a uno (<= 1).
@compute @workgroup_size(64)
fn draw_grid(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= P.size.x * P.visible_h) { return; }
    // Media binomial 3×3: tapa los poros que deja el ruido entre partículas.
    let base = vec2i(i32(id.x % P.size.x) - 1, i32(id.x / P.size.x + P.top) - 1);
    let kernel = vec3f(0.25, 0.5, 0.25);
    var rho = 0.0;
    for (var j = 0; j < 3; j++) {
        for (var i = 0; i < 3; i++) {
            rho += kernel[i] * kernel[j] * nodes[node_index(base, i, j)].z;
        }
    }
    var v = 0.0;
    if (rho > 0.45) { v = 1.0 + clamp(rho, 0.02, 1.0); }
    atomicStore(&image[id.x], u32(v * IMAGE_FIXED));
}

@compute @workgroup_size(64)
fn draw_particles(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= arrayLength(&particles)) { return; }
    let p = particles[id.x];
    if (p.jp == 0.0 || airborne(p.rho) < 0.5) { return; }
    let x = u32(round(p.pos.x)) % P.size.x;
    let y = i32(round(p.pos.y)) - i32(P.top);
    if (y < 0 || y >= i32(P.visible_h)) { return; }
    atomicMax(&image[u32(y) * P.size.x + x], u32(p.light * IMAGE_FIXED));
}

// Tras cambiar el tamaño: el suelo se mueve, lo que queda fuera desaparece.
@compute @workgroup_size(64)
fn rebase(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= arrayLength(&particles)) { return; }
    var p = particles[id.x];
    p.pos.y += P.shift_y;
    p.rho = -1.0;
    if (p.pos.x >= f32(P.size.x) || p.pos.y < 1.5) { p.jp = 0.0; }
    particles[id.x] = p;
}

//! Native 120 FPS GPUI cosmic constellation renderer (3D balloon tree ↔ 2D flat tree).
//! Zero HTML, zero JS, zero WebView — pure DirectX vector paths & layered radial glow halos.

use crate::state::{SkyNode, StarState};
use gpui_kit::*;
use std::collections::BTreeMap;
use std::f32::consts::TAU;

#[derive(Clone, Copy, Default)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[derive(Clone)]
pub struct LaidOutNode {
    pub idx: usize,
    pub p3: Vec3,
    pub p2: Point<f32>,
    pub screen: Point<f32>,
    pub depth: f32,
    pub radius: f32,
}

#[derive(Clone)]
pub struct BgStar {
    pub x: f32, // 0..1 normalized
    pub y: f32, // 0..1 normalized
    pub r: f32,
    pub alpha: f32,
    pub phase: f32,
}

pub fn make_starfield(count: usize) -> Vec<BgStar> {
    let mut seed: u32 = 0x9E37_79B9;
    let mut next = || -> f32 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed as f32) / (u32::MAX as f32)
    };
    (0..count)
        .map(|_| BgStar {
            x: next(),
            y: next(),
            r: 0.6 + next() * 1.4,
            alpha: 0.08 + next() * 0.36,
            phase: next() * TAU,
        })
        .collect()
}

pub fn star_color(state: StarState) -> Hsla {
    match state {
        StarState::Working => hsla(28.0 / 360.0, 0.96, 0.56, 1.0),      // vivid orange (agent touching target now)
        StarState::Discovered => hsla(218.0 / 360.0, 0.14, 0.38, 1.0),  // calm dim slate (mapped, untouched)
        StarState::Selected => hsla(198.0 / 360.0, 0.85, 0.62, 1.0),    // crisp sky blue (user queued)
        StarState::Decompiled => hsla(224.0 / 360.0, 0.90, 0.90, 1.0),  // crisp star white (decompiled + xrefs)
        StarState::Frozen => hsla(210.0 / 360.0, 0.96, 0.64, 1.0),      // crisp blue (checks frozen)
        StarState::Rewritten => hsla(268.0 / 360.0, 0.85, 0.66, 1.0),   // purple (author wrote Rust — distinct from green!)
        StarState::Verified => hsla(112.0 / 360.0, 0.88, 0.48, 1.0),    // crisp green (ONLY Verified is green!)
        StarState::Delivered => hsla(176.0 / 360.0, 0.86, 0.48, 1.0),   // bright cyan (delivered final code)
        StarState::Failed => hsla(352.0 / 360.0, 0.78, 0.56, 1.0),      // crisp red
        StarState::CannotVerify => hsla(44.0 / 360.0, 0.92, 0.54, 1.0), // amber (no tests)
        StarState::Group => hsla(220.0 / 360.0, 0.16, 0.46, 0.55),      // quiet dim hub (never confused with Frozen!)
    }
}

pub fn layout_nodes(nodes: &[SkyNode]) -> Vec<LaidOutNode> {
    if nodes.is_empty() {
        return Vec::new();
    }
    let id_to_idx: BTreeMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut roots: Vec<usize> = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if let Some(pid) = n.parent.as_deref()
            && let Some(&pi) = id_to_idx.get(pid)
        {
            children[pi].push(i);
        } else {
            roots.push(i);
        }
    }

    let mut p3 = vec![Vec3::default(); nodes.len()];
    let mut p2 = vec![point(0.0, 0.0); nodes.len()];

    // Clean balanced 3D constellation layout + 2D horizontal tree layout
    fn place_3d(
        idx: usize,
        depth: usize,
        center: Vec3,
        base_yaw: f32,
        spread: f32,
        children: &[Vec<usize>],
        out: &mut [Vec3],
    ) {
        out[idx] = center;
        let kids = &children[idx];
        if kids.is_empty() {
            return;
        }
        let base_radius = match depth {
            0 => 260.0,
            1 => 185.0,
            2 => 122.0,
            _ => 86.0,
        };
        let n = kids.len() as f32;
        const GOLDEN_ANGLE: f32 = 2.399_963_1;
        for (k, &ci) in kids.iter().enumerate() {
            let (dx, dy, dz, yaw) = if kids.len() >= 5 {
                // 3D Fibonacci spherical dandelion burst (matches dense Knowledge constellation clusters!)
                let u = 1.0 - 2.0 * ((k as f32 + 0.5) / n);
                let r_xy = (1.0 - u * u).max(0.0).sqrt();
                let theta = base_yaw + (k as f32) * GOLDEN_ANGLE;
                let shell = base_radius * (0.86 + 0.26 * ((k % 3) as f32) * 0.5);
                (
                    theta.cos() * r_xy * shell,
                    u * shell * 0.86,
                    theta.sin() * r_xy * shell,
                    theta,
                )
            } else {
                let frac = if kids.len() == 1 {
                    0.0
                } else {
                    (k as f32) / (n - 1.0) - 0.5
                };
                let yaw = if depth == 0 {
                    base_yaw + (k as f32) * (TAU / n.max(1.0))
                } else {
                    base_yaw + frac * spread
                };
                let elev = ((k as f32) * 2.13 + depth as f32 * 0.9).sin() * 0.42;
                (
                    yaw.cos() * elev.cos() * base_radius,
                    elev.sin() * base_radius * 0.68,
                    yaw.sin() * elev.cos() * base_radius,
                    yaw,
                )
            };
            place_3d(
                ci,
                depth + 1,
                Vec3 {
                    x: center.x + dx,
                    y: center.y + dy,
                    z: center.z + dz,
                },
                yaw,
                (spread * 0.78).max(0.9),
                children,
                out,
            );
        }
    }

    let r_count = roots.len() as f32;
    const GOLDEN_ANGLE: f32 = 2.399_963_1;
    for (ri, &root) in roots.iter().enumerate() {
        let center = if roots.len() == 1 {
            Vec3 { x: 0.0, y: 0.0, z: 0.0 }
        } else if roots.len() <= 12 {
            // Even radial ring around origin (never a flat diagonal line!)
            let theta = (ri as f32) * (TAU / r_count);
            let ring_r = (190.0 + r_count * 22.0).min(380.0);
            let elev = ((ri as f32) * 1.7).sin() * 0.25;
            Vec3 {
                x: theta.cos() * ring_r,
                y: elev * ring_r * 0.55,
                z: theta.sin() * ring_r,
            }
        } else {
            // 3D Fibonacci sphere for larger hub sets
            let u = 1.0 - 2.0 * ((ri as f32 + 0.5) / r_count);
            let r_xy = (1.0 - u * u).max(0.0).sqrt();
            let theta = (ri as f32) * GOLDEN_ANGLE;
            let sphere_r = (260.0 + r_count.sqrt() * 28.0).min(460.0);
            Vec3 {
                x: theta.cos() * r_xy * sphere_r,
                y: u * sphere_r * 0.82,
                z: theta.sin() * r_xy * sphere_r,
            }
        };
        place_3d(
            root,
            0,
            center,
            (ri as f32) * 1.4,
            2.35,
            &children,
            &mut p3,
        );
    }

    // 2D flat tree coordinates (normalized roughly around origin)
    let mut row_cursor = 0usize;
    fn place_2d(
        idx: usize,
        depth: usize,
        children: &[Vec<usize>],
        row_cursor: &mut usize,
        out: &mut [Point<f32>],
    ) -> f32 {
        let kids = &children[idx];
        if kids.is_empty() {
            let y = (*row_cursor as f32) * 34.0;
            *row_cursor += 1;
            out[idx] = point((depth as f32) * 155.0, y);
            return y;
        }
        let mut sum_y = 0.0;
        for &ci in kids {
            sum_y += place_2d(ci, depth + 1, children, row_cursor, out);
        }
        let avg_y = sum_y / (kids.len() as f32);
        out[idx] = point((depth as f32) * 155.0, avg_y);
        avg_y
    }
    for &root in &roots {
        place_2d(root, 0, &children, &mut row_cursor, &mut p2);
    }
    let max_x = p2.iter().map(|p| p.x).fold(0.0f32, f32::max);
    let max_y = p2.iter().map(|p| p.y).fold(0.0f32, f32::max);
    for p in &mut p2 {
        p.x -= max_x * 0.5;
        p.y -= max_y * 0.5;
    }

    (0..nodes.len())
        .map(|idx| LaidOutNode {
            idx,
            p3: p3[idx],
            p2: p2[idx],
            screen: point(0.0, 0.0),
            depth: 0.5,
            radius: if nodes[idx].is_leaf { 5.2 } else { 7.0 },
        })
        .collect()
}

pub fn project_nodes(
    layout: &mut [LaidOutNode],
    bounds: Bounds<Pixels>,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    morph_2d: f32, // 0.0 = 3D, 1.0 = 2D
    focus3: Vec3,
    focus2: Point<f32>,
) {
    let w: f32 = bounds.size.width.into();
    let h: f32 = bounds.size.height.into();
    let ox: f32 = bounds.origin.x.into();
    let oy: f32 = bounds.origin.y.into();
    let cx = ox + w * 0.50;
    let cy = oy + h * 0.48;
    let eye = 680.0f32;
    let (sy, cyw) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let base_scale = (w.min(h) / 560.0).clamp(0.62, 1.65) * zoom;

    for n in layout.iter_mut() {
        let px3 = n.p3.x - focus3.x;
        let py3 = n.p3.y - focus3.y;
        let pz3 = n.p3.z - focus3.z;
        let rx = px3 * cyw + pz3 * sy;
        let rz0 = pz3 * cyw - px3 * sy;
        let ry = py3 * cp - rz0 * sp;
        let rz = rz0 * cp + py3 * sp;

        let depth = (eye + rz).max(120.0);
        let persp = eye / depth;
        let sx3 = cx + rx * persp * base_scale;
        let sy3 = cy + ry * persp * base_scale;

        let sx2 = cx + (n.p2.x - focus2.x) * base_scale * 0.92;
        let sy2 = cy + (n.p2.y - focus2.y) * base_scale * 0.92;

        n.screen = point(
            sx3 + (sx2 - sx3) * morph_2d,
            sy3 + (sy2 - sy3) * morph_2d,
        );
        n.depth = (persp * 0.72 + morph_2d * 0.28).clamp(0.55, 1.35);
    }
}

pub fn paint_glow_star(
    window: &mut Window,
    center: Point<f32>,
    radius: f32,
    color: Hsla,
    hovered: bool,
    selected: bool,
    ring_color: Option<Hsla>,
) {
    // Layered soft halo quads (GPUI direct rounded fills — silky 120 FPS bloom)
    let layers = [
        (radius * 4.2, if hovered || selected { 0.16 } else { 0.08 }),
        (radius * 2.6, if hovered || selected { 0.26 } else { 0.15 }),
        (radius * 1.55, if hovered || selected { 0.48 } else { 0.30 }),
    ];
    for (r, alpha) in layers {
        let b = Bounds {
            origin: point(px(center.x - r), px(center.y - r)),
            size: size(px(r * 2.0), px(r * 2.0)),
        };
        let mut c = color;
        c.a *= alpha;
        window.paint_quad(fill(b, c).corner_radii(Corners::all(px(r))));
    }

    // Core star
    let core_r = if hovered || selected { radius * 1.25 } else { radius };
    let core_b = Bounds {
        origin: point(px(center.x - core_r), px(center.y - core_r)),
        size: size(px(core_r * 2.0), px(core_r * 2.0)),
    };
    window.paint_quad(fill(core_b, color).corner_radii(Corners::all(px(core_r))));

    // Crisp hot center dot
    let hot_r = (core_r * 0.45).max(1.2);
    let hot_b = Bounds {
        origin: point(px(center.x - hot_r), px(center.y - hot_r)),
        size: size(px(hot_r * 2.0), px(hot_r * 2.0)),
    };
    let hot = hsla(color.h, (color.s * 0.25).clamp(0.0, 1.0), 0.96, 0.92);
    window.paint_quad(fill(hot_b, hot).corner_radii(Corners::all(px(hot_r))));

    // Optional thin colored ring (group status, delivered accent, or hover/selection)
    if let Some(rc) = ring_color {
        let rr = core_r + 4.5;
        let rb = Bounds {
            origin: point(px(center.x - rr), px(center.y - rr)),
            size: size(px(rr * 2.0), px(rr * 2.0)),
        };
        let mut border = rc;
        border.a = if hovered { 0.95 } else { 0.62 };
        window.paint_quad(
            quad(
                rb,
                Corners::all(px(rr)),
                transparent_black(),
                Edges::all(px(if hovered { 1.8 } else { 1.2 })),
                border,
                BorderStyle::Solid,
            ),
        );
    }

    // Crisp bright selection ring for multi-selected stars
    if selected {
        let rr = core_r + 8.5;
        let rb = Bounds {
            origin: point(px(center.x - rr), px(center.y - rr)),
            size: size(px(rr * 2.0), px(rr * 2.0)),
        };
        window.paint_quad(
            quad(
                rb,
                Corners::all(px(rr)),
                transparent_black(),
                Edges::all(px(1.6)),
                hsla(0.0, 0.0, 0.98, 0.92),
                BorderStyle::Solid,
            ),
        );
    }
}

pub fn paint_group_hub(
    window: &mut Window,
    center: Point<f32>,
    radius: f32,
    hovered: bool,
    ring_color: Option<Hsla>,
) {
    let r = if hovered { radius * 1.35 } else { radius };
    let b = Bounds {
        origin: point(px(center.x - r), px(center.y - r)),
        size: size(px(r * 2.0), px(r * 2.0)),
    };
    let border = if let Some(mut rc) = ring_color {
        rc.a = if hovered { 0.95 } else { 0.72 };
        rc
    } else if hovered {
        hsla(218.0 / 360.0, 0.28, 0.72, 0.85)
    } else {
        hsla(218.0 / 360.0, 0.16, 0.44, 0.48)
    };
    window.paint_quad(
        quad(
            b,
            Corners::all(px(r)),
            hsla(222.0 / 360.0, 0.28, 0.10, 0.55),
            Edges::all(px(if hovered { 1.6 } else { 1.1 })),
            border,
            BorderStyle::Solid,
        ),
    );
}

pub fn paint_edge(window: &mut Window, a: Point<f32>, b: Point<f32>, color: Hsla, width: f32) {
    if !a.x.is_finite() || !a.y.is_finite() || !b.x.is_finite() || !b.y.is_finite() {
        return;
    }
    let mut pb = PathBuilder::stroke(px(width));
    pb.move_to(point(px(a.x), px(a.y)));
    pb.line_to(point(px(b.x), px(b.y)));
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

#[allow(dead_code)]
pub fn paint_satellites(window: &mut Window, center: Point<f32>, count: usize, seed: usize, color: Hsla, t: f32) {
    let n = count.min(18);
    if n == 0 {
        return;
    }
    for i in 0..n {
        let angle = (i as f32) * 2.399_963 + (seed as f32) * 0.7 + t * 0.08;
        let dist = 12.0 + ((i as f32) * 4.5).sqrt() * 6.0;
        let x = center.x + angle.cos() * dist;
        let y = center.y + angle.sin() * dist * 0.72;
        let r = 1.2;
        let b = Bounds {
            origin: point(px(x - r), px(y - r)),
            size: size(px(r * 2.0), px(r * 2.0)),
        };
        let mut c = color;
        c.a *= 0.34;
        window.paint_quad(fill(b, c).corner_radii(Corners::all(px(r))));
    }
}

pub fn hit_test(layout: &[LaidOutNode], pos: Point<Pixels>) -> Option<usize> {
    let px_x: f32 = pos.x.into();
    let px_y: f32 = pos.y.into();
    let mut best: Option<(usize, f32)> = None;
    for n in layout {
        let dx = px_x - n.screen.x;
        let dy = px_y - n.screen.y;
        let dist = (dx * dx + dy * dy).sqrt();
        let hit_r = (n.radius * n.depth + 11.0).max(16.0);
        if dist <= hit_r && best.is_none_or(|(_, bd)| dist < bd) {
            best = Some((n.idx, dist));
        }
    }
    best.map(|(idx, _)| idx)
}

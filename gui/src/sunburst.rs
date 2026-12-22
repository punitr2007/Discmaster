//! Files as a sunburst: folders as inner rings, what they hold further out, sized by bytes.

use std::f32::consts::{FRAC_PI_2, TAU};

use discmaster_core::files::Node;
use eframe::egui::{Align2, Color32, FontId, Mesh, Pos2, Sense, Ui, Vec2, ecolor::Hsva};

const MAX_RINGS: usize = 5;
/// Slices narrower than this (about 0.6°) are not drawn: they would only add noise.
const MIN_ANGLE: f32 = 0.01;

struct Slice {
    ring: usize,
    a0: f32,
    a1: f32,
    /// Child indexes from the shown folder.
    path: Vec<usize>,
    color: Color32,
}

fn depth(node: &Node) -> usize {
    1 + node.children.iter().filter(|c| c.dir).map(depth).max().unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
fn layout(
    node: &Node,
    ring: usize,
    rings: usize,
    (a0, a1): (f32, f32),
    path: &mut Vec<usize>,
    hue: Option<f32>,
    out: &mut Vec<Slice>,
) {
    let mut a = a0;
    let total = node.size.max(1) as f32;
    for (i, child) in node.children.iter().enumerate() {
        let span = (a1 - a0) * child.size as f32 / total;
        if span < MIN_ANGLE {
            break; // children are largest first, so the rest are smaller still
        }
        // Each top-level entry gets its own hue; deeper rings are darker shades of it.
        // Golden-ratio steps keep neighbouring hues far apart, however many entries there are.
        let h = hue.unwrap_or((0.55 + i as f32 * 0.618_034).fract());
        let v = 0.92 - 0.11 * ring as f32;
        path.push(i);
        out.push(Slice { ring, a0: a, a1: a + span, path: path.clone(), color: Hsva::new(h, 0.62, v, 1.0).into() });
        if child.dir && ring + 1 < rings {
            layout(child, ring + 1, rings, (a, a + span), path, Some(h), out);
        }
        path.pop();
        a += span;
    }
}

fn arc(mesh: &mut Mesh, c: Pos2, (r0, r1): (f32, f32), (a0, a1): (f32, f32), color: Color32) {
    let steps = ((a1 - a0) / 0.04).ceil().max(1.0) as usize;
    let at = |r: f32, a: f32| c + Vec2::angled(a - FRAC_PI_2) * r;
    for s in 0..steps {
        let (t0, t1) = (a0 + (a1 - a0) * s as f32 / steps as f32, a0 + (a1 - a0) * (s + 1) as f32 / steps as f32);
        let i = u32::try_from(mesh.vertices.len()).unwrap_or(u32::MAX);
        for p in [at(r0, t0), at(r1, t0), at(r1, t1), at(r0, t1)] {
            mesh.colored_vertex(p, color);
        }
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i, i + 2, i + 3);
    }
}

pub fn size_text(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.2} GB", b as f64 / f64::from(1u32 << 30)),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / f64::from(1u32 << 20)),
        b => format!("{:.0} KB", b as f64 / 1024.0),
    }
}

/// Draw the folder at `zoom` (child indexes from `root`). Click a folder to open it, the centre to go up.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn show(ui: &mut Ui, root: &Node, zoom: &mut Vec<usize>) {
    let shown = zoom.iter().fold(root, |n, &i| &n.children[i]);
    let side = ui.available_size().min_elem().clamp(240.0, 520.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    let c = rect.center();
    let hole = side * 0.14;
    let rings = depth(shown).min(MAX_RINGS);
    let ring_w = (side / 2.0 - hole) / rings as f32;
    let radii = |ring: usize| (hole + ring as f32 * ring_w + 1.0, hole + (ring + 1) as f32 * ring_w);

    let mut slices = Vec::new();
    layout(shown, 0, rings, (0.0, TAU), &mut Vec::new(), None, &mut slices);
    let mut mesh = Mesh::default();
    for s in &slices {
        arc(&mut mesh, c, radii(s.ring), (s.a0 + 0.002, s.a1 - 0.002), s.color);
    }
    let painter = ui.painter_at(rect);
    painter.add(mesh);
    let label = if zoom.is_empty() { "Whole disc".to_string() } else { shown.name.clone() };
    painter.text(
        c - Vec2::new(0.0, 8.0),
        Align2::CENTER_CENTER,
        size_text(shown.size),
        FontId::proportional(15.0),
        ui.visuals().strong_text_color(),
    );
    painter.text(
        c + Vec2::new(0.0, 10.0),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.0),
        ui.visuals().weak_text_color(),
    );

    // What is under the pointer: ring from the distance, slice from the angle.
    let Some(p) = response.hover_pos() else { return };
    let d = p - c;
    let r = d.length();
    let angle = (d.y.atan2(d.x) + FRAC_PI_2).rem_euclid(TAU);
    if r < hole {
        if !zoom.is_empty() {
            response.clone().on_hover_text_at_pointer("Back to the folder above");
            if response.clicked() {
                zoom.pop();
            }
        }
        return;
    }
    let ring = ((r - hole) / ring_w) as usize;
    let Some(hit) = slices.iter().find(|s| s.ring == ring && (s.a0..s.a1).contains(&angle)) else { return };
    let mut node = shown;
    let mut names = Vec::new();
    for &i in &hit.path {
        node = &node.children[i];
        names.push(node.name.as_str());
    }
    let kind = if node.dir { format!("folder, {} files", node.count_files()) } else { "file".into() };
    let pct = node.size as f64 * 100.0 / shown.size.max(1) as f64;
    response.clone().on_hover_text_at_pointer(format!("{}\n{} ({pct:.1}%), {kind}", names.join("/"), size_text(node.size)));
    if response.clicked() && node.dir {
        zoom.extend(&hit.path);
    }
}

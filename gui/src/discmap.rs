//! Draw a disc as seen from above: data regions as rings, empty space, and health-scan results.

use std::f32::consts::{FRAC_PI_2, TAU};

use discmaster_core::map::{DiscMap, Health, OUTER_MM, Scan};
use eframe::egui::{Color32, Mesh, Pos2, Sense, Ui, Vec2};

const BANDS: usize = 90;
const SLICES: usize = 128;
const DISC_MM: f32 = 60.0;
pub const EMPTY: Color32 = Color32::from_rgb(48, 51, 58);
pub const SLOW: Color32 = Color32::from_rgb(240, 160, 32);
pub const UNREADABLE: Color32 = Color32::from_rgb(226, 48, 48);
const PALETTE: [Color32; 8] = [
    Color32::from_rgb(66, 133, 244),
    Color32::from_rgb(52, 168, 83),
    Color32::from_rgb(171, 71, 188),
    Color32::from_rgb(0, 172, 193),
    Color32::from_rgb(124, 179, 66),
    Color32::from_rgb(92, 107, 192),
    Color32::from_rgb(38, 166, 154),
    Color32::from_rgb(141, 110, 99),
];

pub fn region_color(i: usize) -> Color32 {
    PALETTE[i % PALETTE.len()]
}

/// One patch of a ring, from radius `ra` to `rb` mm, in angular slice `a`.
fn patch(mesh: &mut Mesh, c: Pos2, px: f32, (ra, rb): (f32, f32), a: usize, color: Color32) {
    #[allow(clippy::cast_precision_loss)]
    let (t0, t1) = (a as f32 / SLICES as f32 * TAU - FRAC_PI_2, (a + 1) as f32 / SLICES as f32 * TAU - FRAC_PI_2);
    let i = u32::try_from(mesh.vertices.len()).unwrap_or(u32::MAX);
    for (r, t) in [(ra, t0), (rb, t0), (rb, t1), (ra, t1)] {
        mesh.colored_vertex(c + Vec2::angled(t) * r * px, color);
    }
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i, i + 2, i + 3);
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn paint(ui: &mut Ui, map: &DiscMap, scan: Option<&Scan>, side: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let (c, px) = (rect.center(), side / 2.0 / DISC_MM);
    let painter = ui.painter_at(rect);
    painter.circle_filled(c, DISC_MM * px, Color32::from_rgb(78, 82, 90)); // rim beyond the data area

    let r0 = map.inner_mm();
    let band_mm = (OUTER_MM - r0) / BANDS as f32;
    let cells = scan.map(|s| (s.cell, s.cells.lock().map(|c| c.clone()).unwrap_or_default()));
    // Worst result per patch, placed along the spiral.
    let mut worst = vec![Health::Unread; BANDS * SLICES];
    if let Some((cell, cells)) = &cells {
        for (i, h) in cells.iter().enumerate().filter(|(_, h)| **h != Health::Unread) {
            let (s0, s1) = (i as u32 * cell, ((i as u32 + 1) * cell).min(map.used));
            let b = (((map.radius_mm(s0) - r0) / band_mm) as usize).min(BANDS - 1);
            // A cell covers part of a lap, or several: mark every slice it passes.
            let first = (map.laps(s0) * SLICES as f32) as usize;
            let last = ((map.laps(s1) * SLICES as f32) as usize).max(first).min(first + SLICES - 1);
            for a in first..=last {
                let w = &mut worst[b * SLICES + a % SLICES];
                *w = (*w).max(*h);
            }
        }
    }

    let mut mesh = Mesh::default();
    for b in 0..BANDS {
        let (ra, rb) = (r0 + b as f32 * band_mm, r0 + (b + 1) as f32 * band_mm);
        let (s0, s1) = (map.sector_at(ra), map.sector_at(rb).min(map.used));
        let mid = map.sector_at(ra.midpoint(rb));
        let base = if mid >= map.used { EMPTY } else { region_color(map.region_at(mid).unwrap_or(0)) };
        // Patches between the scanned spots count as good once the whole ring has been read.
        let pending = cells.as_ref().is_some_and(|(cell, cells)| {
            s0 < s1 && (s0 / cell..s1.div_ceil(*cell)).any(|i| cells.get(i as usize).is_none_or(|h| *h == Health::Unread))
        });
        for a in 0..SLICES {
            let color = match worst[b * SLICES + a] {
                Health::Slow => SLOW,
                Health::Unreadable => UNREADABLE,
                _ if mid >= map.used => EMPTY,
                Health::Unread if pending => base.gamma_multiply(0.35),
                _ => base,
            };
            patch(&mut mesh, c, px, (ra, rb), a, color);
        }
    }
    painter.add(mesh);
    painter.circle_filled(c, 7.5 * px, ui.visuals().panel_fill); // centre hole
}

pub fn chip(ui: &mut Ui, color: Color32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
    ui.painter().rect_filled(rect, 2.0, color);
    ui.label(text);
}

/// The legend and numbers under the picture.
pub fn legend(ui: &mut Ui, map: &DiscMap, scan: Option<&Scan>) {
    ui.horizontal_wrapped(|ui| {
        for (i, r) in map.regions.iter().enumerate().take(12) {
            chip(ui, region_color(i), &r.name);
        }
        if map.regions.len() > 12 {
            ui.label(format!("and {} more", map.regions.len() - 12));
        }
        chip(ui, EMPTY, "No data");
        if scan.is_some() {
            chip(ui, SLOW, "Slow (wear)");
            chip(ui, UNREADABLE, "Unreadable");
        }
    });
    let pct = f64::from(map.used) * 100.0 / f64::from(map.capacity.max(1));
    let kind = if map.media == discmaster_core::map::Media::Cd { "CD" } else { "DVD" };
    ui.label(format!(
        "{kind}: data fills {pct:.0}% of a standard disc, out to {:.1} mm from the centre.",
        map.radius_mm(map.used)
    ));
    if let Some(s) = scan {
        let (good, slow, bad) = s.counts();
        let total = s.cells.lock().map_or(0, |c| c.len()).max(1) as f64;
        #[allow(clippy::cast_precision_loss)]
        let p = |n: usize| n as f64 * 100.0 / total;
        ui.strong(format!("Read so far: {:.1}% fine, {:.1}% slow, {:.1}% unreadable.", p(good), p(slow), p(bad)));
    }
    ui.weak(
        "Distance from the centre is accurate. Position around the disc is approximate, so a straight scratch shows as a smudge.",
    );
}

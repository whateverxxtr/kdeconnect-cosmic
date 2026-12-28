use eframe::egui::{self, Color32, Pos2, Rect, Rounding, Stroke, Vec2};
use qrcode::{Color, QrCode};

/// Yüksek kontrastlı (beyaz zemin + koyu modül + sessiz bölge) vektörel QR kod çizer.
/// Açık veya koyu COSMIC temasında tüm telefon kameraları tarafından sorunsuz okunur.
pub fn draw_qr(ui: &mut egui::Ui, data: &str, size_px: f32, border_color: Color32) {
    let Ok(code) = QrCode::new(data.as_bytes()) else {
        ui.label("QR kod oluşturulamadı.");
        return;
    };

    let modules = code.width();
    let quiet = 2usize;
    let total = modules + quiet * 2;
    let cell = size_px / total as f32;

    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size_px), egui::Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, Rounding::same(12.0), Color32::WHITE);
    painter.rect_stroke(rect, Rounding::same(12.0), Stroke::new(1.5_f32, border_color));

    let dark = Color32::from_rgb(18, 20, 26);
    for y in 0..modules {
        for x in 0..modules {
            if code[(x, y)] == Color::Dark {
                let min = Pos2::new(
                    rect.min.x + (x + quiet) as f32 * cell,
                    rect.min.y + (y + quiet) as f32 * cell,
                );
                let cell_rect = Rect::from_min_size(min, Vec2::splat(cell.ceil()));
                painter.rect_filled(cell_rect, 0.0, dark);
            }
        }
    }
}

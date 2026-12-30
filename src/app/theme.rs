//! Per-window colors and custom controls. Never share settings across app windows.
mod palette;
mod pattern;
use super::Page;
use eframe::egui::{self, Color32, Response, RichText, Stroke, Ui};
pub(crate) use palette::Palette;
pub use palette::Theme;
pub(super) use pattern::panel;

const CAUTION: Color32 = Color32::from_rgb(83, 59, 39);
const CAUTION_HOVER: Color32 = Color32::from_rgb(104, 73, 45);
const CAUTION_ACTIVE: Color32 = Color32::from_rgb(68, 46, 31);

fn current(ctx: &egui::Context) -> Option<Theme> {
    ctx.data(|d| d.get_temp(egui::Id::unique("app-palette")))
}
pub(super) fn palette(ui: &Ui) -> &'static Palette {
    current(ui.ctx()).unwrap_or_default().palette()
}
pub(super) fn sync(ctx: &egui::Context, theme: Theme) {
    if current(ctx) == Some(theme) {
        return;
    }
    apply(ctx, theme);
    ctx.request_discard("theme changed");
    ctx.request_repaint();
}

pub(super) fn apply(ctx: &egui::Context, theme: Theme) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("app-palette"), theme));
    let colors = theme.palette();
    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = None;
    visuals.weak_text_color = Some(colors.muted);
    visuals.panel_fill = colors.background;
    visuals.window_fill = colors.surface;
    visuals.window_stroke = Stroke::new(1.0, colors.border);
    visuals.extreme_bg_color = colors.input;
    visuals.text_edit_bg_color = Some(colors.input);
    visuals.code_bg_color = colors.input;
    visuals.faint_bg_color = colors.stripe;
    visuals.hyperlink_color = colors.accent;
    visuals.selection.bg_fill = colors.selection;
    visuals.selection.stroke = Stroke::new(1.0, colors.text);
    visuals.warn_fg_color = colors.warning;
    visuals.error_fg_color = colors.error;
    visuals.text_cursor.stroke.color = colors.accent;
    visuals.disabled_alpha = 0.48;
    visuals.window_corner_radius = 10.into();
    visuals.menu_corner_radius = 8.into();

    set_widget(
        colors.radius,
        &mut visuals.widgets.noninteractive,
        colors.surface,
        colors.border,
        colors.text,
    );
    set_widget(
        colors.radius,
        &mut visuals.widgets.inactive,
        colors.raised,
        colors.border,
        colors.text,
    );
    set_widget(
        colors.radius,
        &mut visuals.widgets.hovered,
        colors.hovered,
        colors.accent,
        colors.text,
    );
    set_widget(
        colors.radius,
        &mut visuals.widgets.active,
        colors.active,
        colors.accent,
        colors.text,
    );
    set_widget(
        colors.radius,
        &mut visuals.widgets.open,
        colors.hovered,
        colors.gold,
        colors.text,
    );
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        // Rows own pointer gestures. Only copyable document text opts into selection.
        style.interaction.selectable_labels = false;
        // Preserve the existing layout and interaction density.
        style.spacing.item_spacing = egui::vec2(9.0, 7.0);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
    });
}

fn set_widget(
    radius: u8,
    widget: &mut egui::style::WidgetVisuals,
    fill: Color32,
    border: Color32,
    text: Color32,
) {
    widget.bg_fill = fill;
    widget.weak_bg_fill = fill;
    widget.bg_stroke = Stroke::new(1.0, border);
    widget.fg_stroke = Stroke::new(1.0, text);
    widget.corner_radius = radius.into();
    widget.expansion = 0.0;
}

// Draw in logical points: no symbol font dependency, and no separate click
// target or keyboard focus stop between an icon and its localized title.
fn tab_icon(theme: Theme, painter: &egui::Painter, page: Page, rect: egui::Rect, emphasized: bool) {
    let colors = theme.palette();
    let color = match page {
        Page::Backups | Page::Help if theme != Theme::Original => colors.muted,
        Page::Files => colors.accent,
        Page::Backups => Color32::from_rgb(133, 215, 208),
        Page::Help => Color32::from_rgb(247, 199, 140),
    };
    let color = if emphasized {
        color
    } else {
        color.gamma_multiply(0.86)
    };
    let stroke = Stroke::new(if emphasized { 1.8 } else { 1.5 }, color);
    let p = |x, y| rect.center() + egui::vec2(x, y);
    match page {
        Page::Files => {
            for y in [-5.0, 0.0, 5.0] {
                painter.circle_filled(p(-6.0, y), 1.4, color);
                painter.line_segment([p(-2.5, y), p(7.0, y)], stroke);
            }
        }
        Page::Backups => {
            // History: a counter-clockwise arrow around clock hands.
            let arc = (0..=28)
                .map(|i| {
                    let a = (191.0 + i as f32 * 11.0).to_radians();
                    p(6.6 * a.cos(), 6.6 * a.sin())
                })
                .collect();
            painter.add(egui::Shape::line(arc, stroke));
            painter.add(egui::Shape::line(
                vec![p(-7.0, -5.5), p(-6.8, -1.0), p(-2.5, -1.6)],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![p(0.0, -3.7), p(0.0, 0.0), p(3.0, 2.0)],
                stroke,
            ));
        }
        Page::Help => {
            painter.add(egui::Shape::closed_line(
                vec![
                    p(-7.0, -5.5),
                    p(-3.5, -5.5),
                    p(0.0, -4.0),
                    p(3.5, -5.5),
                    p(7.0, -5.5),
                    p(7.0, 5.0),
                    p(3.5, 5.0),
                    p(0.0, 6.5),
                    p(-3.5, 5.0),
                    p(-7.0, 5.0),
                ],
                stroke,
            ));
            painter.line_segment([p(0.0, -4.0), p(0.0, 6.5)], stroke);
        }
    }
}

pub(super) fn tab(ui: &mut Ui, page: Page, selected: bool, label: &str) -> Response {
    let colors = palette(ui);
    let title = RichText::new(label).color(if selected { colors.text } else { colors.muted });
    let icon_id = egui::IdSalt::new("tab-icon");
    let icon = egui::Atom::custom(icon_id, egui::Vec2::splat(18.0));
    let button = egui::Button::new((icon, if selected { title.strong() } else { title }))
        .gap(5.0)
        .min_size(egui::vec2(0.0, 30.0))
        .frame(false)
        .atom_ui(ui);
    let emphasized = selected || button.hovered() || button.has_focus();
    if let Some(rect) = button.rect(icon_id) {
        tab_icon(
            current(ui.ctx()).unwrap_or_default(),
            ui.painter(),
            page,
            rect,
            emphasized,
        );
    }
    let response = button.response;
    if emphasized {
        let line = response.rect.shrink2(egui::vec2(2.0, 0.0));
        ui.painter().line_segment(
            [line.left_bottom(), line.right_bottom()],
            Stroke::new(
                if selected { 3.0 } else { 1.0 },
                if selected { colors.tab } else { colors.border },
            ),
        );
    }
    response
}

pub(super) fn korean_available(ui: &Ui) -> bool {
    ui.ctx()
        .fonts_mut(|fonts| fonts.has_glyphs(&egui::FontId::proportional(14.0), "가한글"))
}
pub fn language_switch(
    ui: &mut Ui,
    current: super::i18n::Language,
) -> Option<super::i18n::Language> {
    let colors = palette(ui);
    use super::i18n::Language;
    let mut change = None;
    let korean_available = korean_available(ui);
    egui::Frame::new()
        .fill(colors.input)
        .stroke(Stroke::new(1.0, colors.border))
        .corner_radius(12)
        .inner_margin(2)
        .show(ui, |ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (lang, label, name) in [
                    (Language::English, "A", "English"),
                    (
                        Language::Korean,
                        if korean_available { "가" } else { "KO" },
                        "한국어",
                    ),
                ] {
                    let selected = current == lang;
                    let enabled = lang != Language::Korean || korean_available;
                    let response = ui
                        .add_enabled(
                            enabled,
                            egui::Button::new(RichText::new(label).strong().color(if selected {
                                colors.on_primary
                            } else {
                                colors.muted
                            }))
                            .fill(if selected {
                                colors.primary
                            } else {
                                colors.input
                            })
                            .stroke(Stroke::NONE)
                            .corner_radius(10)
                            .min_size(egui::vec2(30.0, 22.0)),
                        )
                        .on_hover_text(name)
                        .on_disabled_hover_text(
                            "Install Windows Korean fonts and restart VARrecomp to use Korean.",
                        );
                    if response.has_focus() || response.hovered() {
                        ui.painter().rect_stroke(
                            response.rect,
                            10,
                            Stroke::new(1.0, colors.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if response.clicked() && !selected {
                        change = Some(lang);
                    }
                }
            });
        });
    change
}

pub(super) fn refresh_button(ui: &mut Ui, enabled: bool, spinning: bool, label: &str) -> Response {
    let colors = palette(ui);
    let response = ui.add_enabled(
        enabled,
        egui::Button::new("").min_size(egui::vec2(30., 26.)),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let color = if enabled || spinning {
        if current(ui.ctx()) == Some(Theme::Original) {
            colors.accent
        } else {
            colors.text
        }
    } else {
        colors.muted
    };
    let rotation = if spinning {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(40));
        ui.input(|i| (i.time % 1.) as f32 * std::f32::consts::TAU)
    } else {
        0.
    };
    // Two arrows distinguish refresh from the single category-sort arrow.
    for end in [rotation - 0.25, rotation - 0.25 + std::f32::consts::PI] {
        let center = response.rect.center();
        let path = (0..=16)
            .map(|n| center + egui::Vec2::angled(end - (16 - n) as f32 * 0.145) * 7.)
            .collect();
        let radial = egui::Vec2::angled(end);
        let tip = center + radial * 7.;
        let base = tip - egui::vec2(-radial.y, radial.x) * 3.4;
        let stroke = Stroke::new(1.8, color);
        ui.painter().add(egui::Shape::line(path, stroke));
        ui.painter().add(egui::Shape::line(
            vec![base - radial * 2.8, tip, base + radial * 2.8],
            stroke,
        ));
    }
    response
}

pub fn primary_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    let colors = palette(ui);
    colored_button(
        ui,
        enabled,
        label,
        [colors.primary, colors.primary_hover, colors.primary_active],
        primary_border(ui),
        colors.on_primary,
    )
}

/// The label, hit area and neighbours never move when work starts or ends.
pub(super) fn job_button(
    ui: &mut Ui,
    enabled: bool,
    primary: bool,
    label: &str,
    active: Option<&str>,
) -> Response {
    let colors = palette(ui);
    let width = if primary { 132. } else { 137. };
    let mut button = egui::Button::new(RichText::new(active.unwrap_or(label)).strong().color(
        if primary && active.is_none() {
            colors.on_primary
        } else {
            colors.text
        },
    ))
    .min_size(egui::vec2(width, 27.))
    .truncate();
    if primary {
        button = button
            .fill(colors.primary)
            .stroke(Stroke::new(1., primary_border(ui)));
    }
    if active.is_some() {
        button = button
            .fill(colors.active)
            .stroke(Stroke::new(1., colors.accent))
            .sense(egui::Sense::hover());
    }
    let response = ui.add_enabled(enabled || active.is_some(), button);
    if active.is_some() {
        let center = response.rect.left_center() + egui::vec2(13., 0.);
        let phase = ui.input(|i| (i.time % 1.) as f32 * std::f32::consts::TAU);
        let path = (0..=15)
            .map(|i| center + egui::Vec2::angled(phase + i as f32 * 0.32) * 5.)
            .collect();
        ui.painter()
            .add(egui::Shape::line(path, Stroke::new(1.8, colors.text)));
    }
    response
}

pub fn caution_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    let colors = palette(ui);
    colored_button(
        ui,
        enabled,
        label,
        [CAUTION, CAUTION_HOVER, CAUTION_ACTIVE],
        colors.warning,
        colors.text,
    )
}

pub fn delete_button(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    let colors = palette(ui);
    colored_button(
        ui,
        enabled,
        label,
        [
            Color32::from_rgb(103, 39, 58),
            Color32::from_rgb(132, 48, 68),
            Color32::from_rgb(82, 29, 46),
        ],
        colors.error,
        colors.text,
    )
}

fn colored_button(
    ui: &mut Ui,
    enabled: bool,
    label: &str,
    fills: [Color32; 3],
    border: Color32,
    text: Color32,
) -> Response {
    let colors = palette(ui);
    ui.scope(|ui| {
        let visuals = &mut ui.style_mut().visuals;
        set_widget(
            colors.radius,
            &mut visuals.widgets.inactive,
            fills[0],
            border,
            text,
        );
        set_widget(
            colors.radius,
            &mut visuals.widgets.hovered,
            fills[1],
            border,
            text,
        );
        set_widget(
            colors.radius,
            &mut visuals.widgets.active,
            fills[2],
            border,
            text,
        );
        ui.add_enabled(enabled, egui::Button::new(RichText::new(label).strong()))
    })
    .inner
}

fn primary_border(ui: &Ui) -> Color32 {
    let colors = palette(ui);
    match current(ui.ctx()).unwrap_or_default() {
        Theme::Original => colors.accent,
        Theme::Classic => colors.tag,
        _ => colors.primary,
    }
}
impl Palette {
    pub fn status_color(&self, status: &str) -> Color32 {
        match status {
            "Failed" | "Invalid VAR" | "No access" | "Unsupported" => self.error,
            "In use" | "Read-only" | "Check file" | "Check backup" => self.warning,
            "Interrupted" | "Changed" | "Needs review" => self.warning,
            "Repacked" | "Restored" | "Stored" => self.success,
            _ => self.muted,
        }
    }

    pub fn log_color(&self, tag: &str, historical: bool) -> Color32 {
        if historical {
            return self.muted;
        }
        match tag {
            "error" => self.error,
            "warning" => self.warning,
            "success" => self.success,
            _ => self.muted,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color32) -> f64 {
        let linear = |byte: u8| {
            let value = f64::from(byte) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }
    fn contrast(a: Color32, b: Color32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn four_themes_cover_all_surfaces_and_emphasis() {
        let ctx = egui::Context::default();
        for t in Theme::ALL {
            assert_eq!(Theme::from_code(t.code()), t);
            apply(&ctx, t);
            assert_eq!(current(&ctx), Some(t));
            let p = t.palette();
            let style = ctx.global_style();
            assert_eq!(style.visuals.panel_fill, p.background);
            assert_eq!(style.visuals.selection.bg_fill, p.selection);
            assert_eq!(style.visuals.widgets.hovered.bg_stroke.color, p.accent);
            for bg in [
                p.background,
                p.surface,
                p.stripe,
                p.input,
                p.selection,
                p.head,
                p.panel,
            ] {
                for fg in [
                    p.text, p.muted, p.accent, p.gold, p.success, p.warning, p.error,
                ] {
                    assert!(contrast(fg, bg) >= 4.5, "{t:?}: {fg:?} on {bg:?}");
                }
            }
            for bg in [p.primary, p.primary_hover, p.primary_active] {
                assert!(contrast(p.on_primary, bg) >= 4.5, "{t:?}: button on {bg:?}");
            }
            for bg in [p.input, p.progress] {
                assert!(contrast(p.text, bg) >= 4.5, "{t:?}: progress on {bg:?}");
            }
            for fg in [p.eta, p.used, p.growth, p.free] {
                assert!(contrast(fg, p.background) >= 4.5);
            }
            for bg in [CAUTION, CAUTION_HOVER, CAUTION_ACTIVE] {
                assert!(contrast(p.text, bg) >= 4.5);
            }
            assert_eq!(p.status_color("Repacked"), p.success);
            assert_eq!(p.status_color("Restored"), p.success);
            assert_eq!(p.status_color("Needs review"), p.warning);
            assert_eq!(p.status_color("Failed"), p.error);
            assert_eq!(p.log_color("success", false), p.success);
            assert_eq!(p.log_color("error", true), p.muted);
        }
    }
}

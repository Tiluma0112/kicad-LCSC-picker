use super::*;
use egui::{Rect, Sense, Ui};

pub(super) fn primary(colors: Palette, title: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(title).color(colors.on_primary))
        .fill(colors.primary)
        .stroke(Stroke::NONE)
}

pub(super) fn strip(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover())
        .0
}

pub(super) fn span(rect: Rect, start: f32, width: f32) -> Rect {
    Rect::from_min_size(
        rect.min + Vec2::new(start, 0.0),
        Vec2::new(width.max(0.0), rect.height()),
    )
}

pub(super) fn child(ui: &mut Ui, rect: Rect, layout: Layout) -> Ui {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    child.shrink_clip_rect(rect);
    child.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    child
}

// The parent allocates a row exactly once. Cell contents cannot resize siblings.
pub(super) fn cell<R>(ui: &mut Ui, rect: Rect, align: Align, add: impl FnOnce(&mut Ui) -> R) -> R {
    let layout = if align == Align::Max {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center).with_main_align(align)
    };
    add(&mut child(ui, rect, layout))
}

pub(super) fn price_input(ui: &mut Ui, text: &mut String, hint: &str) -> bool {
    let response = ui.add_sized(
        [62.0, 26.0],
        egui::TextEdit::singleline(text)
            .hint_text(RichText::new(hint).color(Palette::from(ui.visuals()).muted))
            .vertical_align(Align::Center)
            .horizontal_align(Align::Center),
    );
    response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

pub(super) fn category_row(
    ui: &mut Ui,
    title: &str,
    count: u64,
    selected: bool,
    expanded: Option<bool>,
) -> (bool, bool) {
    let colors = Palette::from(ui.visuals());
    let rect = strip(ui, 28.0);
    let id = ui.make_persistent_id(("category", ui.next_auto_id()));
    let response = ui
        .interact(span(rect, 20.0, rect.width() - 20.0), id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected || response.hovered() {
        ui.painter().rect_filled(
            rect,
            5,
            if selected {
                colors.selected
            } else {
                colors.hover
            },
        );
    }
    let mut toggle = false;
    if let Some(open) = expanded {
        let arrow = span(rect, 0.0, 20.0);
        toggle = ui
            .interact(arrow, id.with("arrow"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked();
        let center = arrow.center();
        let dir = if open { Vec2::Y } else { Vec2::X };
        let side = dir.rot90();
        ui.painter().add(egui::Shape::line(
            vec![
                center - dir * 1.5 - side * 3.0,
                center + dir * 1.5,
                center - dir * 1.5 + side * 3.0,
            ],
            Stroke::new(1.4, colors.muted),
        ));
    }
    let left = if expanded.is_some() { 22.0 } else { 34.0 };
    let start = rect.width() - 58.0;
    let color = if selected {
        colors.accent
    } else if expanded.is_some() {
        colors.text
    } else {
        colors.muted
    };
    cell(ui, span(rect, left, start - left), Align::Min, |ui| {
        ui.add(
            egui::Label::new(RichText::new(title).color(color).size(13.0))
                .truncate()
                .selectable(false),
        );
    });
    let formatted = format_count(count as usize);
    ui.painter().text(
        rect.right_center() - Vec2::new(6.0, 0.0),
        Align2::RIGHT_CENTER,
        &formatted,
        FontId::proportional(11.5),
        if selected {
            colors.accent
        } else {
            colors.muted
        },
    );
    (
        toggle,
        response
            .on_hover_text(format!("{title} · {formatted}"))
            .clicked(),
    )
}

pub(super) fn facet_column(
    ui: &mut Ui,
    rect: Rect,
    title: &str,
    filter: &mut String,
    options: &[String],
    selected: &mut BTreeSet<String>,
    restore_y: Option<f32>,
) -> f32 {
    let colors = Palette::from(ui.visuals());
    let mut panel = child(
        ui,
        rect.shrink2(Vec2::new(3.0, 2.0)),
        Layout::top_down(Align::Min),
    );
    panel.spacing_mut().item_spacing.y = 2.0;
    panel.spacing_mut().interact_size.y = 21.0;
    let top = strip(&mut panel, 26.0);
    cell(&mut panel, top, Align::Min, |ui| {
        ui.label(RichText::new(title).strong().size(13.0));
        ui.add_sized(
            ui.available_size(),
            egui::TextEdit::singleline(filter)
                .hint_text(RichText::new("过滤").color(colors.muted))
                .vertical_align(Align::Center)
                .margin(egui::Margin::symmetric(5, 2)),
        );
    });
    let needle = filter.trim().to_lowercase();
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(title)
        .min_scrolled_height(0.0)
        .auto_shrink([false, false]);
    if let Some(y) = restore_y {
        scroll = scroll.vertical_scroll_offset(y);
    }
    scroll
        .show(&mut panel, |ui| {
            let mut shown = false;
            for option in options {
                if !needle.is_empty() && !option.to_lowercase().contains(&needle) {
                    continue;
                }
                shown = true;
                let mut checked = selected.contains(option);
                if ui
                    .checkbox(&mut checked, RichText::new(option).size(12.5))
                    .on_hover_text(option)
                    .changed()
                {
                    if checked {
                        selected.insert(option.clone());
                    } else {
                        selected.remove(option);
                    }
                }
            }
            if !shown {
                ui.label(
                    RichText::new(if options.is_empty() {
                        "暂无选项"
                    } else {
                        "无匹配项"
                    })
                    .size(12.0)
                    .color(colors.muted),
                );
            }
        })
        .state
        .offset
        .y
}

pub(super) struct Columns {
    pub model: Rect,
    pub brand: Rect,
    pub code: Rect,
    pub price: Rect,
    pub stock: Rect,
    pub actions: Rect,
}

impl Columns {
    #[cfg(test)]
    pub fn model_text(&self) -> Rect {
        self.model_text_with_inset(52.0)
    }

    pub fn model_text_with_inset(&self, inset: f32) -> Rect {
        if self.model.width() >= inset + 208.0 {
            self.model.with_min_x(self.model.left() + inset)
        } else {
            self.model
        }
    }

    pub fn new(rect: Rect, scale: f32) -> Self {
        let mut s = if scale.is_finite() {
            scale.clamp(0.80, 1.40)
        } else {
            1.0
        };
        let end = rect.width() - 12.0;
        // On narrow layouts tall rows must not push columns into each other:
        // shrink the column scale until the model column still has room.
        let mut brand = end - 404.0 * s;
        while s > 0.80 && brand < 180.0 {
            s = (s - 0.02).max(0.80);
            brand = end - 404.0 * s;
        }
        let stock = end - 84.0 * s;
        let price = stock - 108.0 * s;
        let code = price - 104.0 * s;
        brand = code - 108.0 * s;
        let model = (brand - (brand * 0.30).clamp(92.0, 220.0))
            .max(130.0)
            .min((brand - 50.0).max(70.0));
        Self {
            model: span(rect, 10.0, (model - 22.0).max(50.0)),
            brand: span(rect, model, (brand - model - 10.0).max(40.0)),
            code: span(rect, brand, 98.0 * s),
            price: span(rect, code, 94.0 * s),
            stock: span(rect, price, 98.0 * s),
            actions: span(rect, stock + 14.0 * s, 60.0 * s),
        }
    }
}

pub(super) fn sort_link(ui: &mut Ui, rect: Rect, title: &str, active: bool) -> bool {
    let colors = Palette::from(ui.visuals());
    cell(ui, rect, Align::Max, |ui| {
        ui.link(RichText::new(title).size(12.0).color(if active {
            colors.accent
        } else {
            colors.muted
        }))
        .on_hover_text("点击切换排序")
        .clicked()
    })
}

fn line(ui: &mut Ui, rect: Rect, text: &str, color: Color32, link: bool, size: f32) -> bool {
    let label = egui::Label::new(RichText::new(text).size(size).color(color))
        .selectable(false)
        .truncate()
        .sense(if link { Sense::click() } else { Sense::hover() });
    let response = cell(ui, rect, Align::Min, |ui| ui.add(label)).on_hover_text(text);
    link && response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn halves(rect: Rect) -> [Rect; 2] {
    [
        rect.with_max_y(rect.center().y),
        rect.with_min_y(rect.center().y),
    ]
}

pub(super) fn draw_product_row(
    ui: &mut Ui,
    part: &CatalogPart,
    ready: bool,
    selected: bool,
    layout: &RowLayout,
    thumb_texture: Option<&egui::TextureHandle>,
) -> RowActions {
    let colors = Palette::from(ui.visuals());
    let rect = strip(ui, layout.row_height);
    let mut actions = RowActions::default();
    let row_resp = ui.interact(
        rect,
        ui.make_persistent_id(("row_select", &part.lcsc)),
        Sense::click(),
    );
    if row_resp.clicked() {
        actions.selected = true;
    }
    if selected {
        ui.painter().rect_filled(rect, 3, colors.selected);
        ui.painter()
            .rect_filled(span(rect, 0.0, 3.0), 1, colors.accent);
    } else if ui.rect_contains_pointer(rect) {
        ui.painter().rect_filled(rect, 3, colors.hover);
    }
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(1.0, colors.divider),
    );
    let columns = Columns::new(rect.shrink2(Vec2::new(0.0, layout.vpad)), layout.col_scale);
    let thumb_inset = layout.thumb_side + 10.0;
    if columns.model.width() >= thumb_inset + 208.0 {
        let side = layout.thumb_side;
        let thumb_rect = Rect::from_min_size(
            egui::pos2(columns.model.left(), columns.model.center().y - side * 0.5),
            Vec2::splat(side),
        );
        let hovered = ui.rect_contains_pointer(thumb_rect);
        thumbnail(ui, thumb_rect, part, hovered, layout, thumb_texture);
        if hovered {
            actions.thumb_hover = Some(thumb_rect);
        }
    }
    let model = columns.model_text_with_inset(thumb_inset);
    let fs = layout.line_size();
    let [name, desc] = halves(model);
    let title = if part.mpn.trim().is_empty() {
        &part.lcsc
    } else {
        &part.mpn
    };
    actions.place = line(ui, name, title, colors.accent, ready, fs);
    line(ui, desc, &part.description, colors.muted, false, fs);
    let [brand, package] = halves(columns.brand);
    line(ui, brand, &part.manufacturer, colors.text, false, fs);
    line(ui, package, &part.package, colors.muted, false, fs);
    let [code, library] = halves(columns.code);
    if line(ui, code, &part.lcsc, colors.accent, true, fs) {
        actions.copied = Some(part.lcsc.clone());
    }
    cell(ui, library, Align::Min, |ui| {
        draw_library_badge(ui, part.library_type, (fs * 0.88).clamp(9.5, 13.0));
    });
    let price = part
        .lowest_price()
        .map(|p| format!("¥ {p:.4}"))
        .unwrap_or_else(|| "—".to_owned());
    cell(ui, columns.price, Align::Max, |ui| {
        let label = ui.label(RichText::new(price).size(fs).color(colors.text));
        if !part.price_breaks.is_empty() {
            label.on_hover_ui(|ui| {
                ui.label(RichText::new("阶梯单价").strong());
                for tier in &part.price_breaks {
                    ui.label(format_price_break(tier));
                }
            });
        }
    });
    cell(ui, columns.stock, Align::Max, |ui| {
        ui.label(
            RichText::new(format_count(part.stock as usize))
                .size(fs)
                .color(if part.stock > 0 {
                    colors.success
                } else {
                    colors.muted
                }),
        );
    });
    let has_sheet = part.datasheet.starts_with("https://") || part.datasheet.starts_with("http://");
    // Keep the selection target under the pointer even if the next part has no PDF.
    let link_h = (19.0 * layout.font_scale).clamp(17.0, 26.0);
    let area = columns
        .actions
        .with_max_y(columns.actions.bottom() - link_h);
    let button_h = (25.0 * layout.font_scale)
        .clamp(20.0, 34.0)
        .min(area.height());
    let button_max = columns.actions.width().max(40.0);
    let button_w = (60.0 * layout.font_scale).clamp(40.0, button_max);
    let button_text = (13.0 * layout.font_scale).clamp(11.0, 18.0);
    actions.place |= cell(ui, area, Align::Center, |ui| {
        ui.add(
            egui::Button::new(RichText::new("选用").size(button_text).color(colors.accent))
                .fill(colors.selected)
                .stroke(Stroke::NONE)
                .min_size(Vec2::new(button_w, button_h)),
        )
        .clicked()
            && ready
    });
    if has_sheet {
        cell(
            ui,
            columns.actions.with_min_y(area.bottom()),
            Align::Center,
            |ui| {
                if ui
                    .add_sized(
                        ui.available_size(),
                        egui::Button::new(
                            RichText::new("数据手册")
                                .size((11.5 * layout.font_scale).clamp(10.0, 15.5))
                                .color(colors.muted),
                        )
                        .frame(false),
                    )
                    .on_hover_text(&part.datasheet)
                    .clicked()
                {
                    actions.open_url = Some(part.datasheet.clone());
                }
            },
        );
    }
    actions
}

fn thumbnail(
    ui: &Ui,
    rect: Rect,
    part: &CatalogPart,
    hovered: bool,
    layout: &RowLayout,
    texture: Option<&egui::TextureHandle>,
) {
    let colors = Palette::from(ui.visuals());
    let painter = ui.painter();
    let rounding = (rect.width() * 0.14).clamp(4.0, 9.0).round() as u8;
    painter.rect_filled(
        rect,
        rounding,
        if hovered {
            colors.selected
        } else {
            colors.inset
        },
    );
    let mut drew_photo = false;
    if layout.photo {
        if let Some(texture) = texture {
            let size = texture.size_vec2();
            if size.x > 0.0 && size.y > 0.0 {
                let inner = rect.shrink(1.0);
                let scale = (inner.width() / size.x).min(inner.height() / size.y);
                let fitted = Rect::from_center_size(inner.center(), size * scale);
                painter.image(
                    texture.id(),
                    fitted,
                    Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    Palette::PHOTO_TINT,
                );
                drew_photo = true;
            }
        }
    }
    if !drew_photo {
        draw_icon(colors, painter, rect.center(), rect.width() / 42.0, part);
    }
    if hovered {
        painter.rect_stroke(
            rect,
            rounding,
            Stroke::new(1.5, colors.accent),
            egui::StrokeKind::Inside,
        );
    }
}

pub(super) fn draw_library_badge(ui: &mut Ui, library_type: LibraryType, font_size: f32) {
    let colors = Palette::from(ui.visuals());
    let (label, fg, bg) = match library_type {
        LibraryType::Basic => ("基础库", colors.success, colors.success_bg),
        LibraryType::Preferred => ("优选库", colors.warning, colors.warning_bg),
        LibraryType::Extended => ("扩展库", colors.muted, colors.inset),
        LibraryType::Unknown => ("未知", colors.muted, colors.inset),
    };
    egui::Frame::NONE
        .fill(bg)
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(label).size(font_size).color(fg)).selectable(false),
            );
        });
}

/// Return a concise SMT economy hint and mounting hint for JLCPCB assembly.
pub(super) fn smt_process_hint(part: &CatalogPart) -> (&'static str, &'static str) {
    let economy = match part.library_type {
        LibraryType::Basic => "基础库 · 免换料费",
        LibraryType::Preferred => "优选库 · 常用推荐",
        LibraryType::Extended => "扩展库 · 含换料费",
        LibraryType::Unknown => "库类型未知",
    };
    let text = format!("{} {}", part.package, part.description).to_ascii_uppercase();
    let mount = if text.contains("DIP")
        || text.contains("THROUGH HOLE")
        || text.contains("TH ")
        || text.contains("插件")
        || text.contains("直插")
        || text.contains("TO-220")
        || text.contains("TO-92")
        || text.contains("AXIAL")
        || text.contains("RADIAL")
    {
        "直插 / 插件"
    } else if text.contains("SMD")
        || text.contains("SMT")
        || text.contains("SOP")
        || text.contains("SOIC")
        || text.contains("QFN")
        || text.contains("LQFP")
        || text.contains("SOT")
        || text.contains("TSSOP")
        || text.contains("0402")
        || text.contains("0603")
        || text.contains("0805")
        || text.contains("1206")
        || text.contains("BGA")
        || text.contains("贴片")
    {
        "SMT 贴片"
    } else {
        "工艺待核实"
    };
    (economy, mount)
}

/// Extract compact, human-readable electrical specs (voltage, power, tolerance,
/// dielectric/temp coeff, Vds/Id/Rds(on), resistance/capacitance/inductance,
/// frequency, package size) from a catalog description for display as pill chips.
pub(super) fn extract_key_specs(description: &str) -> Vec<String> {
    let mut specs = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut push = |value: String| {
        if seen.insert(value.to_ascii_lowercase()) && specs.len() < 8 {
            specs.push(value);
        }
    };
    for raw in description
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '，' || c == '；')
    {
        let token = raw.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '（' | '）'));
        if token.is_empty() || token.len() > 16 {
            continue;
        }
        let upper = token.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "X5R" | "X7R" | "X7S" | "X8R" | "C0G" | "NP0" | "Y5V" | "Z5U"
        ) {
            push(upper);
            continue;
        }
        if (upper.starts_with("VDS:")
            || upper.starts_with("ID:")
            || upper.starts_with("RDS(ON):")
            || upper.starts_with("VDS=")
            || upper.starts_with("ID="))
            && token.chars().any(|c| c.is_ascii_digit())
        {
            push(token.to_owned());
            continue;
        }
        if token.starts_with('±')
            && (token.ends_with('%')
                || upper.ends_with("PPM")
                || upper.ends_with("PPM/℃")
                || upper.ends_with("PPM/°C"))
            && token.len() <= 11
        {
            push(token.to_owned());
            continue;
        }
        if matches!(upper.as_str(), "0201" | "0402" | "0603" | "0805" | "1206" | "1210" | "2512")
            || (upper.starts_with("SMD")
                && upper.len() <= 9
                && upper[3..].chars().all(|c| c.is_ascii_digit() || c == 'X'))
        {
            push(upper);
            continue;
        }
        let is_unit_value = |suffixes: &[&str]| -> bool {
            suffixes.iter().any(|suffix| {
                token.strip_suffix(suffix).is_some_and(|num| {
                    !num.is_empty()
                        && num
                            .chars()
                            .all(|c| c.is_ascii_digit() || c == '.' || c == '/')
                        && num.chars().any(|c| c.is_ascii_digit())
                })
            })
        };
        if is_unit_value(&["kV", "mV", "V"])
            || is_unit_value(&["mW", "W"])
            || is_unit_value(&["mA", "uA", "µA", "A"])
            || is_unit_value(&["GHz", "MHz", "kHz", "Hz"])
            || is_unit_value(&["MΩ", "kΩ", "mΩ", "Ω"])
            || is_unit_value(&["uF", "µF", "nF", "pF", "mF"])
            || is_unit_value(&["uH", "µH", "nH", "mH"])
        {
            push(token.to_owned());
        }
    }
    specs
}

fn draw_icon(
    colors: Palette,
    painter: &egui::Painter,
    center: egui::Pos2,
    k: f32,
    part: &CatalogPart,
) {
    let sym_fg = colors.symbol_ink;
    let sym_bg = colors.symbol_body;
    let sw = (1.5 * k).clamp(1.0, 2.4);
    let stroke = Stroke::new(sw, sym_fg);
    let p = |x: f32, y: f32| egui::pos2(center.x + x * k, center.y + y * k);

    match part.first_category.as_str() {
        "Resistors" => {
            // KiCad Device:R (IEC rectangular body + horizontal leads)
            painter.line_segment([p(-16.0, 0.0), p(-9.0, 0.0)], stroke);
            painter.line_segment([p(9.0, 0.0), p(16.0, 0.0)], stroke);
            let body = Rect::from_center_size(center, Vec2::new(18.0 * k, 8.0 * k));
            painter.rect_stroke(body, 0, stroke, egui::StrokeKind::Middle);
        }
        "Capacitors" => {
            // KiCad Device:C (parallel plates + horizontal leads)
            painter.line_segment([p(-16.0, 0.0), p(-3.0, 0.0)], stroke);
            painter.line_segment([p(3.0, 0.0), p(16.0, 0.0)], stroke);
            let plate_stroke = Stroke::new((sw * 1.25).clamp(1.3, 3.0), sym_fg);
            painter.line_segment([p(-3.0, -9.0), p(-3.0, 9.0)], plate_stroke);
            painter.line_segment([p(3.0, -9.0), p(3.0, 9.0)], plate_stroke);
        }
        "Inductors, Coils, Chokes" => {
            // KiCad Device:L (4 semi-circular coil arcs + horizontal leads)
            painter.line_segment([p(-16.0, 2.0), p(-10.0, 2.0)], stroke);
            painter.line_segment([p(10.0, 2.0), p(16.0, 2.0)], stroke);
            let r = 2.5 * k;
            for i in 0..4 {
                let cx = -7.5 + i as f32 * 5.0;
                let pts: Vec<egui::Pos2> = (0..=8)
                    .map(|step| {
                        let a = std::f32::consts::PI * (1.0 - step as f32 / 8.0);
                        egui::pos2(
                            center.x + cx * k + r * a.cos(),
                            center.y + 2.0 * k - r * a.sin(),
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(pts, stroke));
            }
        }
        "Diodes" | "Optoelectronics" => {
            // KiCad Device:D / Device:LED (1=K bar on left, 2=A triangle on right)
            painter.line_segment([p(-16.0, 0.0), p(-6.0, 0.0)], stroke);
            painter.line_segment([p(6.0, 0.0), p(16.0, 0.0)], stroke);
            painter.line_segment([p(-6.0, -7.0), p(-6.0, 7.0)], stroke);
            let tri = vec![p(-6.0, 0.0), p(6.0, -6.5), p(6.0, 6.5)];
            painter.add(egui::Shape::convex_polygon(
                tri,
                Color32::TRANSPARENT,
                stroke,
            ));
            let is_led = part.second_category.to_ascii_lowercase().contains("led");
            if is_led {
                let arrow_s = Stroke::new((sw * 0.85).clamp(0.9, 1.8), sym_fg);
                for dx in [-1.5_f32, 3.5_f32] {
                    let s = p(dx, -9.0);
                    let e = p(dx - 4.0, -14.0);
                    painter.line_segment([s, e], arrow_s);
                    painter.line_segment([e, p(dx - 3.6, -11.4)], arrow_s);
                    painter.line_segment([e, p(dx - 1.4, -13.4)], arrow_s);
                }
            }
        }
        "Transistors/Thyristors" => {
            // KiCad Transistor_BJT / FET symbol (circle + base bar + C/E leads)
            painter.circle_stroke(p(1.5, 0.0), 10.5 * k, stroke);
            painter.line_segment([p(-15.0, 0.0), p(-3.5, 0.0)], stroke);
            painter.line_segment(
                [p(-3.5, -6.5), p(-3.5, 6.5)],
                Stroke::new((sw * 1.2).max(1.3), sym_fg),
            );
            painter.line_segment([p(-3.5, -3.5), p(5.5, -9.5)], stroke);
            painter.line_segment([p(5.5, -9.5), p(5.5, -14.5)], stroke);
            painter.line_segment([p(-3.5, 3.5), p(5.5, 9.5)], stroke);
            painter.line_segment([p(5.5, 9.5), p(5.5, 14.5)], stroke);
            // Emitter arrow
            let arrow = vec![p(5.0, 9.2), p(1.4, 8.8), p(3.1, 6.2)];
            painter.add(egui::Shape::convex_polygon(arrow, sym_fg, Stroke::NONE));
        }
        "Crystals, Oscillators, Resonators" => {
            // KiCad Device:Crystal (outer plates + central quartz rectangle)
            painter.line_segment([p(-16.0, 0.0), p(-7.0, 0.0)], stroke);
            painter.line_segment([p(7.0, 0.0), p(16.0, 0.0)], stroke);
            painter.line_segment([p(-7.0, -7.5), p(-7.0, 7.5)], stroke);
            painter.line_segment([p(7.0, -7.5), p(7.0, 7.5)], stroke);
            painter.rect_stroke(
                Rect::from_center_size(center, Vec2::new(7.5 * k, 15.0 * k)),
                0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        "Amplifiers/Comparators" => {
            // KiCad Amplifier_Operational triangle with + / - inputs
            let tri = vec![p(-9.0, -10.0), p(-9.0, 10.0), p(11.0, 0.0)];
            painter.add(egui::Shape::convex_polygon(tri, sym_bg, stroke));
            painter.line_segment([p(-15.5, -4.5), p(-9.0, -4.5)], stroke);
            painter.line_segment([p(-15.5, 4.5), p(-9.0, 4.5)], stroke);
            painter.line_segment([p(11.0, 0.0), p(16.0, 0.0)], stroke);
            let s = Stroke::new((sw * 0.85).max(0.9), sym_fg);
            painter.line_segment([p(-6.8, -4.5), p(-3.6, -4.5)], s);
            painter.line_segment([p(-6.8, 4.5), p(-3.6, 4.5)], s);
            painter.line_segment([p(-5.2, 2.9), p(-5.2, 6.1)], s);
        }
        "Connectors" | "Terminal" => {
            // KiCad Connector_Generic box with pin stubs & terminal circles
            let box_rect = Rect::from_center_size(p(2.5, 0.0), Vec2::new(14.0 * k, 20.0 * k));
            painter.rect_filled(box_rect, 0, sym_bg);
            painter.rect_stroke(box_rect, 0, stroke, egui::StrokeKind::Middle);
            for y in [-6.0_f32, 0.0, 6.0] {
                painter.line_segment([p(-14.5, y), p(-4.5, y)], stroke);
                painter.circle_stroke(p(0.5, y), (1.8 * k).max(1.2), stroke);
            }
        }
        _ => {
            // KiCad IC symbol rectangle (yellow fill, dark-red stroke, side pins)
            let box_rect = Rect::from_center_size(center, Vec2::new(18.0 * k, 22.0 * k));
            painter.rect_filled(box_rect, 0, sym_bg);
            painter.rect_stroke(box_rect, 0, stroke, egui::StrokeKind::Middle);
            for y in [-7.0_f32, 0.0, 7.0] {
                painter.line_segment([p(-15.5, y), p(-9.0, y)], stroke);
                painter.line_segment([p(9.0, y), p(15.5, y)], stroke);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::extract_key_specs;

    #[test]
    fn extracts_common_electrical_specs() {
        let specs = extract_key_specs("100nF ±10% 50V X7R 0603 MLCC");
        assert!(specs.contains(&"±10%".to_owned()));
        assert!(specs.contains(&"50V".to_owned()));
        assert!(specs.contains(&"X7R".to_owned()));

        let res = extract_key_specs("10kΩ ±1% 1/10W 75V Thick Film");
        assert!(res.contains(&"±1%".to_owned()));
        assert!(res.contains(&"1/10W".to_owned()));
        assert!(res.contains(&"75V".to_owned()));

        let xtal = extract_key_specs("8MHz ±10ppm 20pF SMD3225");
        assert!(xtal.contains(&"8MHz".to_owned()));
        assert!(xtal.contains(&"±10ppm".to_owned()));
        assert!(xtal.contains(&"20pF".to_owned()));
        assert!(xtal.contains(&"SMD3225".to_owned()));

        let mos = extract_key_specs("N-MOSFET Vds:30V Id:4.2A Rds(on):50mΩ SOT-23");
        assert!(mos.contains(&"Vds:30V".to_owned()));
        assert!(mos.contains(&"Id:4.2A".to_owned()));
        assert!(mos.contains(&"Rds(on):50mΩ".to_owned()));
    }
}

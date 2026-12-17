use crate::app::{Desk, Dialog};
use crate::git::Operation;
use crate::theme;
#[cfg(not(target_os = "macos"))]
use crate::theme::{Theme, ThemeAction, ThemeSelection};
#[cfg(not(target_os = "macos"))]
use eframe::egui::UiBuilder;
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Frame, Galley, Layout, Margin, Painter, Rect, RichText,
    Sense, Stroke, Vec2, pos2, text::LayoutJob,
};
use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod macos_fonts;

pub(crate) const ROW: f32 = 25.0;
pub(crate) const DETAIL_SIZE: f32 = 12.0;
pub(crate) const CONTROL_HEIGHT: f32 = 26.0;
pub(crate) const MULTI_SELECT_MODIFIER: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl"
};
#[cfg(not(target_os = "macos"))]
const TOOLBAR_HEIGHT: f32 = 40.0;
pub(crate) const TITLE_HEIGHT: f32 = 34.0;
const TITLE_BUTTON_HEIGHT: f32 = 24.0;
const TITLE_BUTTON_MIN_WIDTH: f32 = 25.0;
pub(crate) const WINDOW_BUTTON_WIDTH: f32 = 46.0;

pub(crate) fn click_modifiers(response: &egui::Response) -> egui::Modifiers {
    // A released modifier may already be absent from the frame's current input state.
    let pointer = response.clicked_by(egui::PointerButton::Primary);
    response.ctx.input(|input| {
        input
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                } if pointer && Some(*pos) == response.interact_pointer_pos() => Some(*modifiers),
                egui::Event::Key {
                    key: egui::Key::Enter | egui::Key::Space,
                    pressed: true,
                    modifiers,
                    ..
                } if !pointer => Some(*modifiers),
                _ => None,
            })
            .unwrap_or(input.modifiers)
    })
}

#[cfg(not(target_os = "macos"))]
pub(crate) struct WindowButtons {
    pub maximized: bool,
    pub maximize_hovered: bool,
    pub maximize_pressed: bool,
}

#[cfg(not(target_os = "macos"))]
#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "Win32 uses these hit-test regions")
)]
pub(crate) struct ToolbarRegions {
    pub drag: Rect,
    pub controls: [Rect; 3],
    pub maximize: Option<Rect>,
}

pub fn install_style(ctx: &egui::Context) {
    egui_extras::install_image_loaders(ctx);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 5.0);
        style.spacing.button_padding = Vec2::new(9.0, 4.0);
        style.spacing.interact_size = Vec2::new(36.0, CONTROL_HEIGHT);
        for (role, size) in [
            (egui::TextStyle::Body, 14.0),
            (egui::TextStyle::Button, 13.0),
            (egui::TextStyle::Small, 11.0),
            (egui::TextStyle::Heading, 21.0),
        ] {
            style.text_styles.insert(role, FontId::proportional(size));
        }
    });
    let mut fonts = egui::FontDefinitions::default();
    if let Some(windows) = std::env::var_os("WINDIR") {
        let path = PathBuf::from(windows).join("Fonts");
        for (name, file, family, first) in [
            ("segoe", "segoeui.ttf", egui::FontFamily::Proportional, true),
            ("consolas", "consola.ttf", egui::FontFamily::Monospace, true),
        ] {
            if let Ok(bytes) = std::fs::read(path.join(file)) {
                fonts
                    .font_data
                    .insert(name.into(), egui::FontData::from_owned(bytes).into());
                if let Some(list) = fonts.families.get_mut(&family) {
                    if first {
                        list.insert(0, name.into());
                    } else {
                        list.push(name.into());
                    }
                }
            }
        }
        if let Ok(bytes) = std::fs::read(path.join("msyh.ttc")) {
            fonts
                .font_data
                .insert("yahei".into(), egui::FontData::from_owned(bytes).into());
            for list in fonts.families.values_mut() {
                list.push("yahei".into());
            }
        }
    }
    #[cfg(target_os = "macos")]
    macos_fonts::install(&mut fonts);
    ctx.set_fonts(fonts);
}

pub(crate) fn paint(ui: &egui::Ui, rect: Rect, x: f32, text: &str, font: FontId, color: Color32) {
    ui.painter()
        .with_clip_rect(rect.intersect(ui.clip_rect()))
        .text(
            pos2(x, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            font,
            color,
        );
}

pub(crate) fn fit_line(
    painter: &egui::Painter,
    text: String,
    font: FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    fit_line_job(
        painter,
        LayoutJob::simple_singleline(text, font, color),
        width,
    )
}

pub(crate) fn fit_line_job(
    painter: &egui::Painter,
    mut job: LayoutJob,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    job.break_on_newline = false;
    job.wrap.max_width = width.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    painter.layout_job(job)
}

pub(crate) fn centered_baseline(painter: &Painter, font: FontId) -> f32 {
    let sample = painter.layout_no_wrap("Ag".into(), font, Color32::PLACEHOLDER);
    galley_baseline(&sample) - sample.size().y / 2.0
}

pub(crate) fn galley_baseline(galley: &Galley) -> f32 {
    galley
        .rows
        .first()
        .and_then(|row| row.glyphs.first())
        .map_or(0.0, |glyph| glyph.pos.y)
}

pub(crate) fn paint_baseline(
    painter: &Painter,
    x: f32,
    baseline: f32,
    galley: std::sync::Arc<Galley>,
    color: Color32,
) {
    painter.galley(pos2(x, baseline - galley_baseline(&galley)), galley, color);
}

pub(crate) fn compact_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).size(DETAIL_SIZE))
        .min_size(Vec2::new(25.0, CONTROL_HEIGHT))
}

pub(crate) fn small_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(compact_button(text))
}

pub(crate) struct Checkbox<'a> {
    checked: &'a mut bool,
    label: egui::WidgetText,
    indeterminate: bool,
}

impl<'a> Checkbox<'a> {
    pub(crate) fn new(checked: &'a mut bool, label: impl Into<egui::WidgetText>) -> Self {
        Self {
            checked,
            label: label.into(),
            indeterminate: false,
        }
    }

    pub(crate) fn indeterminate(mut self, indeterminate: bool) -> Self {
        self.indeterminate = indeterminate;
        self
    }
}

impl egui::Widget for Checkbox<'_> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        ui.scope(|ui| {
            let widgets = &mut ui.visuals_mut().widgets;
            // Suppress egui's mark while retaining its box, text color and checkbox behavior.
            for visuals in [
                &mut widgets.noninteractive,
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
                &mut widgets.open,
            ] {
                visuals.fg_stroke.width = 0.0;
            }
            let response = ui.add(
                egui::Checkbox::new(self.checked, self.label).indeterminate(self.indeterminate),
            );
            if ui.is_rect_visible(response.rect) && (self.indeterminate || *self.checked) {
                let icon = if self.indeterminate {
                    egui::include_image!("../assets/icons/branch-mixed.svg")
                } else {
                    egui::include_image!("../assets/icons/branch-checked.svg")
                };
                let (_, icon_rect) = ui.spacing().icon_rectangles(response.rect);
                egui::Image::new(icon)
                    .tint(ui.style().interact(&response).fg_stroke.color)
                    .paint_at(ui, icon_rect);
            }
            response
        })
        .inner
    }
}

pub(crate) fn load_save_icon(ctx: &egui::Context) -> egui::TextureHandle {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icons/save.png"))
        .expect("embedded save icon must be a valid PNG");
    ctx.load_texture(
        "save-icon",
        egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        ),
        egui::TextureOptions::LINEAR,
    )
}

pub(crate) fn save_icon_button(
    ui: &mut egui::Ui,
    icon: &egui::TextureHandle,
    label: &str,
    color: Color32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    let widgets = ui.style().interact(&response);
    if response.hovered() || response.is_pointer_button_down_on() || response.has_focus() {
        painter.rect_filled(rect, widgets.corner_radius, widgets.weak_bg_fill);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            widgets.corner_radius,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    painter.image(
        icon.id(),
        Rect::from_center_size(rect.center(), Vec2::splat(15.0)),
        Rect::from_min_max(egui::Pos2::ZERO, pos2(1.0, 1.0)),
        color,
    );
    response
}

pub(crate) fn filter_field(
    value: &mut String,
    hint: impl Into<egui::WidgetText>,
) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(value)
        .hint_text(hint)
        .margin(Margin::symmetric(6, 3))
        .vertical_align(Align::Center)
        .min_size(Vec2::new(0.0, CONTROL_HEIGHT))
}

#[cfg(not(target_os = "macos"))]
fn toolbar_mark(ui: &mut egui::Ui) {
    let colors = theme::palette(ui.ctx());
    let (mark, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
    ui.painter().rect_filled(mark, 4.0, colors.selection);
    let point = mark.center();
    for (a, b) in [
        (point + Vec2::new(-4.0, -5.0), point + Vec2::new(-4.0, 5.0)),
        (point + Vec2::new(-4.0, 2.0), point + Vec2::new(4.0, -4.0)),
    ] {
        ui.painter()
            .line_segment([a, b], Stroke::new(1.5_f32, colors.accent));
        ui.painter().circle_filled(a, 1.7, colors.accent);
        ui.painter().circle_filled(b, 1.7, colors.accent);
    }
}

pub(crate) fn title_button(text: &str) -> egui::Button<'_> {
    compact_button(text).min_size(Vec2::new(TITLE_BUTTON_MIN_WIDTH, TITLE_BUTTON_HEIGHT))
}

#[cfg(not(target_os = "macos"))]
enum AppearanceAction {
    Theme(ThemeAction),
    #[cfg(windows)]
    OpenDirectory,
}

#[cfg(not(target_os = "macos"))]
fn appearance_menu(
    ui: &mut egui::Ui,
    themes: &[Theme],
    selection: ThemeSelection,
) -> egui::InnerResponse<Option<AppearanceAction>> {
    let menu = egui::menu::menu_custom_button(ui, title_button("外观"), |ui| {
        let colors = theme::palette(ui.ctx());
        ui.set_min_width(106.0);
        if ui
            .selectable_label(selection.is_selected(ThemeAction::FollowSystem), "跟随系统")
            .clicked()
        {
            ui.close_menu();
            return Some(AppearanceAction::Theme(ThemeAction::FollowSystem));
        }
        let system = ui.menu_button("跟随系统配色", |ui| {
            let mut selected = None;
            for (mode, label) in [
                (egui::Theme::Light, "亮色时使用"),
                (egui::Theme::Dark, "暗色时使用"),
            ] {
                let group = ui.menu_button(label, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            theme_choices(ui, themes, selection, mode, ThemeAction::SelectSystem)
                        })
                        .inner
                });
                if let Some(action) = group.inner.flatten() {
                    selected = Some(action);
                }
            }
            selected
        });
        ui.separator();
        let selected = egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                let mut selected = None;
                for (mode, label) in [(egui::Theme::Light, "亮色"), (egui::Theme::Dark, "暗色")]
                {
                    if mode == egui::Theme::Dark {
                        ui.separator();
                    }
                    ui.label(RichText::new(label).small().color(colors.muted));
                    if let Some(action) =
                        theme_choices(ui, themes, selection, mode, ThemeAction::SelectManual)
                    {
                        selected = Some(action);
                    }
                }
                selected
            })
            .inner;
        #[cfg(windows)]
        {
            ui.separator();
            if ui.button("自定义主题...").clicked() {
                ui.close_menu();
                return Some(AppearanceAction::OpenDirectory);
            }
        }
        system
            .inner
            .flatten()
            .or(selected)
            .map(AppearanceAction::Theme)
    });
    egui::InnerResponse::new(menu.inner.flatten(), menu.response)
}

#[cfg(not(target_os = "macos"))]
fn theme_choices(
    ui: &mut egui::Ui,
    themes: &[Theme],
    selection: ThemeSelection,
    mode: egui::Theme,
    action: fn(usize) -> ThemeAction,
) -> Option<ThemeAction> {
    let mut chosen = None;
    for (index, theme) in themes
        .iter()
        .enumerate()
        .filter(|(_, theme)| theme.mode == mode)
    {
        let action = action(index);
        if ui
            .selectable_label(selection.is_selected(action), &theme.name)
            .clicked()
        {
            chosen = Some(action);
            ui.close_menu();
        }
    }
    chosen
}

#[cfg(not(target_os = "macos"))]
fn window_buttons(ui: &mut egui::Ui, area: Rect, buttons: WindowButtons, focused: bool) -> Rect {
    let colors = theme::palette(ui.ctx());
    use egui::{ViewportCommand, WidgetInfo, WidgetType};

    let maximize_label = if buttons.maximized {
        "还原"
    } else {
        "最大化"
    };
    let items = [
        ("最小化", ViewportCommand::Minimized(true)),
        (
            maximize_label,
            ViewportCommand::Maximized(!buttons.maximized),
        ),
    ];
    let mut maximize_rect = Rect::NOTHING;
    for (index, (label, command)) in items.into_iter().enumerate() {
        let rect = Rect::from_min_size(
            pos2(area.left() + index as f32 * WINDOW_BUTTON_WIDTH, area.top()),
            Vec2::new(WINDOW_BUTTON_WIDTH, area.height()),
        );
        if index == 1 {
            maximize_rect = rect;
        }
        let response = ui.interact(
            rect,
            ui.id().with(("window-controls", index)),
            Sense::click(),
        );
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
        if response.clicked() {
            ui.ctx().send_viewport_cmd(command);
        }
        let pressed =
            response.is_pointer_button_down_on() || (index == 1 && buttons.maximize_pressed);
        let hovered = response.hovered() || (index == 1 && buttons.maximize_hovered);
        let painter = ui.painter();
        if hovered || pressed {
            let fill = if pressed {
                colors.selection
            } else {
                colors.hover
            };
            painter.rect_filled(rect, 0.0, fill);
        }
        paint_caption_focus(ui, &response);
        let ink = if focused || hovered {
            colors.text
        } else {
            colors.muted
        };
        let stroke = Stroke::new(1.0_f32, ink);
        let center = rect.center();
        let glyph = Rect::from_center_size(center, Vec2::splat(10.0));
        match index {
            0 => {
                painter.hline(glyph.x_range(), center.y, stroke);
            }
            1 if buttons.maximized => {
                let front = Rect::from_center_size(center + Vec2::new(-1.0, 1.0), Vec2::splat(8.0));
                let back = front.translate(Vec2::new(2.0, -2.0));
                painter.add(egui::Shape::line(
                    vec![
                        pos2(back.left(), front.top()),
                        back.left_top(),
                        back.right_top(),
                        back.right_bottom(),
                        pos2(front.right(), back.bottom()),
                    ],
                    stroke,
                ));
                painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Inside);
            }
            _ => {
                painter.rect_stroke(glyph, 0.0, stroke, egui::StrokeKind::Inside);
            }
        }
        if index != 1 {
            response.on_hover_text(label);
        }
    }
    let close_rect = Rect::from_min_max(
        pos2(area.right() - WINDOW_BUTTON_WIDTH, area.top()),
        area.max,
    );
    if window_close_button(ui, close_rect, focused, egui::CornerRadius::ZERO).clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
    }
    maximize_rect
}

pub(crate) fn window_close_button(
    ui: &mut egui::Ui,
    rect: Rect,
    focused: bool,
    rounding: egui::CornerRadius,
) -> egui::Response {
    let colors = theme::palette(ui.ctx());
    let response = ui.interact(rect, ui.id().with("window-close"), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "关闭")
    });
    let pressed = response.is_pointer_button_down_on();
    let hovered = response.hovered();
    let painter = ui.painter();
    let ink = if pressed || hovered {
        let fill = if pressed {
            colors.close_pressed
        } else {
            colors.close_hover
        };
        painter.rect_filled(rect, rounding, fill);
        colors.close_foreground
    } else if focused {
        colors.text
    } else {
        colors.muted
    };
    paint_caption_focus(ui, &response);
    let glyph = Rect::from_center_size(rect.center(), Vec2::splat(10.0));
    let stroke = Stroke::new(1.0_f32, ink);
    painter.line_segment([glyph.left_top(), glyph.right_bottom()], stroke);
    painter.line_segment([glyph.left_bottom(), glyph.right_top()], stroke);
    response.on_hover_text("关闭")
}

fn paint_caption_focus(ui: &egui::Ui, response: &egui::Response) {
    if response.has_focus() {
        let colors = theme::palette(ui.ctx());
        ui.painter().rect_stroke(
            response.rect.shrink(2.0),
            2.0,
            Stroke::new(1.0_f32, colors.accent),
            egui::StrokeKind::Inside,
        );
    }
}

fn panel(fill: Color32, horizontal: i8, vertical: i8) -> Frame {
    Frame::new()
        .fill(fill)
        .inner_margin(Margin::symmetric(horizontal, vertical))
}

const VIEW_MENU_RIGHT_INSET: f32 = 2.0;

// Only the title row gives up space to the corner button. The body keeps the full pane width.
pub(crate) fn view_header<R>(ui: &mut egui::Ui, controls: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let mut bounds = ui.available_rect_before_wrap();
    bounds.max.x = (bounds.right().min(ui.clip_rect().right())
        - CONTROL_HEIGHT
        - VIEW_MENU_RIGHT_INSET
        - ui.spacing().item_spacing.x)
        .max(bounds.left());
    let mut header = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("view-header")
            .max_rect(bounds),
    );
    header.set_clip_rect(ui.clip_rect().intersect(bounds));
    let result = header.horizontal_wrapped(controls).inner;
    let mut rect = header.min_rect();
    rect.max.y = rect.bottom().max(rect.top() + CONTROL_HEIGHT);
    ui.advance_cursor_after_rect(rect);
    result
}

fn paint_header_button(ui: &egui::Ui, response: &egui::Response, rect: Rect) {
    let visuals = ui.style().interact(response);
    let stroke = if response.has_focus() {
        ui.visuals().selection.stroke
    } else {
        visuals.bg_stroke
    };
    ui.painter().rect(
        rect,
        visuals.corner_radius,
        visuals.weak_bg_fill,
        stroke,
        egui::StrokeKind::Inside,
    );
}

pub(crate) fn header_add_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(CONTROL_HEIGHT), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "＋"));
    paint_header_button(ui, &response, rect);
    let stroke = Stroke::new(1.0_f32, ui.style().interact(&response).text_color());
    let center = rect.center();
    ui.painter()
        .hline(center.x - 4.0..=center.x + 4.0, center.y, stroke);
    ui.painter()
        .vline(center.x, center.y - 4.0..=center.y + 4.0, stroke);
    response
}

pub(crate) fn view_menu(ui: &egui::Ui, items: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let bounds = ui
        .available_rect_before_wrap()
        .intersect(ui.clip_rect())
        .shrink2(Vec2::new(VIEW_MENU_RIGHT_INSET, 0.0));
    let side = CONTROL_HEIGHT
        .min(bounds.width())
        .min(bounds.height())
        .max(0.0);
    let rect = Rect::from_min_size(bounds.right_top() - Vec2::new(side, 0.0), Vec2::splat(side));
    let response = ui.interact(rect, ui.id().with("view-menu"), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "显示选项")
    });
    paint_header_button(ui, &response, rect);
    let icon_size = Vec2::splat(16.0_f32.min(side));
    egui::Image::new(egui::include_image!("../assets/icons/view-menu.svg"))
        .tint(theme::palette(ui.ctx()).text)
        .paint_at(ui, Rect::from_center_size(rect.center(), icon_size));
    let id = response.id.with("popup");
    let mut menu = egui::menu::BarState::load(ui.ctx(), id);
    menu.bar_menu(&response, items);
    menu.store(ui.ctx(), id);
    response.on_hover_text("显示选项")
}

pub(crate) fn heading(
    ui: &mut egui::Ui,
    pane: crate::layout::Pane,
    name: &str,
    count: Option<usize>,
) -> egui::Response {
    let colors = theme::palette(ui.ctx());
    let size = if pane == crate::layout::Pane::Diff {
        17.0
    } else {
        15.0
    };
    let title = RichText::new(name).size(size).strong().color(colors.text);
    let handle = ui
        .add(egui::Label::new(title).selectable(false).sense(
            if pane == crate::layout::Pane::Output {
                Sense::click_and_drag()
            } else {
                Sense::drag()
            },
        ))
        .on_hover_text(if pane == crate::layout::Pane::Output {
            "拖动以移动窗格，双击以收起"
        } else {
            "拖动标题以移动窗格"
        });
    handle.dnd_set_drag_payload(pane);
    if let Some(count) = count {
        ui.label(
            RichText::new(count.to_string())
                .color(colors.subtle)
                .small(),
        );
    }
    handle
}

fn status_strip(
    ui: &mut egui::Ui,
    message: &str,
    color: Color32,
    is_error: bool,
    latest: Option<crate::command_history::OutputMessage>,
) -> bool {
    let colors = theme::palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), ui.spacing().interact_size.y + 6.0),
        Sense::click(),
    );
    let rect = rect.shrink2(egui::vec2(13.0, 0.0));
    let painter = ui.painter();
    painter.circle_filled(pos2(rect.left() + 2.0, rect.center().y), 2.0, color);
    let x = rect.left() + 10.0;
    let width = (rect.right() - x).max(0.0);
    let status_width = if latest.is_some() {
        width * 0.45
    } else {
        width
    };
    let font = egui::TextStyle::Small.resolve(ui.style());
    let status_color = if is_error {
        colors.removed.foreground
    } else {
        colors.muted
    };
    let status = fit_line(
        painter,
        message.lines().next().unwrap_or_default().to_owned(),
        font.clone(),
        status_color,
        status_width,
    );
    let next_x = x + status.size().x + 14.0;
    painter.galley(
        pos2(x, rect.center().y - status.size().y / 2.0),
        status,
        status_color,
    );
    if let Some(output) = &latest {
        let color = if output.failed {
            colors.removed.foreground
        } else {
            colors.subtle
        };
        let text = fit_line(
            painter,
            output.text.to_string(),
            font,
            color,
            rect.right() - next_x,
        );
        painter.galley(
            pos2(next_x, rect.center().y - text.size().y / 2.0),
            text,
            color,
        );
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "输出窗格"));
    let toggle = response.double_clicked();
    response.on_hover_ui(|ui| {
        ui.label(message);
        if let Some(output) = latest {
            ui.label(output.text.as_ref());
        }
        ui.weak("双击以显示或收起输出窗格");
    });
    toggle
}

impl eframe::App for Desk {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.is_capturing() {
            input.events.push(egui::Event::PointerGone);
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.events(ctx);
        if let Some(plan) = self
            .updater
            .poll(self.settings.skipped_update_version.as_deref())
        {
            self.save();
            if self.updater.launch(plan) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
        }
        #[cfg(target_os = "macos")]
        self.process_native_menu(ctx);
        self.sync_theme(ctx);
        let colors = theme::palette(ctx);
        self.position_capture(ctx);
        self.background_status(ctx);
        self.prefetch(ctx);
        if self.dialog.is_none()
            && !self.updater.visible()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F5))
        {
            self.refresh(ctx);
        }
        #[cfg(target_os = "macos")]
        let title_border: Option<Rect> = None;
        #[cfg(not(target_os = "macos"))]
        let (title_border, next_theme) = {
            #[cfg(windows)]
            let caption = self.window_chrome.as_ref().map(|chrome| chrome.buttons());
            #[cfg(not(windows))]
            let caption: Option<WindowButtons> = None;
            let title_height = if caption.is_some() {
                TITLE_HEIGHT
            } else {
                TOOLBAR_HEIGHT
            };
            let title = egui::TopBottomPanel::top("workbench")
                .exact_height(title_height)
                .show_separator_line(false)
                .frame(Frame::new())
                .show(ctx, |ui| self.title_bar(ui, title_height, caption));
            let (title_regions, next_theme) = title.inner;
            #[cfg(windows)]
            if let Some(chrome) = &self.window_chrome {
                chrome.set_toolbar_regions(title_regions, ctx.pixels_per_point());
            }
            #[cfg(not(windows))]
            let _ = title_regions;
            (Some(title.response.rect), next_theme)
        };
        let status = egui::TopBottomPanel::bottom("status")
            .show_separator_line(false)
            .frame(panel(colors.chrome, 0, 0))
            .show(ctx, |ui| self.status_line(ui));

        if self.state().is_some_and(|state| state.recovery.is_some()) {
            egui::TopBottomPanel::top("git-recovery")
                .frame(panel(colors.chrome, 13, 5))
                .show(ctx, |ui| self.recovery_bar(ui, ctx));
        }
        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| self.workspace(ui));
        let painter = ctx.layer_painter(egui::LayerId::background());
        let pixel = 1.0 / ctx.pixels_per_point();
        let borders = title_border
            .map(|rect| (rect, rect.bottom() - pixel))
            .into_iter()
            .chain([(status.response.rect, status.response.rect.top())]);
        for (rect, y) in borders {
            painter.rect_filled(
                Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), pixel)),
                0.0,
                colors.border,
            );
        }
        self.dialogs(ctx);
        self.update_dialog(ctx);
        self.path_log_window(ctx);
        self.blame_window(ctx);
        self.report_frame(ctx);
        self.request_operation_followups(ctx);
        #[cfg(target_os = "macos")]
        if let Some(menu) = &self.native_menu {
            menu.sync(self);
        }
        #[cfg(not(target_os = "macos"))]
        match next_theme {
            Some(AppearanceAction::Theme(action)) => {
                self.change_theme(ctx, action);
            }
            #[cfg(windows)]
            Some(AppearanceAction::OpenDirectory) => {
                if let Err(error) = theme::open_directory(&crate::settings::themes_path()) {
                    self.tell(format!("无法打开自定义主题目录：{error}"), true);
                }
            }
            None => {}
        }
    }
}

impl Desk {
    #[cfg(not(target_os = "macos"))]
    fn title_bar(
        &mut self,
        ui: &mut egui::Ui,
        height: f32,
        caption: Option<WindowButtons>,
    ) -> (ToolbarRegions, Option<AppearanceAction>) {
        let colors = theme::palette(ui.ctx());
        let spacing = ui.spacing_mut();
        spacing.interact_size.y = TITLE_BUTTON_HEIGHT;
        spacing.button_padding.y = 2.0;
        let (row, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        ui.painter().rect_filled(row, 0.0, colors.chrome);

        let start = row.left() + 14.0;
        let caption_x = row.right()
            - if caption.is_some() {
                WINDOW_BUTTON_WIDTH * 3.0
            } else {
                0.0
            };
        let end = caption_x - if caption.is_some() { 8.0 } else { 14.0 };
        let control_half_height = TITLE_BUTTON_HEIGHT / 2.0;
        let center_y = row.center().y;
        let content = Rect::from_min_max(
            pos2(start, center_y - control_half_height),
            pos2(end, center_y + control_half_height),
        );
        let mut mark = ui.new_child(
            UiBuilder::new()
                .id_salt("title-mark")
                .max_rect(content)
                .layout(Layout::left_to_right(Align::Center)),
        );
        toolbar_mark(&mut mark);

        let mut tools = ui.new_child(
            UiBuilder::new()
                .id_salt("title-tools")
                .max_rect(content)
                .layout(Layout::right_to_left(Align::Center)),
        );
        let diff_tools = tools.add(title_button("Diff 工具"));
        if diff_tools.clicked() {
            self.tools_open = true;
        }
        let check_update = tools.add_enabled(
            self.dialog.is_none() && !self.updater.visible(),
            title_button("检查更新"),
        );
        if check_update.clicked() {
            self.updater.check(ui.ctx(), true);
        }
        let appearance = appearance_menu(&mut tools, &self.themes, self.theme_selection);
        let layout = self.layout_menu(&mut tools);
        let tools_bounds = diff_tools
            .rect
            .union(check_update.rect)
            .union(appearance.response.rect)
            .union(layout.rect);
        let caption_area = Rect::from_min_max(pos2(caption_x, row.top()), row.max);
        let maximize =
            caption.map(|buttons| window_buttons(ui, caption_area, buttons, self.focused));
        let mark_bounds = mark.min_rect();
        let regions = ToolbarRegions {
            drag: Rect::from_min_max(
                pos2(mark_bounds.right() + 8.0, row.top()),
                pos2(tools_bounds.left() - 8.0, row.bottom() - 1.0),
            ),
            controls: [mark_bounds, tools_bounds, caption_area],
            maximize,
        };
        (regions, appearance.inner)
    }

    pub(crate) fn repository_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let active = self.active.clone();
        let can_run = active
            .as_ref()
            .is_some_and(|root| !self.operations.contains(root))
            && self.state().is_some_and(|state| state.history.is_some());
        let operations = [
            ("获取", Operation::Fetch),
            ("拉取", Operation::Pull { autostash: true }),
            ("原始获取", Operation::Pull { autostash: false }),
            ("推送", Operation::Push),
        ];
        let refresh_label = "刷新";
        let gap = ui.spacing().item_spacing.x;
        let padding = ui.spacing().button_padding.x;
        let width = ui.fonts(|fonts| {
            operations
                .iter()
                .map(|(label, _)| *label)
                .chain([refresh_label])
                .map(|label| {
                    let text = fonts.layout_no_wrap(
                        label.into(),
                        FontId::proportional(DETAIL_SIZE),
                        Color32::PLACEHOLDER,
                    );
                    (text.size().x + 2.0 * padding).max(TITLE_BUTTON_MIN_WIDTH)
                })
                .sum::<f32>()
        }) + operations.len() as f32 * gap;
        ui.add_space((ui.available_size_before_wrap().x - width).max(0.0));

        let mut action = None;
        ui.allocate_ui_with_layout(
            Vec2::new(width, TITLE_BUTTON_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                let spacing = ui.spacing_mut();
                spacing.interact_size.y = TITLE_BUTTON_HEIGHT;
                spacing.button_padding.y = 2.0;
                for (title, operation) in operations {
                    let enabled = can_run
                        && (!operation.requires_idle_worktree()
                            || self
                                .state()
                                .is_some_and(|state| state.normal_writes_available()));
                    if ui.add_enabled(enabled, title_button(title)).clicked() {
                        action = Some((title, operation));
                    }
                }
                if ui
                    .add(title_button(refresh_label))
                    .on_hover_text("刷新当前仓库（F5）")
                    .clicked()
                {
                    self.refresh(ctx);
                }
            },
        );
        if let (Some(root), Some((title, operation))) = (active, action) {
            match operation {
                Operation::Fetch => self.operate(ctx, root, operation),
                Operation::Pull { autostash } => {
                    self.dialog = Some(Dialog::Operation {
                        root,
                        operation,
                        title,
                        question: if autostash {
                            "执行 git pull --rebase --autostash，变基本地提交？Git 会在需要时临时保存本地修改，并在拉取后尝试恢复。"
                        } else {
                            "按当前分支的配置执行 git pull？"
                        }.into(),
                    })
                }
                Operation::Push => self.choose_tracking_branch(ctx, root, None),
                _ => {}
            }
        }
    }

    fn status_line(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui.ctx());
        let busy = self
            .state()
            .is_some_and(|state| state.history_busy || state.status_busy)
            || self.details_busy
            || self.diff.as_ref().is_some_and(|diff| diff.busy())
            || !self.operations.is_empty();
        let color = if self.status_is_error {
            colors.removed.foreground
        } else if busy {
            colors.warning
        } else {
            colors.accent
        };
        let message = if self.status_message.is_empty() {
            if busy {
                "读取 Git 数据…"
            } else {
                "就绪"
            }
        } else {
            &self.status_message
        };
        let toggle = status_strip(
            ui,
            message,
            color,
            self.status_is_error,
            crate::command_history::latest_output(),
        );
        if toggle {
            self.toggle_output();
        }
    }

    pub(crate) fn repository_menu_options(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if ui
            .add(Checkbox::new(
                &mut self.settings.prefetch_history,
                "后台预读其他仓库的提交图",
            ))
            .on_hover_text("当前仓库优先。其他已登记仓库逐个预读日志，子模块在打开时加载。")
            .changed()
        {
            self.save();
        }
        ui.separator();
        if ui.button("添加当前仓库的 worktree").clicked() {
            self.discover_worktrees(ctx);
            ui.close_menu();
        }
    }

    pub(crate) fn repositories_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let colors = theme::palette(ctx);
        const REPO_ROW_HEIGHT: f32 = 23.0;
        const ACTIVE_REPO_ROW_HEIGHT: f32 = 35.0;
        const REPO_ROW_GAP: f32 = 2.0;
        const REPO_GROUP_GAP: f32 = 6.0;
        const REPO_INSET: f32 = 8.0;
        const REPO_INDENT: f32 = 14.0;
        const REPO_ICON_SIZE: f32 = 16.0;
        const REPO_ICON_GAP: f32 = 6.0;
        const MAX_REPO_DEPTH: usize = 4;
        let mut select = None;
        let mut forget = None;
        let repositories = self.repository_rows();
        let row_height = |active| {
            if active {
                ACTIVE_REPO_ROW_HEIGHT
            } else {
                REPO_ROW_HEIGHT
            }
        };
        let group_spacing = |index, depth| {
            if index > 0 && depth == 0 {
                REPO_GROUP_GAP - REPO_ROW_GAP
            } else {
                0.0
            }
        };
        view_header(ui, |ui| {
            heading(
                ui,
                crate::layout::Pane::Repositories,
                "仓库",
                Some(repositories.len()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let add = ui
                    .add(header_add_button)
                    .on_hover_text("添加 Git 仓库；右键查看仓库选项");
                if add.clicked() {
                    self.choose_repository(ctx);
                }
                add.context_menu(|ui| self.repository_menu_options(ui, ctx));
            });
        });
        let query = crate::shortcuts::filter(ui, crate::layout::Pane::Repositories, "筛选仓库…");
        let splitter_id = ui.id().with("repository-splitter");
        let reveal_id = splitter_id.with("reveal-repository");
        let reveal = ui.data_mut(|data| data.remove_temp::<PathBuf>(reveal_id));
        egui::ScrollArea::vertical()
            .id_salt("repositories")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = REPO_ROW_GAP;
                let guide_stroke = Stroke::new(1.0_f32, colors.tree_guide);
                let mut guide_starts = [0.0; MAX_REPO_DEPTH];
                if repositories.is_empty() {
                    ui.add_space(7.0);
                    if small_button(ui, "选择仓库文件夹…").clicked() {
                        self.choose_repository(ctx);
                    }
                }
                for (index, row) in repositories.iter().enumerate() {
                    if !query.is_empty()
                        && !row.path.to_string_lossy().to_lowercase().contains(&query)
                    {
                        continue;
                    }
                    ui.add_space(group_spacing(index, row.depth));
                    let path = &row.path;
                    let available = row.submodule != Some(false);
                    let indent = row.depth.min(MAX_REPO_DEPTH) as f32 * REPO_INDENT;
                    let active = self.active.as_ref() == Some(path);
                    let name = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("仓库");
                    let detail = if available {
                        self.repos
                            .get(path)
                            .and_then(|repo| repo.history_info())
                            .map(|history| history.branch.as_str())
                            .unwrap_or(if active {
                                "分支未读取"
                            } else if row.submodule.is_some() {
                                "子模块"
                            } else {
                                "工作树"
                            })
                    } else {
                        "子模块未检出"
                    };
                    let (_, rect) =
                        ui.allocate_space(Vec2::new(ui.available_width(), row_height(active)));
                    let response = ui.interact(rect, ui.id().with(path), Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, available, name)
                    });
                    if reveal.as_ref() == Some(path) || response.gained_focus() {
                        response.scroll_to_me(None);
                    }
                    if active || response.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            4.0,
                            if active {
                                colors.selection
                            } else {
                                colors.hover
                            },
                        );
                    }
                    if active {
                        let y = (rect.top() + 4.0)..=(rect.bottom() - 4.0);
                        ui.painter().vline(
                            rect.left() + 1.0,
                            y,
                            Stroke::new(2.0_f32, colors.accent),
                        );
                    }
                    if response.has_focus() {
                        ui.painter().rect_stroke(
                            rect.shrink(0.5),
                            4.0,
                            Stroke::new(1.0_f32, colors.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let icon_left = rect.left() + REPO_INSET + indent;
                    let name_y = rect.top() + REPO_ROW_HEIGHT / 2.0;
                    if (1..=MAX_REPO_DEPTH).contains(&row.depth) {
                        let start = &mut guide_starts[row.depth - 1];
                        let x = icon_left - REPO_INDENT + 4.0;
                        ui.painter().vline(x, *start..=name_y, guide_stroke);
                        ui.painter()
                            .hline(x..=(icon_left - 2.0), name_y, guide_stroke);
                        // The next sibling continues from this elbow across any descendants.
                        *start = name_y;
                    }
                    if row.depth < MAX_REPO_DEPTH {
                        guide_starts[row.depth] = rect.bottom() - 2.0;
                    }
                    let icon_rect = Rect::from_min_size(
                        pos2(icon_left, name_y - REPO_ICON_SIZE / 2.0),
                        Vec2::splat(REPO_ICON_SIZE),
                    );
                    if ui.is_rect_visible(icon_rect) {
                        let icon_color = if active {
                            colors.accent
                        } else if available {
                            colors.subtle
                        } else {
                            colors.subtle.gamma_multiply(0.55)
                        };
                        egui::Image::new(egui::include_image!(
                            "../assets/icons/repository-cube.svg"
                        ))
                        .tint(icon_color)
                        .paint_at(ui, icon_rect);
                    }
                    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                    let text_left = icon_rect.right() + REPO_ICON_GAP;
                    let text_width = rect.right() - REPO_INSET - text_left;
                    let draw_text = |text: &str, size, y, color| {
                        let galley = fit_line(
                            &painter,
                            text.into(),
                            FontId::proportional(size),
                            color,
                            text_width,
                        );
                        painter.galley(pos2(text_left, y - galley.size().y / 2.0), galley, color);
                    };
                    let name_color = if available { colors.text } else { colors.muted };
                    draw_text(name, 13.0, name_y, name_color);
                    if active {
                        draw_text(detail, 11.0, name_y + 14.0, colors.muted);
                    }
                    if available && response.clicked() {
                        select = Some(path.clone());
                    }
                    response.context_menu(|ui| {
                        if ui.button("复制仓库路径").clicked() {
                            ui.ctx().copy_text(path.display().to_string());
                            ui.close_menu();
                        }
                        if self.settings.repositories.contains(path)
                            && ui.button("从 Refdesk 列表移除…").clicked()
                        {
                            forget = Some(path.clone());
                            ui.close_menu();
                        }
                    });
                    response.on_hover_ui(|ui| {
                        ui.label(name);
                        if available {
                            ui.label(detail);
                        } else {
                            ui.colored_label(colors.removed.foreground, detail);
                        }
                        ui.label(path.display().to_string());
                    });
                }
            });
        if let Some(path) = select {
            // The activity switch adds a second line on the next frame.
            ui.data_mut(|data| data.insert_temp(reveal_id, path.clone()));
            self.activate(ctx, path);
            ctx.request_repaint();
        }
        if let Some(path) = forget {
            self.dialog = Some(Dialog::Forget(path));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn view_menu_has_a_square_hit_target_inside_the_visible_pane() {
        let ctx = eframe::egui::Context::default();
        let _ =
            ctx.run(Default::default(), |ctx| {
                eframe::egui::CentralPanel::default().show(ctx, |ui| {
                    let mut clip = ui.clip_rect();
                    clip.max.x = ui.min_rect().left() + 150.0;
                    ui.set_clip_rect(clip);
                    ui.spacing_mut().button_padding = Vec2::new(12.0, 4.0);
                    let response = view_menu(ui, |_| {});
                    assert_eq!(response.rect.size(), Vec2::splat(CONTROL_HEIGHT));
                    assert_eq!(response.rect, response.interact_rect);
                    view_header(ui, |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let add = ui.add(header_add_button);
                            let all = small_button(ui, "全部");
                            assert_eq!(add.rect.size(), response.rect.size());
                            assert_eq!(add.rect, add.interact_rect);
                            assert_eq!(add.rect.y_range(), response.rect.y_range());
                            assert_eq!(all.rect.y_range(), response.rect.y_range());
                        });
                    });
                    assert!(clip.contains_rect(
                        response.rect.expand2(Vec2::new(VIEW_MENU_RIGHT_INSET, 0.0))
                    ));
                });
            });
    }
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput};

    #[test]
    fn status_strip_toggles_on_double_click_across_its_width() {
        let themes = theme::Theme::load(tempfile::tempdir().unwrap().path());
        for theme in themes {
            for x in [15.0, 240.0, 475.0] {
                let ctx = egui::Context::default();
                theme.apply(&ctx);
                let at = pos2(x, 20.0);
                let frame = |time, events| {
                    let mut toggled = false;
                    let _ = ctx.run(
                        RawInput {
                            time: Some(time),
                            events,
                            screen_rect: Some(Rect::from_min_size(
                                pos2(0.0, 0.0),
                                Vec2::new(500.0, 100.0),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                toggled = status_strip(ui, "就绪", Color32::WHITE, false, None);
                            });
                        },
                    );
                    toggled
                };
                let click = || {
                    vec![true, false]
                        .into_iter()
                        .map(|pressed| Event::PointerButton {
                            pos: at,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        })
                        .collect()
                };
                frame(0.0, vec![Event::PointerMoved(at)]);
                assert!(!frame(0.1, click()));
                assert!(frame(0.2, click()));
            }
        }
    }

    #[test]
    fn range_click_reads_shift_from_the_click_event() {
        let ctx = egui::Context::default();
        let frame = |events| {
            let mut result = (Rect::ZERO, None);
            let _ = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let response = ui.allocate_response(Vec2::new(100.0, ROW), Sense::click());
                        result = (
                            response.rect,
                            response.clicked().then(|| click_modifiers(&response)),
                        );
                    });
                },
            );
            result
        };
        let point = frame(Vec::new()).0.center();
        let button = |pressed| Event::PointerButton {
            pos: point,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::SHIFT,
        };
        assert_eq!(
            frame(vec![Event::PointerMoved(point), button(true)]).1,
            None
        );
        assert_eq!(frame(vec![button(false)]).1, Some(Modifiers::SHIFT));
    }
}

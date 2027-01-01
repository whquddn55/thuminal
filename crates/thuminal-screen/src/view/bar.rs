//! 창 위 막대와 가운데 안내. 그리기만 하고, 누른 것은 [`Action`] 으로 돌려준다.

use egui::{Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, vec2};
use thuminal_screen_core::{Monitor, Spot};
use thuminal_screen_core::wire::Can;
use thuminal_tailnet::Path;

use super::layout::{self, Rig, Size};
use super::prefs::{Prefs, Quality};
use crate::adapters;

/// 창 모드에서 막대 높이 (논리 픽셀)
pub const HEIGHT: f32 = 38.0;

pub(super) const BACK: Color32 = Color32::from_rgb(0x1b, 0x1d, 0x21);
const RAISED: Color32 = Color32::from_rgb(0x2a, 0x2d, 0x33);
pub(super) const LINE: Color32 = Color32::from_rgb(0x33, 0x36, 0x3d);
pub(super) const EDGE: Color32 = Color32::from_rgb(0x55, 0x5a, 0x64);
pub(super) const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe8, 0xeb);
pub(super) const DIM: Color32 = Color32::from_rgb(0x9a, 0xa0, 0xaa);
pub(super) const BLUE: Color32 = Color32::from_rgb(0x3b, 0x82, 0xf6);
pub(super) const GREEN: Color32 = Color32::from_rgb(0x34, 0xc7, 0x7b);
const AMBER: Color32 = Color32::from_rgb(0xe5, 0xa5, 0x3b);
pub(super) const RED: Color32 = Color32::from_rgb(0xf0, 0x6a, 0x6a);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Live,
    Retrying(String),
    Stopped(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Show(u32),
    OpenAll,
    Fullscreen,
    /// 이 창이 보는 모니터의 해상도를 내 모니터에 맞추거나 되돌린다
    Fit(bool),
    /// 가상 모니터를 더하고, 크기를 바꾸고, 지운다
    AddMonitor(Size),
    ResizeMonitor(u32, Size),
    RemoveMonitor(u32),
    /// 상대의 모니터를 이 자리로 옮긴다
    Arrange(Vec<Spot>),
    SecureAttention,
    CopyDiagnostics,
    /// 시스템 단축키를 잡을 권한을 달라고 한다 (macOS)
    AskKeys,
    Prefs(Prefs),
    Retry,
    Quit,
}

/// 한 번 그리는 데 필요한 것
pub struct Scene<'a> {
    pub name: &'a str,
    pub status: &'a Status,
    pub monitors: &'a [Monitor],
    /// 이 창이 보는 모니터
    pub monitor: Option<u32>,
    /// 다른 창에 이미 떠 있는 모니터
    pub elsewhere: &'a [u32],
    pub prefs: Prefs,
    pub fullscreen: bool,
    /// 창 높이 (논리 픽셀)
    pub height: f32,
    /// 전체 화면에서 막대를 내려 둔다
    pub bar: bool,
    /// 한쪽만 맥이다
    pub mixed: bool,
    pub can: Can,
    /// 해상도를 맞춰 둔 크기. 아니면 `None`
    pub fitted: Option<(u32, u32)>,
    /// 맞춘다면 이 크기로
    pub mine: (u32, u32),
    /// 가상 모니터를 더하면 이 크기로
    pub spare: Size,
    /// 가상 모니터마다, 그것을 보는 내 모니터의 크기
    pub sizes: &'a [(u32, Size)],
    /// 모니터를 바꿔 달라고 하고 기다리는 중이다
    pub rigging: bool,
    pub path: &'a Path,
    /// `2560×1440 · 60fps · 12.3Mbps · H.264`
    pub stats: &'a str,
    /// 잠깐 보이는 알림
    pub toast: Option<&'a str>,
    /// 지연과, 그것이 화면을 잰 것인지(아니면 멈춘 화면이라 오가는 시간만 잰 것인지)
    pub latency: Option<(u32, bool)>,
    /// 상대가 한동안 답이 없다. 곧 돌아올 수도 있어 화면은 그대로 둔다
    pub quiet: bool,
    /// 연결됐지만 볼 모니터가 없는 까닭과, 기다리면 오는지 (그 컴퓨터의 허용을 기다린다)
    pub no_monitors: Option<(&'a str, bool)>,
    /// 이 모니터만 안 나오는 까닭
    pub message: Option<&'a str>,
    pub has_picture: bool,
}

/// 그린 결과: 막대가 차지한 자리와 누른 것
pub struct Drawn {
    pub bar: Option<Rect>,
    pub actions: Vec<Action>,
}

pub fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(6.0, 6.0);
        s.spacing.button_padding = vec2(9.0, 4.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.scroll = egui::style::ScrollStyle::thin();
        s.interaction.selectable_labels = false;
        for font in s.text_styles.values_mut() {
            font.size = 13.0;
        }
        let v = &mut s.visuals;
        v.panel_fill = BACK;
        v.window_fill = BACK;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.selection.bg_fill = BLUE;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        let w = &mut v.widgets;
        for (state, fill) in [(&mut w.inactive, Color32::TRANSPARENT), (&mut w.hovered, RAISED), (&mut w.active, LINE), (&mut w.open, RAISED)] {
            state.bg_fill = if fill == Color32::TRANSPARENT { RAISED } else { fill };
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.fg_stroke = Stroke::new(1.0, TEXT);
            state.corner_radius = CornerRadius::same(6);
            state.expansion = 0.0;
        }
        w.inactive.bg_stroke = Stroke::NONE;
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    });
}

pub fn draw(ui: &mut Ui, s: &Scene<'_>) -> Drawn {
    let mut actions = Vec::new();
    let screen = ui.max_rect();
    center(ui, screen, s, &mut actions);
    if let Some(text) = s.toast {
        toast(ui, text);
    }
    let bar = if s.fullscreen {
        s.bar.then(|| {
            let area = egui::Area::new(egui::Id::unique("bar")).anchor(Align2::CENTER_TOP, vec2(0.0, 0.0)).order(egui::Order::Middle);
            let corners = CornerRadius { nw: 0, ne: 0, sw: 10, se: 10 };
            let frame = Frame::new().fill(BACK).stroke(Stroke::new(1.0, LINE)).corner_radius(corners).inner_margin(Margin::symmetric(12, 6));
            area.show(ui.ctx(), |ui| {
                frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        left(ui, s, &mut actions);
                        ui.add_space(16.0);
                        right(ui, s, &mut actions);
                    })
                })
            })
            .response
            .rect
        })
    } else {
        let rect = Rect::from_min_size(screen.min, vec2(screen.width(), HEIGHT));
        ui.painter().rect_filled(rect, 0.0, BACK);
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, LINE));
        let inner = rect.shrink2(vec2(12.0, 0.0));
        // 오른쪽 단추 자리를 먼저 잡고, 남는 자리에 이름을 자른다
        let used = ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::right_to_left(Align::Center)), |ui| right(ui, s, &mut actions));
        let room = Rect::from_min_max(inner.min, Pos2::new(used.response.rect.left() - 12.0, inner.max.y));
        ui.scope_builder(UiBuilder::new().max_rect(room).layout(Layout::left_to_right(Align::Center)), |ui| left(ui, s, &mut actions));
        Some(rect)
    };
    Drawn { bar, actions }
}

/// 상태 점 · 이름 · 모니터 고르기
fn left(ui: &mut Ui, s: &Scene<'_>, actions: &mut Vec<Action>) {
    let (dot, hint) = match s.status {
        Status::Live if s.quiet => (AMBER, "그 컴퓨터가 응답하지 않아요"),
        Status::Live => (GREEN, "연결됨"),
        Status::Connecting | Status::Retrying(_) => (AMBER, "연결 중"),
        Status::Stopped(_) => (RED, "연결 끊김"),
    };
    let (spot, r) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    ui.painter().circle_filled(spot.center(), 4.0, dot);
    r.on_hover_text(hint);
    let several = s.monitors.len() > 1;
    let rig = s.can.monitors && *s.status == Status::Live && !s.monitors.is_empty();
    // 이름이 길어도 모니터 단추는 남긴다
    let keep = if several { 60.0 + 30.0 * s.monitors.len() as f32 + 80.0 } else { 0.0 } + if rig { 100.0 } else { 0.0 };
    ui.scope(|ui| {
        ui.set_max_width((ui.available_width() - keep).max(40.0));
        ui.add(egui::Label::new(RichText::new(s.name).strong()).truncate());
    });
    if several {
        monitors(ui, s, actions);
    }
    if rig {
        layout::button(ui, &Rig { monitors: s.monitors, here: s.monitor, spare: s.spare, mine: s.sizes, busy: s.rigging }, actions);
    }
}

/// 모니터 고르기
fn monitors(ui: &mut Ui, s: &Scene<'_>, actions: &mut Vec<Action>) {
    ui.add_space(8.0);
    ui.label(RichText::new("모니터").color(DIM));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (i, m) in s.monitors.iter().enumerate() {
            let here = s.monitor == Some(m.id);
            let away = s.elsewhere.contains(&m.id);
            let mut hint = format!("{} · {}×{}", m.name, m.width, m.height);
            if m.primary {
                hint += " · 주 모니터";
            }
            if m.extra {
                hint += " · 가상 모니터";
            }
            if away {
                hint += "\n다른 창에 열려 있어요. 누르면 그 창으로 가요";
            }
            let r = ui.selectable_label(here, RichText::new(format!("{}", i + 1)).color(if here { Color32::WHITE } else { TEXT }));
            if away {
                ui.painter().circle_filled(r.rect.center_bottom() - vec2(0.0, 3.0), 1.5, BLUE);
            }
            if r.on_hover_text(hint).clicked() && !here {
                actions.push(Action::Show(m.id));
            }
        }
    });
    let missing = s.monitors.len() - s.elsewhere.len() - usize::from(s.monitor.is_some());
    if missing > 0 && ui.button("모두 열기").on_hover_text("모니터마다 창을 하나씩 열어요").clicked() {
        actions.push(Action::OpenAll);
    }
}

/// 막대 오른쪽에 놓는 것 하나
type Part<'a> = &'a mut dyn FnMut(&mut Ui, &mut Vec<Action>);

/// 중계 · 지연 · 소리 · 설정 · 전체 화면 · 끊기. 오른쪽부터 놓는다 (전체 화면 막대에서는 왼쪽부터라 차례가 뒤집힌다)
fn right(ui: &mut Ui, s: &Scene<'_>, actions: &mut Vec<Action>) {
    let mut parts: [Part<'_>; 6] = [
        &mut |ui, actions| {
            let r = ui.button(RichText::new("연결 끊기").color(RED));
            let extras = s.monitors.iter().filter(|m| m.extra).count();
            let r = if extras > 0 { r.on_hover_text(format!("더한 가상 모니터 {extras}개는 그 컴퓨터에 남아요")) } else { r };
            if r.clicked() {
                actions.push(Action::Quit);
            }
        },
        &mut |ui, actions| {
            let label = if s.fullscreen { "창으로" } else { "전체 화면" };
            let keys = if cfg!(target_os = "macos") { "⌃⌥⇧F" } else { "Ctrl+Alt+Shift+F" };
            if ui.button(label).on_hover_text(keys).clicked() {
                actions.push(Action::Fullscreen);
            }
        },
        &mut |ui, actions| {
            let room = (s.height - HEIGHT - 24.0).max(120.0);
            ui.menu_button("설정", |ui| {
                // 창이 낮으면 넘치는 것은 굴려서 본다. 메뉴는 처음에 400 까지만 커진다
                ui.set_max_height(room);
                egui::ScrollArea::vertical().max_height(room).show(ui, |ui| settings(ui, s, actions));
            });
        },
        &mut |ui, actions| {
            if s.can.audio {
                let on = s.prefs.sound;
                let r = speaker(ui, on).on_hover_text(if on { "소리 끄기" } else { "소리 켜기" });
                if r.clicked() {
                    actions.push(Action::Prefs(Prefs { sound: !on, ..s.prefs }));
                }
            }
        },
        &mut |ui, _| {
            if s.quiet {
                ui.label(RichText::new("응답 없음").color(AMBER)).on_hover_text("돌아오면 이어서 보여요. 돌아오지 않으면 다시 연결해요");
            } else if let (Status::Live, Some((ms, picture))) = (s.status, s.latency) {
                let color = if ms > 120 { AMBER } else { DIM };
                ui.label(RichText::new(format!("{ms}ms")).color(color)).on_hover_text(if picture { "그 컴퓨터 화면이 여기 보이기까지 걸린 시간" } else { "그 컴퓨터까지 갔다 오는 시간" });
            }
        },
        &mut |ui, _| {
            if let (Status::Live, Path::Relay(region)) = (s.status, s.path) {
                let place = region_name(region).map_or(String::new(), |r| format!("({r})"));
                let hint = format!("두 컴퓨터가 직접 닿지 못해 Tailscale 중계 서버{place}를 거치고 있어요. 느리거나 흐릴 수 있어요");
                ui.label(RichText::new("중계").color(AMBER)).on_hover_text(hint);
            }
        },
    ];
    if s.fullscreen {
        parts.reverse();
    }
    for p in parts {
        p(ui, actions);
    }
}

fn settings(ui: &mut Ui, s: &Scene<'_>, actions: &mut Vec<Action>) {
    ui.set_min_width(230.0);
    // 고르지 않은 칸과 단추가 바탕에 묻히지 않게 테두리를 둔다
    ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, EDGE);
    ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0, DIM);
    let mut prefs = s.prefs;
    ui.label(RichText::new("화질").color(DIM));
    for q in [Quality::Auto, Quality::Medium, Quality::Low] {
        ui.radio_value(&mut prefs.quality, q, q.label());
    }
    // 가상 모니터의 크기는 모니터 배치에서 고른다
    let real = s.monitors.iter().any(|m| Some(m.id) == s.monitor && !m.extra);
    if s.can.fit && real {
        ui.separator();
        ui.label(RichText::new("해상도").color(DIM));
        let mut on = s.fitted.is_some();
        let (w, h) = s.fitted.unwrap_or(s.mine);
        let r = ui.checkbox(&mut on, format!("내 모니터에 맞추기 ({w}×{h})"));
        if r.on_hover_text("그 컴퓨터의 해상도를 잠시 바꿔요. 연결을 끊으면 되돌아가요").changed() {
            actions.push(Action::Fit(on));
        }
    }
    ui.separator();
    ui.label(RichText::new("키보드").color(DIM));
    let mac = cfg!(target_os = "macos");
    ui.checkbox(&mut prefs.system_keys, if mac { "⌘Tab 같은 단축키도 보내기" } else { "Alt+Tab 같은 단축키도 보내기" });
    if prefs.system_keys && !adapters::may_grab_keys(false) {
        ui.label(RichText::new("이 맥의 손쉬운 사용 권한이 필요해요").color(DIM));
        if ui.button("권한 켜기").on_hover_text("시스템 설정 > 개인정보 보호 및 보안 > 손쉬운 사용에서 thuminal 원격 제어를 켜 주세요").clicked() {
            actions.push(Action::AskKeys);
        }
    }
    if s.mixed {
        ui.checkbox(&mut prefs.swap, "Ctrl과 ⌘ 바꾸기");
    }
    if s.can.secure_attention && ui.button("Ctrl+Alt+Del 보내기").clicked() {
        actions.push(Action::SecureAttention);
    }
    if *s.status == Status::Live {
        ui.separator();
        ui.label(RichText::new("연결").color(DIM));
        ui.label(path_name(s.path));
        if !s.stats.is_empty() {
            ui.label(RichText::new(s.stats).color(DIM));
        }
        if ui.button("진단 정보 복사").on_hover_text("주소나 이름은 넣지 않아요").clicked() {
            actions.push(Action::CopyDiagnostics);
        }
    }
    if prefs != s.prefs {
        actions.push(Action::Prefs(prefs));
    }
}

pub fn path_name(path: &Path) -> String {
    match path {
        Path::Direct => "직접 연결".into(),
        Path::Relay(region) => format!("Tailscale 중계{}", region_name(region).map_or(String::new(), |r| format!(" ({r})"))),
        Path::Unknown => "확인하는 중".into(),
    }
}

/// Tailscale 중계 서버의 지역 코드
fn region_name(code: &str) -> Option<String> {
    let known = [
        ("tok", "도쿄"),
        ("hkg", "홍콩"),
        ("sin", "싱가포르"),
        ("syd", "시드니"),
        ("blr", "벵갈루루"),
        ("sea", "시애틀"),
        ("sfo", "샌프란시스코"),
        ("lax", "로스앤젤레스"),
        ("nyc", "뉴욕"),
        ("fra", "프랑크푸르트"),
        ("lhr", "런던"),
    ];
    known.iter().find(|(c, _)| *c == code).map(|(_, n)| n.to_string()).or_else(|| (!code.is_empty()).then(|| code.to_uppercase()))
}

/// 스피커 단추. 글꼴에 그림 글자가 없는 컴퓨터가 있어 직접 그린다
fn speaker(ui: &mut Ui, on: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(30.0, 26.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, "소리"));
    let p = ui.painter();
    if r.hovered() {
        p.rect_filled(rect, 6.0, RAISED);
    }
    let color = if on { TEXT } else { DIM };
    let c = rect.center() - vec2(3.0, 0.0);
    let at = |x: f32, y: f32| c + vec2(x, y);
    p.rect_filled(Rect::from_min_max(at(-6.0, -2.5), at(-2.5, 2.5)), 0.5, color);
    p.add(egui::Shape::convex_polygon(vec![at(-3.0, -2.5), at(1.5, -6.0), at(1.5, 6.0), at(-3.0, 2.5)], color, Stroke::NONE));
    let line = Stroke::new(1.4, color);
    if on {
        for radius in [4.0f32, 7.5] {
            let arc = (-4..=4).map(|i| (i as f32 * 0.2).sin_cos()).map(|(y, x)| at(1.5 + radius * x, radius * y)).collect();
            p.add(egui::Shape::line(arc, line));
        }
    } else {
        p.line_segment([at(4.5, -3.0), at(10.5, 3.0)], line);
        p.line_segment([at(10.5, -3.0), at(4.5, 3.0)], line);
    }
    r
}

/// 아래 가운데에 잠깐 뜨는 알림
fn toast(ui: &mut Ui, text: &str) {
    egui::Area::new(egui::Id::unique("toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0)).order(egui::Order::Foreground).interactable(false).show(ui.ctx(), |ui| {
        Frame::new().fill(BACK).stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(Margin::symmetric(14, 9)).show(ui, |ui| {
            ui.set_max_width(420.0);
            ui.label(text);
        });
    });
}

/// 그림이 없거나 멈췄을 때 가운데에 까닭을 보인다
fn center(ui: &mut Ui, screen: Rect, s: &Scene<'_>, actions: &mut Vec<Action>) {
    let (title, detail, spin) = match (s.status, s.message) {
        (Status::Connecting, _) => (format!("{}에 연결하는 중이에요", s.name), None, true),
        // 모니터 목록이 없으면 아직 한 번도 연결되지 않은 것이다
        (Status::Retrying(why), _) if s.monitors.is_empty() => (format!("{}에 연결하는 중이에요", s.name), Some(why.as_str()), true),
        (Status::Retrying(why), _) => ("다시 연결하는 중이에요".to_string(), Some(why.as_str()), true),
        (Status::Stopped(why), _) => (why.clone(), None, false),
        (Status::Live, _) if s.monitors.is_empty() => match s.no_monitors {
            Some((why, false)) => ("그 컴퓨터의 화면을 볼 수 없어요".to_string(), Some(why), false),
            why => ("그 컴퓨터의 화면을 기다리고 있어요".to_string(), why.map(|(why, _)| why), true),
        },
        (Status::Live, Some(why)) => ("이 모니터를 볼 수 없어요".to_string(), Some(why), false),
        (Status::Live, None) if !s.has_picture => ("화면을 받는 중이에요".to_string(), None, true),
        (Status::Live, None) => return,
    };
    // 멈춘 그림 위에서도 글이 읽히게 어둡게 덮는다
    if s.has_picture {
        ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(150));
    }
    let width = 360f32.min(screen.width() - 32.0).max(120.0);
    egui::Area::new(egui::Id::unique("notice")).anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0)).order(egui::Order::Middle).show(ui.ctx(), |ui| {
        Frame::new().fill(BACK).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(24, 20)).show(ui, |ui| {
            ui.set_width(width);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                if spin {
                    ui.add(egui::Spinner::new().size(20.0).color(DIM));
                }
                ui.label(RichText::new(title).size(15.0).strong());
                if let Some(detail) = detail {
                    ui.label(RichText::new(detail).color(DIM));
                }
                if !matches!(s.status, Status::Stopped(_)) && !(matches!(s.status, Status::Live) && s.monitors.is_empty()) {
                    return;
                }
                ui.add_space(4.0);
                let size = vec2(96.0, 30.0);
                let (row, _) = ui.allocate_exact_size(vec2(size.x * 2.0 + 8.0, size.y), Sense::hover());
                let retry = egui::Button::new(RichText::new("다시 연결").color(Color32::WHITE)).fill(BLUE);
                if ui.put(Rect::from_min_size(row.min, size), retry).clicked() {
                    actions.push(Action::Retry);
                }
                let close = Rect::from_min_size(row.min + vec2(size.x + 8.0, 0.0), size);
                ui.painter().rect_stroke(close, 6.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
                if ui.put(close, egui::Button::new("닫기")).clicked() {
                    actions.push(Action::Quit);
                }
            });
        });
    });
}

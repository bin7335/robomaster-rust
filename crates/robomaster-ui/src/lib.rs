//! 조종 앱과 심판 앱이 같이 쓰는 색과 글꼴. 두 화면이 한 벌처럼 보이게 한다.

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0d, 0x11);
/// 바탕 위에 올리는 판(카드·막대 바탕)
pub const PANEL: Color32 = Color32::from_rgb(0x15, 0x19, 0x20);
pub const WHITE: Color32 = Color32::from_rgb(0xf2, 0xf4, 0xf7);
pub const ACCENT: Color32 = Color32::from_rgb(0x3d, 0xdb, 0xd9);
/// 경고이면서 빨강 팀 색
pub const RED: Color32 = Color32::from_rgb(0xff, 0x46, 0x55);
/// 파랑 팀 색
pub const BLUE: Color32 = Color32::from_rgb(0x3d, 0x8b, 0xff);
pub const AMBER: Color32 = Color32::from_rgb(0xf5, 0xb8, 0x3d);
pub const GREEN: Color32 = Color32::from_rgb(0x3e, 0xcf, 0x8e);

/// [`setup_fonts`]가 등록하는 굵은 글꼴 묶음의 이름
pub const BOLD_FAMILY: &str = "bold";

pub fn stroke(width: f32, color: Color32) -> Stroke {
    Stroke::new(width, color)
}

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD_FAMILY.into()))
}

pub fn shade(alpha: u8) -> Color32 {
    Color32::from_black_alpha(alpha)
}

pub fn soft_white(alpha: u8) -> Color32 {
    Color32::from_white_alpha(alpha)
}

/// 색을 그대로 두고 투명도만 바꾼다.
pub fn faded(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// egui 기본 글꼴에는 한글이 없어서 Windows의 맑은 고딕을 읽어 쓴다.
pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    match std::fs::read("C:/Windows/Fonts/malgun.ttf") {
        Ok(bytes) => {
            fonts.font_data.insert("malgun".to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "malgun".to_owned());
        }
        Err(_) => eprintln!("맑은 고딕을 찾지 못해 한글이 깨질 수 있습니다."),
    }

    // 굵은 글꼴 묶음은 화면이 항상 쓰므로, 굵은 파일이 없어도 반드시 등록한다.
    let mut bold = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Ok(bytes) = std::fs::read("C:/Windows/Fonts/malgunbd.ttf") {
        fonts.font_data.insert("malgun-bold".to_owned(), Arc::new(FontData::from_owned(bytes)));
        bold.insert(0, "malgun-bold".to_owned());
    }
    fonts.families.insert(FontFamily::Name(BOLD_FAMILY.into()), bold);
    ctx.set_fonts(fonts);
}

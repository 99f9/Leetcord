//! Reusable Native GPUI UI Kit for Leetcord Settings & Plugin Drawers.
//!
//! Extracted from `plugin_hub.rs` so built-in plugins and future UI panels share
//! a single consistent palette, scaled typography, cards, pills, and Discord-native setting rows.

#![allow(dead_code)]

use std::sync::atomic::{AtomicU32, Ordering};

use crate::config::{UiTheme, MAX_FONT_SCALE_PCT, MIN_FONT_SCALE_PCT};
use crate::gpui::{ButtonSize, ButtonVariant, ClickAction, Div, ManaButton};

static ACTIVE_FONT_SCALE_PCT: AtomicU32 = AtomicU32::new(100);

pub fn set_active_font_scale(pct: u16) {
    ACTIVE_FONT_SCALE_PCT.store(
        pct.clamp(MIN_FONT_SCALE_PCT, MAX_FONT_SCALE_PCT) as u32,
        Ordering::Relaxed,
    );
}

#[inline]
pub fn active_font_scale() -> f32 {
    (ACTIVE_FONT_SCALE_PCT.load(Ordering::Relaxed).clamp(85, 130) as f32) / 100.0
}

#[derive(Clone, Copy)]
pub struct ThemePalette {
    pub is_light: bool,
    pub bg: u32,
    pub surface: u32,
    pub surface_elevated: u32,
    pub border: u32,
    pub border_strong: u32,
    pub text: u32,
    pub text_secondary: u32,
    pub text_muted: u32,
    pub accent: u32,
    pub accent_soft: u32,
    pub accent_border: u32,
    pub cta_bg: u32,
    pub cta_text: u32,
    pub emerald: u32,
    pub emerald_soft: u32,
    pub emerald_border: u32,
    pub amber: u32,
    pub amber_soft: u32,
    pub amber_border: u32,
    pub rose: u32,
    pub rose_soft: u32,
    pub rose_border: u32,
    pub blue: u32,
    pub console_bg: u32,
    pub console_text: u32,
}

impl ThemePalette {
    pub fn for_theme(theme: UiTheme) -> Self {
        match theme {
            UiTheme::CalInk => Self {
                is_light: false,
                bg: 0x0909_0BFF,
                surface: 0x1111_13FF,
                surface_elevated: 0x1818_1BFF,
                border: 0x2424_29FF,
                border_strong: 0x3232_3AFF,
                text: 0xFAFA_FAFF,
                text_secondary: 0xA1A1_AAFF,
                text_muted: 0x7171_7AFF,
                accent: 0x7C5C_FFFF,
                accent_soft: 0x7C5C_FF24,
                accent_border: 0x7C5C_FF55,
                cta_bg: 0xFAFA_FAFF,
                cta_text: 0x0909_0BFF,
                emerald: 0x10B9_81FF,
                emerald_soft: 0x10B9_8124,
                emerald_border: 0x10B9_814D,
                amber: 0xF59E_0BFF,
                amber_soft: 0xF59E_0B24,
                amber_border: 0xF59E_0B4D,
                rose: 0xF43F_5EFF,
                rose_soft: 0xF43F_5E24,
                rose_border: 0xF43F_5E4D,
                blue: 0x3B82_F6FF,
                console_bg: 0x0707_09FF,
                console_text: 0xD4D4_D8FF,
            },
            UiTheme::CalAlabaster => Self {
                is_light: true,
                bg: 0xFAFA_FAFF,
                surface: 0xFFFF_FFFF,
                surface_elevated: 0xF4F4_F5FF,
                border: 0xE4E4_E7FF,
                border_strong: 0xD4D4_D8FF,
                text: 0x0909_0BFF,
                text_secondary: 0x5252_5BFF,
                text_muted: 0x7171_7AFF,
                accent: 0x6D4A_FFFF,
                accent_soft: 0x6D4A_FF1A,
                accent_border: 0x6D4A_FF4D,
                cta_bg: 0x1111_13FF,
                cta_text: 0xFAFA_FAFF,
                emerald: 0x0596_69FF,
                emerald_soft: 0x10B9_811C,
                emerald_border: 0x10B9_8150,
                amber: 0xD977_06FF,
                amber_soft: 0xF59E_0B1C,
                amber_border: 0xF59E_0B50,
                rose: 0xE11D_48FF,
                rose_soft: 0xF43F_5E1C,
                rose_border: 0xF43F_5E50,
                blue: 0x2563_EBFF,
                console_bg: 0x0707_09FF,
                console_text: 0xE4E4_E7FF,
            },
            UiTheme::ProtonObsidian => Self {
                is_light: false,
                bg: 0x0A09_10FF,
                surface: 0x1210_1CFF,
                surface_elevated: 0x1B18_29FF,
                border: 0x2A25_40FF,
                border_strong: 0x3C35_5CFF,
                text: 0xF8F7_FFFF,
                text_secondary: 0xABA6_C2FF,
                text_muted: 0x7873_94FF,
                accent: 0x8B6E_FFFF,
                accent_soft: 0x8B6E_FF29,
                accent_border: 0x8B6E_FF66,
                cta_bg: 0xF8F7_FFFF,
                cta_text: 0x0A09_10FF,
                emerald: 0x10B9_81FF,
                emerald_soft: 0x10B9_8124,
                emerald_border: 0x10B9_814D,
                amber: 0xF59E_0BFF,
                amber_soft: 0xF59E_0B24,
                amber_border: 0xF59E_0B4D,
                rose: 0xF43F_5EFF,
                rose_soft: 0xF43F_5E24,
                rose_border: 0xF43F_5E4D,
                blue: 0x60A5_FAFF,
                console_bg: 0x0706_0CFF,
                console_text: 0xDDD6_FEFF,
            },
            UiTheme::TerminalZero => Self {
                is_light: false,
                bg: 0x0707_09FF,
                surface: 0x0D0D_10FF,
                surface_elevated: 0x1414_18FF,
                border: 0x2222_28FF,
                border_strong: 0x3434_3DFF,
                text: 0xF4F4_F5FF,
                text_secondary: 0x9F9F_AAFF,
                text_muted: 0x6E6E_78FF,
                accent: 0x7C5C_FFFF,
                accent_soft: 0x7C5C_FF20,
                accent_border: 0x7C5C_FF4D,
                cta_bg: 0xF4F4_F5FF,
                cta_text: 0x0707_09FF,
                emerald: 0x10B9_81FF,
                emerald_soft: 0x10B9_8120,
                emerald_border: 0x10B9_8148,
                amber: 0xF59E_0BFF,
                amber_soft: 0xF59E_0B20,
                amber_border: 0xF59E_0B48,
                rose: 0xF43F_5EFF,
                rose_soft: 0xF43F_5E20,
                rose_border: 0xF43F_5E48,
                blue: 0x3B82_F6FF,
                console_bg: 0x0505_07FF,
                console_text: 0xE4E4_E7FF,
            },
        }
    }
}

pub unsafe fn txt(text: &str, color: u32, size: f32, lh: f32) -> Div {
    let scale = active_font_scale();
    Div::new()
        .text_color(color)
        .font_size(size * scale)
        .line_height(lh * scale)
        .child_str(text)
}

pub unsafe fn txt_with_font(text: &str, family: &str, color: u32, size: f32, lh: f32) -> Div {
    let scale = active_font_scale();
    Div::new()
        .font_family(family)
        .text_color(color)
        .font_size(size * scale)
        .line_height(lh * scale)
        .child_str(text)
}

pub unsafe fn divider(p: &ThemePalette) -> Div {
    Div::new().w_full().h_px(1.0).bg(p.border)
}

pub unsafe fn page_heading(
    p: &ThemePalette,
    title: &str,
    subtitle: &str,
    right_slot: Option<Div>,
) -> Div {
    let mut left = Div::new()
        .flex_col()
        .gap(4.0)
        .flex_1()
        .min_w_0()
        .child_div(txt(title, p.text, 20.0, 26.0));
    if !subtitle.is_empty() {
        left = left.child_div(txt(subtitle, p.text_secondary, 13.0, 18.0));
    }

    let mut row = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(12.0)
        .w_full()
        .child_div(left);
    if let Some(r) = right_slot {
        row = row.child_div(r);
    }
    row
}

pub unsafe fn section_title(p: &ThemePalette, title: &str, subtitle: Option<&str>) -> Div {
    let mut col = Div::new()
        .flex_col()
        .gap(3.0)
        .w_full()
        .child_div(txt(title, p.text, 15.5, 20.0));
    if let Some(sub) = subtitle {
        col = col.child_div(txt(sub, p.text_secondary, 12.5, 17.0));
    }
    col
}

pub unsafe fn item_card(p: &ThemePalette, pad: f32) -> Div {
    Div::new()
        .flex_col()
        .w_full()
        .p(pad)
        .rounded(12.0)
        .bg(p.surface)
        .border(1.0)
        .border_color(p.border)
}

pub unsafe fn status_pill(
    dot_color: u32,
    text_color: u32,
    bg: u32,
    border: u32,
    label: &str,
) -> Div {
    Div::new()
        .flex_row()
        .items_center()
        .gap(6.0)
        .px(9.0)
        .py(3.0)
        .rounded(9999.0)
        .bg(bg)
        .border(1.0)
        .border_color(border)
        .child_div(
            Div::new()
                .w_px(6.0)
                .h_px(6.0)
                .rounded(9999.0)
                .bg(dot_color)
                .shrink_0(),
        )
        .child_div(txt(label, text_color, 11.0, 14.0))
}

pub unsafe fn micro_chip(label: &str, fg: u32, bg: u32, border: u32) -> Div {
    Div::new()
        .flex_row()
        .items_center()
        .px(7.0)
        .py(2.0)
        .rounded(6.0)
        .bg(bg)
        .border(1.0)
        .border_color(border)
        .child_div(txt(label, fg, 11.0, 14.0))
}

pub unsafe fn open_setting_row(
    p: &ThemePalette,
    dot_color: Option<u32>,
    title: &str,
    desc: &str,
    right_chip: Option<(&str, u32, u32, u32)>,
    right_btn: Option<ManaButton>,
) -> Div {
    let mut left = Div::new()
        .flex_row()
        .items_center()
        .gap(10.0)
        .flex_1()
        .min_w_0();
    if let Some(dc) = dot_color {
        left = left.child_div(
            Div::new()
                .w_px(7.0)
                .h_px(7.0)
                .rounded(9999.0)
                .bg(dc)
                .shrink_0(),
        );
    }
    let mut text_col = Div::new()
        .flex_col()
        .gap(2.0)
        .flex_1()
        .min_w_0()
        .child_div(txt(title, p.text, 14.0, 19.0));
    if !desc.is_empty() {
        text_col = text_col.child_div(txt(desc, p.text_secondary, 12.5, 17.0));
    }
    left = left.child_div(text_col);

    let mut right = Div::new().flex_row().items_center().gap(8.0).shrink_0();
    if let Some((lbl, fg, bg, bd)) = right_chip {
        right = right.child_div(micro_chip(lbl, fg, bg, bd));
    }
    if let Some(btn) = right_btn {
        right = right.child_button(btn);
    }

    Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(16.0)
        .w_full()
        .py(6.0)
        .child_div(left)
        .child_div(right)
}

pub unsafe fn open_toggle_row(
    p: &ThemePalette,
    title: &str,
    desc: &str,
    enabled: bool,
    btn_id: &'static str,
    action: ClickAction,
) -> Div {
    let (pill_lbl, fg, bg, bd) = if enabled {
        ("ON", p.emerald, p.emerald_soft, p.emerald_border)
    } else {
        ("OFF", p.text_muted, p.surface_elevated, p.border)
    };
    let btn = ManaButton::new(
        btn_id,
        if enabled { "Disable" } else { "Enable" },
        if enabled {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        },
        ButtonSize::Sm,
        Some(action),
    );
    open_setting_row(p, None, title, desc, Some((pill_lbl, fg, bg, bd)), Some(btn))
}

pub unsafe fn stat_tile(
    p: &ThemePalette,
    label: &str,
    value: &str,
    sub: &str,
    dot_color: u32,
) -> Div {
    Div::new()
        .flex_col()
        .flex_1()
        .min_w_px(125.0)
        .gap(4.0)
        .p(14.0)
        .rounded(10.0)
        .bg(p.surface)
        .border(1.0)
        .border_color(p.border)
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .justify_between()
                .child_div(txt(label, p.text_muted, 10.5, 14.0))
                .child_div(
                    Div::new()
                        .w_px(6.0)
                        .h_px(6.0)
                        .rounded(9999.0)
                        .bg(dot_color)
                        .shrink_0(),
                ),
        )
        .child_div(txt(value, p.text, 21.0, 25.0))
        .child_div(txt(sub, p.text_secondary, 11.5, 15.0))
}

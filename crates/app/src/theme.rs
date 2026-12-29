//! Design colors (dark graphite with soft hairlines, blue accent kept for
//! primary actions and selection) on top of gpui-component's dark theme, with IBM Plex Sans for the interface and JetBrains Mono for the
//! editor and the table.

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, px, rgb};

use crate::assets::{MONO_FAMILY, SANS_FAMILY};

pub const GROUND: u32 = 0x161618;
pub const SIDEBAR: u32 = 0x1d1d20;
pub const TOOLBAR: u32 = 0x1a1a1c;
pub const TITLE_BAR: u32 = 0x1a1a1c;
pub const HAIRLINE: u32 = 0x2a2a2e;
pub const ROW_EVEN: u32 = 0x19191b;
pub const SELECTION: u32 = 0x0a5fd6;
pub const ACCENT: u32 = 0x2f86ff;
/// Behind white text, where the accent falls short of 4.5:1.
pub const ACCENT_FILL: u32 = 0x1d6ce6;
pub const ACCENT_FILL_HOVER: u32 = 0x1a62d2;
pub const TEXT: u32 = 0xececef;
pub const TEXT_SECONDARY: u32 = 0xaeaeb2;
pub const TEXT_TERTIARY: u32 = 0x8e8e93;
/// Controls on the chrome: segmented controls, pills, inputs.
pub const CONTROL: u32 = 0x202023;
pub const CONTROL_BORDER: u32 = 0x2e2e33;
/// A selected segment or an active list row.
pub const ACTIVE: u32 = 0x2a2a2e;
pub const ACTIVE_STRONG: u32 = 0x34343a;
/// Text a step below secondary: muted counts, line numbers. At least 4.5:1
/// on the ground, sidebar and toolbars, so it stays readable at 11–12px.
pub const TEXT_QUIET: u32 = 0x86868b;
pub const GREEN: u32 = 0x32d74b;
pub const AMBER: u32 = 0xffb340;
pub const RED: u32 = 0xff453a;

pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.font_size = px(13.);
    theme.radius = px(6.);

    theme.background = color(GROUND);
    theme.foreground = color(TEXT);
    theme.muted_foreground = color(TEXT_SECONDARY);
    theme.border = color(HAIRLINE);
    theme.title_bar = color(TITLE_BAR);
    theme.title_bar_border = color(HAIRLINE);
    theme.sidebar = color(SIDEBAR);
    theme.sidebar_border = color(HAIRLINE);
    theme.status_bar = color(TOOLBAR);
    theme.ring = color(ACCENT);
    theme.selection = color(SELECTION).opacity(0.45);

    theme.table = color(GROUND);
    theme.table_even = color(ROW_EVEN);
    theme.table_head = color(TOOLBAR);
    theme.table_head_foreground = color(TEXT_SECONDARY);
    theme.table_hover = color(0x232327);
    theme.table_active = color(SELECTION);
    theme.table_active_border = color(SELECTION);
    theme.table_row_border = color(GROUND);

    // Buttons and fonts read copies of the theme that only `Theme::update`
    // brings up to date.
    Theme::update(cx, |theme| {
        theme.primary = color(ACCENT_FILL);
        theme.primary_hover = color(ACCENT_FILL_HOVER);
        theme.primary_active = color(ACCENT_FILL_HOVER);
        theme.primary_foreground = color(0xffffff);
        theme.button_primary = color(ACCENT_FILL);
        theme.button_primary_hover = color(ACCENT_FILL_HOVER);
        theme.button_primary_active = color(ACCENT_FILL_HOVER);
        theme.button_primary_foreground = color(0xffffff);
        theme.font_family = SANS_FAMILY.into();
        theme.mono_font_family = MONO_FAMILY.into();
    });
}

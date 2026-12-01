use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, px, rgb};

pub(super) const CARD_FONT: &str = "Geist";
pub(super) const DARK_CARD: u32 = 0x121212;
pub(super) const LIGHT_DIVIDER: u32 = 0xdddddd;

pub(super) fn load_card_font(cx: &App) -> Result<(), String> {
    cx.text_system()
        .add_fonts(vec![std::borrow::Cow::Borrowed(include_bytes!(
            "../../assets/fonts/geist-latin.ttf"
        ))])
        .map_err(|error| error.to_string())
}

pub(super) fn apply_makercalc_theme(light: bool, cx: &mut App) {
    let mode = if light {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    Theme::change(mode, None, cx);

    let color = |dark, light_value| -> Hsla { rgb(if light { light_value } else { dark }).into() };
    let background = color(0x000000, 0xefefef);
    let card = color(DARK_CARD, 0xffffff);
    let border = color(0x292929, 0xc9c9c9);
    let divider = color(0x292929, LIGHT_DIVIDER);
    let border_hover = color(0x404040, 0x8a8a8a);
    let foreground = color(0xeaeaea, 0x171717);
    let muted_foreground = color(0xa0a0a0, 0x525252);
    let input_background = color(0x171717, 0xdddddd);
    let secondary = color(0x202020, 0xf4f4f4);
    let footer = color(0x202020, 0xf8f8f8);
    let secondary_hover = color(0x2e2e2e, 0xededed);
    let secondary_foreground = color(0xeaeaea, 0x171717);
    let primary = color(0x3b82f6, 0x171717);
    let primary_hover = color(0x60a5fa, 0x262626);
    let primary_active = color(0x2563eb, 0x171717);
    let primary_foreground = color(0x09090b, 0xffffff);
    let button_primary = color(0xfafafa, 0x171717);
    let button_primary_hover = color(0xf5f5f5, 0x262626);
    let button_primary_active = color(0xe5e5e5, 0x171717);
    let blue = color(0x3b82f6, 0x1d4ed8);
    let link = color(0x60a5fa, 0x1d4ed8);
    let ring = link;
    let success = color(0x3b82f6, 0x166534);
    let warning = color(0xeab308, 0xa15d10);
    let danger = color(0xdc2626, 0xb91c1c);
    let danger_hover = color(0xef4444, 0x991b1b);
    let danger_active = color(0xb91c1c, 0x7f1d1d);
    let white = gpui_kit::white();

    let theme = Theme::global_mut(cx);
    let colors = &mut theme.colors;
    colors.background = background;
    colors.foreground = foreground;
    colors.border = border;
    colors.input = border;
    colors.group_box = card;
    colors.group_box_foreground = foreground;
    colors.popover = if light { card } else { background };
    colors.popover_foreground = foreground;
    colors.list = card;
    colors.list_even = card;
    colors.list_head = card;
    colors.list_hover = secondary;
    colors.list_active = secondary_hover;
    colors.list_active_border = border_hover;
    colors.table = card;
    colors.table_even = card;
    colors.table_head = if light { footer } else { card };
    colors.table_hover = secondary;
    colors.table_active = secondary_hover;
    colors.table_active_border = border_hover;
    colors.table_row_border = divider;
    colors.title_bar = background;
    colors.title_bar_border = background;
    colors.status_bar = footer;
    colors.status_bar_border = divider;
    colors.sidebar = card;
    colors.sidebar_border = border;
    colors.sidebar_foreground = foreground;
    colors.accent = secondary;
    colors.accent_foreground = secondary_foreground;
    colors.muted = secondary;
    colors.muted_foreground = muted_foreground;
    colors.button = secondary;
    colors.button_hover = secondary_hover;
    colors.button_active = input_background;
    colors.button_foreground = secondary_foreground;
    colors.secondary = secondary;
    colors.secondary_hover = secondary_hover;
    colors.secondary_active = input_background;
    colors.secondary_foreground = secondary_foreground;
    colors.button_secondary = secondary;
    colors.button_secondary_hover = secondary_hover;
    colors.button_secondary_active = input_background;
    colors.primary = primary;
    colors.primary_hover = primary_hover;
    colors.primary_active = primary_active;
    colors.primary_foreground = primary_foreground;
    colors.button_primary = button_primary;
    colors.button_primary_hover = button_primary_hover;
    colors.button_primary_active = button_primary_active;
    colors.button_primary_foreground = primary_foreground;
    theme.tokens.primary_foreground = primary_foreground.into();
    theme.tokens.button_primary = button_primary.into();
    theme.tokens.button_primary_hover = button_primary_hover.into();
    theme.tokens.button_primary_active = button_primary_active.into();
    theme.tokens.button_primary_foreground = primary_foreground.into();
    if light {
        colors.table_head_foreground = muted_foreground;
        theme.tokens.table_head = footer.into();
        theme.tokens.button = secondary.into();
        theme.tokens.button_secondary = secondary.into();
        theme.tokens.button_secondary_foreground = secondary_foreground.into();
        theme.tokens.primary = primary.into();
        theme.tokens.switch = border.into();
        theme.tokens.switch_thumb = white.into();
    }
    colors.success = success;
    colors.green = success;
    colors.warning = warning;
    colors.yellow = warning;
    colors.danger = danger;
    colors.danger_hover = danger_hover;
    colors.danger_active = danger_active;
    colors.danger_foreground = white;
    colors.button_danger = danger;
    colors.button_danger_hover = danger_hover;
    colors.button_danger_active = danger_active;
    colors.button_danger_foreground = white;
    theme.tokens.button_danger = danger.into();
    theme.tokens.button_danger_hover = danger_hover.into();
    theme.tokens.button_danger_active = danger_active.into();
    theme.tokens.button_danger_foreground = white.into();
    colors.red = danger_hover;
    colors.blue = blue;
    colors.tab_active_foreground = color(0xffffff, 0x171717);
    colors.info = link;
    colors.info_foreground = white;
    colors.link = link;
    colors.link_hover = link;
    colors.ring = ring;
    colors.caret = if light { foreground } else { ring };
    colors.selection = if light { blue.opacity(0.24) } else { primary };
    colors.progress_bar = secondary;
    colors.scrollbar = gpui_kit::transparent_black();
    colors.scrollbar_thumb = border_hover;
    colors.scrollbar_thumb_hover = muted_foreground;
    colors.window_border = border;
    colors.overlay = gpui_kit::black().opacity(if light { 0.45 } else { 0.72 });
    theme.radius = px(8.);
    theme.radius_lg = px(16.);
    theme.shadow = false;
    theme.focus_ring = true;

    Theme::sync_base(cx);
    // Base theme synchronization replaces scrollbar styles; apply the port afterwards.
    super::components::scroll_area::configure(cx);
    cx.refresh_windows();
}

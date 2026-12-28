//! Apple-inspired dark & light palettes with 5 curated accent colors.
//! Every color uses `rgb(r, g, b)` to guarantee Win32 BGR COLORREF byte order.

pub const ACCENT_COUNT: usize = 5;

pub const ACCENT_NAMES_EN: [&str; ACCENT_COUNT] = [
    "Sapphire",
    "Emerald",
    "Violet",
    "Coral",
    "Graphite",
];

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// Win32 COLORREF (0x00BBGGRR) -> GDI+ ARGB (0xFFRRGGBB).
pub const fn to_argb(clr: u32) -> u32 {
    let r = clr & 0xFF;
    let g = (clr >> 8) & 0xFF;
    let b = (clr >> 16) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

/// Linearly blends two COLORREF (BGR) values: `t=0` -> `a`, `t=1` -> `b`.
pub fn blend(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |v: u32| (v & 0xff) as f32;
    let mix = |shift: u32| {
        let v = (ch(a >> shift) * (1.0 - t) + ch(b >> shift) * t).round() as u32;
        (v.min(255) & 0xff) << shift
    };
    mix(0) | mix(8) | mix(16)
}

pub const fn accent_pair(idx: usize, dark: bool) -> (u32, u32) {
    match idx % ACCENT_COUNT {
        // 1: Emerald Green
        1 => {
            if dark {
                (rgb(48, 209, 88), rgb(24, 148, 60))
            } else {
                (rgb(36, 178, 72), rgb(24, 136, 52))
            }
        }
        // 2: Royal Violet
        2 => {
            if dark {
                (rgb(191, 90, 242), rgb(142, 54, 198))
            } else {
                (rgb(165, 68, 212), rgb(126, 44, 174))
            }
        }
        // 3: Coral Sunset
        3 => {
            if dark {
                (rgb(255, 100, 78), rgb(212, 68, 48))
            } else {
                (rgb(238, 72, 52), rgb(196, 48, 32))
            }
        }
        // 4: Graphite Silver
        4 => {
            if dark {
                (rgb(154, 162, 178), rgb(96, 102, 116))
            } else {
                (rgb(96, 102, 114), rgb(64, 70, 82))
            }
        }
        // 0 (default): Apple Sapphire Blue
        _ => {
            if dark {
                (rgb(10, 132, 255), rgb(16, 100, 214))
            } else {
                (rgb(0, 122, 255), rgb(16, 94, 206))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub accent_idx: usize,
    pub main_bg: u32,
    pub surface: u32,
    pub surface_hi: u32,
    pub code_bg: u32,
    pub tabs_bg: u32,
    pub tab_active: u32,
    pub tab_inactive: u32,
    pub tab_hover: u32,
    pub bar_bg: u32,
    pub field_bg: u32,
    pub field_focus: u32,
    pub border: u32,
    pub border_focus: u32,
    pub book_bg: u32,
    pub hover_bg: u32,
    pub text: u32,
    pub dim: u32,
    pub accent: u32,
    pub accent_deep: u32,
    pub heading: u32,
    pub icon: u32,
    pub icon_dim: u32,
    pub green: u32,
    pub gold: u32,
    pub find_bg: u32,
    pub select_bg: u32,
    pub danger: u32,
    pub scroll_track: u32,
    pub scroll_thumb: u32,
    pub popup_bg: u32,
}

impl Theme {
    pub const fn dark_with_accent(accent_idx: usize) -> Self {
        let (acc, deep) = accent_pair(accent_idx, true);
        Self {
            dark: true,
            accent_idx: accent_idx % ACCENT_COUNT,
            main_bg: rgb(20, 22, 27),
            surface: rgb(30, 33, 41),
            surface_hi: rgb(38, 42, 52),
            code_bg: rgb(15, 17, 22),
            tabs_bg: rgb(14, 16, 20),
            tab_active: rgb(28, 31, 38),
            tab_inactive: rgb(20, 22, 28),
            tab_hover: rgb(26, 29, 36),
            bar_bg: rgb(28, 31, 38),
            field_bg: rgb(19, 21, 27),
            field_focus: rgb(15, 17, 22),
            border: rgb(48, 52, 63),
            border_focus: acc,
            book_bg: rgb(24, 27, 34),
            hover_bg: rgb(46, 50, 62),
            text: rgb(238, 240, 245),
            dim: rgb(150, 156, 170),
            accent: acc,
            accent_deep: deep,
            heading: rgb(246, 204, 114),
            icon: rgb(210, 214, 222),
            icon_dim: rgb(88, 94, 106),
            green: rgb(72, 204, 118),
            gold: rgb(246, 194, 107),
            find_bg: rgb(78, 64, 24),
            select_bg: deep,
            danger: rgb(242, 118, 110),
            scroll_track: rgb(22, 24, 29),
            scroll_thumb: rgb(82, 88, 100),
            popup_bg: rgb(31, 34, 43),
        }
    }

    pub const fn light_with_accent(accent_idx: usize) -> Self {
        let (acc, deep) = accent_pair(accent_idx, false);
        Self {
            dark: false,
            accent_idx: accent_idx % ACCENT_COUNT,
            main_bg: rgb(247, 248, 252),
            surface: rgb(255, 255, 255),
            surface_hi: rgb(240, 243, 249),
            code_bg: rgb(235, 239, 246),
            tabs_bg: rgb(226, 231, 240),
            tab_active: rgb(252, 253, 255),
            tab_inactive: rgb(234, 238, 246),
            tab_hover: rgb(244, 247, 252),
            bar_bg: rgb(252, 253, 255),
            field_bg: rgb(238, 241, 247),
            field_focus: rgb(255, 255, 255),
            border: rgb(214, 219, 230),
            border_focus: acc,
            book_bg: rgb(246, 248, 252),
            hover_bg: rgb(228, 233, 243),
            text: rgb(24, 26, 31),
            dim: rgb(98, 104, 114),
            accent: acc,
            accent_deep: deep,
            heading: rgb(24, 52, 92),
            icon: rgb(62, 66, 74),
            icon_dim: rgb(175, 180, 188),
            green: rgb(28, 152, 72),
            gold: rgb(217, 144, 14),
            find_bg: rgb(255, 238, 153),
            select_bg: rgb(186, 214, 252),
            danger: rgb(217, 48, 37),
            scroll_track: rgb(242, 244, 248),
            scroll_thumb: rgb(178, 184, 196),
            popup_bg: rgb(255, 255, 255),
        }
    }

    pub const fn for_theme(dark: bool, accent_idx: usize) -> Self {
        if dark {
            Self::dark_with_accent(accent_idx)
        } else {
            Self::light_with_accent(accent_idx)
        }
    }
}

//! Shelf's look: a warm paper light theme and an ink dark theme with one teal accent, all flat.

use rune::{Color, oklch};
use rune_kit::{Kit, PaletteSeed};

pub struct Theme {
    pub kit: Kit,
    /// Hue-free tints for the sidebar and dividers.
    pub sidebar: Color,
    pub divider: Color,
    pub selection: Color,
    pub accent: Color,
    pub dark: bool,
}

pub fn build(dark: bool) -> Theme {
    let (bg, fg, accent) = if dark {
        (oklch(0.18, 0.006, 250.0), oklch(0.93, 0.008, 85.0), oklch(0.74, 0.09, 178.0))
    } else {
        (oklch(0.975, 0.008, 85.0), oklch(0.24, 0.012, 250.0), oklch(0.50, 0.09, 178.0))
    };
    Theme {
        kit: Kit::from_palette(PaletteSeed { bg, fg, accent }),
        sidebar: if dark { oklch(0.155, 0.006, 250.0) } else { oklch(0.945, 0.01, 85.0) },
        divider: if dark { oklch(0.27, 0.006, 250.0) } else { oklch(0.89, 0.01, 85.0) },
        selection: if dark { oklch(0.30, 0.04, 178.0) } else { oklch(0.91, 0.035, 178.0) },
        accent,
        dark,
    }
}

/// A flat colour for a book's monogram tile, stable for a given title.
pub fn tile_color(title: &str, dark: bool) -> Color {
    let hash = title.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    let hue = (hash % 360) as f32;
    if dark { oklch(0.45, 0.07, hue) } else { oklch(0.70, 0.07, hue) }
}

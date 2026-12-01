//! The colour a treatment is painted.
//!
//! Layout never looks at it. It is part of the design so that drawings,
//! the photo preview and renderings all show the same colour, and so that
//! it is saved with everything else.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A paint colour. Written as `#rrggbb`, the way a browser's colour picker
/// gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, type = "string"))]
pub struct Paint {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Paint {
    /// A soft white: what most wainscoting is painted.
    pub const WHITE: Paint = Paint::rgb(0xf7, 0xf5, 0xef);

    pub const fn rgb(red: u8, green: u8, blue: u8) -> Paint {
        Paint { red, green, blue }
    }

    /// Reads `#rrggbb`, in either case. Nothing else is a paint colour.
    pub fn parse(text: &str) -> Option<Paint> {
        let digits = text.strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
        Some(Paint::rgb(channel(0)?, channel(2)?, channel(4)?))
    }

    /// The colour in plain words, such as "white", "pale blue" or "dark
    /// green": enough to tell a person, or an image model, what to expect.
    pub fn name(self) -> String {
        let [r, g, b] = [self.red, self.green, self.blue].map(|c| f32::from(c) / 255.0);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let lightness = (max + min) / 2.0;
        let spread = max - min;
        let saturation = if spread == 0.0 {
            0.0
        } else {
            spread / (1.0 - (2.0 * lightness - 1.0).abs())
        };

        // Close to grey, or so light that any tint is barely there.
        if saturation < 0.12 || (lightness > 0.93 && saturation < 0.6) {
            return match lightness {
                l if l > 0.9 => "white",
                l if l > 0.72 => "light grey",
                l if l > 0.38 => "grey",
                l if l > 0.14 => "charcoal grey",
                _ => "black",
            }
            .to_owned();
        }

        let hue = 60.0
            * if max == r {
                ((g - b) / spread).rem_euclid(6.0)
            } else if max == g {
                (b - r) / spread + 2.0
            } else {
                (r - g) / spread + 4.0
            };
        let colour = match hue {
            h if h < 15.0 => "red",
            // A dark, dull orange is what people call brown.
            h if h < 45.0 && lightness < 0.45 => "brown",
            h if h < 45.0 => "orange",
            h if h < 70.0 => "yellow",
            h if h < 165.0 => "green",
            h if h < 200.0 => "teal",
            h if h < 255.0 => "blue",
            h if h < 290.0 => "purple",
            h if h < 345.0 => "pink",
            _ => "red",
        };
        // A red this light is a pink.
        let colour = if colour == "red" && lightness > 0.6 {
            "pink"
        } else {
            colour
        };
        // Yellow and orange paints this pale are creams.
        if lightness > 0.82 && matches!(colour, "yellow" | "orange") {
            return "cream".to_owned();
        }
        let shade = match lightness {
            l if l > 0.78 => "pale ",
            l if l > 0.6 => "light ",
            l if l < 0.32 => "dark ",
            _ if saturation < 0.3 => "muted ",
            _ => "",
        };
        format!("{shade}{colour}")
    }
}

impl Default for Paint {
    fn default() -> Paint {
        Paint::WHITE
    }
}

impl fmt::Display for Paint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.red, self.green, self.blue)
    }
}

impl Serialize for Paint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Paint {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Paint, D::Error> {
        let text = String::deserialize(deserializer)?;
        Paint::parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!("`{text}` is not a colour like #f7f5ef"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_the_colour_pickers_form() {
        let paint = Paint::parse("#2F5D50").unwrap();
        assert_eq!(paint, Paint::rgb(0x2f, 0x5d, 0x50));
        assert_eq!(paint.to_string(), "#2f5d50");
        assert_eq!(serde_json::to_string(&paint).unwrap(), "\"#2f5d50\"");
        assert_eq!(serde_json::from_str::<Paint>("\"#2f5d50\"").unwrap(), paint);

        for wrong in [
            "2f5d50", "#2f5d5", "#2f5d5g", "#2f5d500", "green", "", "#ééé",
        ] {
            assert_eq!(Paint::parse(wrong), None, "{wrong}");
        }
        assert!(serde_json::from_str::<Paint>("\"green\"").is_err());
    }

    #[test]
    fn names_colours_the_way_a_person_would() {
        let name = |hex: &str| Paint::parse(hex).unwrap().name();
        assert_eq!(Paint::WHITE.name(), "white");
        assert_eq!(name("#ffffff"), "white");
        assert_eq!(name("#d9d9d6"), "light grey");
        assert_eq!(name("#8a8a8a"), "grey");
        assert_eq!(name("#33363a"), "charcoal grey");
        assert_eq!(name("#0b0b0b"), "black");
        assert_eq!(name("#f3e9c9"), "cream");
        assert_eq!(name("#1f3a5f"), "dark blue");
        assert_eq!(name("#2f5d50"), "dark green");
        assert_eq!(name("#9caf88"), "light green");
        assert_eq!(name("#c8d8e8"), "pale blue");
        assert_eq!(name("#7a8f9c"), "muted blue");
        assert_eq!(name("#a23b2a"), "red");
        assert_eq!(name("#5c4033"), "dark brown");
        assert_eq!(name("#e8b4c0"), "pale pink");
    }
}

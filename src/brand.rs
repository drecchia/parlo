//! Parlo's identity (fork only, not in crmne/zapfast).
//!
//! The fork shows itself as Parlo while keeping ZapFast's runtime
//! identifiers (crate and binary name, profile folders, keyring entries,
//! single-instance slot), so it shares the profile and the linked account
//! with an official ZapFast on the same machine. Upstream's texts keep
//! saying ZapFast: [`rebrand`] swaps the name where they are shown, so the
//! catalogs and most upstream lines stay untouched and rebase cleanly.

use std::borrow::Cow;

/// The product's name wherever a person reads it. `build.rs` repeats it for
/// the Windows executable's version resource.
pub const NAME: &str = "Parlo";

/// The name upstream's texts and translations use.
const UPSTREAM_NAME: &str = "ZapFast";

/// The version shown in About: upstream's `Cargo.toml` version, plus
/// `+<build>` when the build sets `PARLO_BUILD` (the Windows build passes the
/// `release` commit). `build.rs` composes it.
pub const VERSION: &str = env!("PARLO_VERSION");

/// The Windows AppUserModelID notifications are sent under, apart from an
/// official ZapFast's `me.paolino.zapfast`.
pub const WINDOWS_APP_ID: &str = "io.github.drecchia.parlo";

/// Parlo has no releases of its own yet, so it never asks GitHub for
/// upstream's: no check, no notice, no update settings.
pub const UPDATES: bool = false;

/// The settings rows (by their English title) hidden while [`UPDATES`] is off.
pub const UPDATE_SETTINGS: [&str; 2] = ["Check for updates", "Download updates automatically"];

/// The colour behind the logo on Windows toasts: the middle of the icon's
/// gradient, a saturated colour Windows 11's dark theme leaves alone.
pub const LOGO_BACKGROUND: [u8; 3] = [0x4e, 0x5a, 0xff];

/// The app icon as a 1024 pixel PNG, for notifications.
pub const ICON_PNG: &[u8] = include_bytes!("../packaging/parlo/parlo-icon.png");

/// `text` with upstream's name replaced by Parlo's. Borrowed text without the
/// name stays borrowed.
pub fn rebrand<'a>(text: impl Into<Cow<'a, str>>) -> Cow<'a, str> {
    let text = text.into();
    if text.contains(UPSTREAM_NAME) {
        Cow::Owned(text.replace(UPSTREAM_NAME, NAME))
    } else {
        text
    }
}

/// A notification's title as the desktop shows it. Upstream titles one that
/// must not say who wrote with the app's name; it is swapped here, where it
/// leaves the app, so upstream's lines and tests keep theirs. A chat's own
/// name stays as it is.
pub fn own_title(title: &str) -> &str {
    if title == UPSTREAM_NAME { NAME } else { title }
}

/// The "P" in a speech bubble the empty conversation shows, flat in the
/// light or dark theme's grey.
const EMPTY_LIGHT: &[u8] = include_bytes!("../packaging/parlo/parlo-empty-light.svg");
const EMPTY_DARK: &[u8] = include_bytes!("../packaging/parlo/parlo-empty-dark.svg");

/// Draws the empty conversation's logo, `side` points square, centred on
/// `center`. The texture is rasterized once per size and theme.
pub fn empty_logo(ui: &egui::Ui, center: egui::Pos2, side: f32, dark: bool) {
    let ctx = ui.ctx();
    let pixels = (side * ctx.pixels_per_point()).round().max(1.0) as u32;
    let id = egui::Id::unique(("parlo-empty-logo", pixels, dark));
    let texture = match ctx.data_mut(|data| data.get_temp::<egui::TextureHandle>(id)) {
        Some(texture) => texture,
        None => {
            let Some(rgba) = rasterize(if dark { EMPTY_DARK } else { EMPTY_LIGHT }, pixels) else {
                return;
            };
            let side = pixels as usize;
            let image = egui::ColorImage::from_rgba_unmultiplied([side, side], &rgba);
            let texture = ctx.load_texture(
                format!("parlo-empty-logo-{pixels}-{dark}"),
                image,
                egui::TextureOptions::LINEAR,
            );
            ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        }
    };
    let rect = egui::Rect::from_center_size(center, egui::Vec2::splat(side));
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    ui.painter()
        .image(texture.id(), rect, uv, egui::Color32::WHITE);
}

/// A square SVG as straight-alpha RGBA, `side` pixels a side.
fn rasterize(svg: &[u8], side: u32) -> Option<Vec<u8>> {
    let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(side, side)?;
    let scale = side as f32 / tree.size().width();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(
        pixmap
            .pixels()
            .iter()
            .flat_map(|pixel| {
                let color = pixel.demultiply();
                [color.red(), color.green(), color.blue(), color.alpha()]
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_names_become_parlo_and_other_text_stays_borrowed() {
        assert_eq!(rebrand("Lock ZapFast"), "Lock Parlo");
        assert_eq!(
            rebrand(String::from("ZapFast's archive key, ZapFast")),
            "Parlo's archive key, Parlo"
        );
        assert!(matches!(rebrand("Search"), Cow::Borrowed("Search")));
    }

    #[test]
    fn a_notification_that_hides_its_sender_is_titled_parlo() {
        let (title, _) = crate::notify::locked_lines(crate::i18n::Locale::English);
        assert_eq!(own_title(&title), NAME);
        assert_eq!(own_title("ZapFast users"), "ZapFast users");
    }

    #[test]
    fn translated_texts_name_parlo() {
        use crate::i18n::{Locale, gettext};
        for locale in Locale::ALL {
            let text = gettext(locale, "ZapFast is locked");
            assert!(!text.contains(UPSTREAM_NAME), "{locale:?}: {text}");
        }
        assert_eq!(
            gettext(Locale::English, "ZapFast is locked"),
            "Parlo is locked"
        );
    }

    /// Both empty-state logos render in their own grey: dark text on the
    /// light theme, light text on the dark one, clear around the "P".
    #[test]
    fn the_empty_logos_render_in_their_greys() {
        let ink = |svg| {
            let rgba = rasterize(svg, 128).expect("renders");
            assert_eq!(rgba[3], 0, "the corner is clear");
            let opaque: Vec<_> = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[3] == 255)
                .map(|pixel| [pixel[0], pixel[1], pixel[2]])
                .collect();
            assert!(!opaque.is_empty());
            opaque[0]
        };
        assert_eq!(ink(EMPTY_LIGHT), [0x4b, 0x55, 0x63]);
        assert_eq!(ink(EMPTY_DARK), [0x9c, 0xa3, 0xaf]);
    }
}

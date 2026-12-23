//! Polices et réglages visuels.

use std::sync::Arc;

use eframe::egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, TextStyle, Theme, vec2,
};

pub const TAILLE_TEXTE: f32 = 15.0;

/// egui n'a pas de graisse de police : le gras est une famille à part.
pub fn gras() -> FontFamily {
    FontFamily::Name("gras".into())
}

/// Polices de Windows, lues à leur emplacement. Les suivantes servent au
/// développement sous Linux. Si aucune n'existe, celles d'egui sont utilisées.
const NORMALES: [&str; 2] =
    [r"C:\Windows\Fonts\segoeui.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"];
const GRASSES: [&str; 2] =
    [r"C:\Windows\Fonts\segoeuib.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"];
const FIXES: [&str; 2] =
    [r"C:\Windows\Fonts\consola.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"];

pub fn installer(ctx: &Context) {
    let mut polices = FontDefinitions::default();
    let secours = polices.families[&FontFamily::Proportional].clone();
    polices.families.insert(gras(), secours);
    for (famille, chemins) in
        [(FontFamily::Proportional, NORMALES), (gras(), GRASSES), (FontFamily::Monospace, FIXES)]
    {
        if let Some(octets) = chemins.iter().find_map(|chemin| std::fs::read(chemin).ok()) {
            let nom = format!("systeme-{famille}");
            polices.font_data.insert(nom.clone(), Arc::new(FontData::from_owned(octets)));
            polices.families.entry(famille).or_default().insert(0, nom);
        }
    }
    ctx.set_fonts(polices);

    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(12.5)),
            (TextStyle::Body, FontId::proportional(TAILLE_TEXTE)),
            (TextStyle::Button, FontId::proportional(14.5)),
            (TextStyle::Heading, FontId::new(27.0, gras())),
            (TextStyle::Monospace, FontId::monospace(14.0)),
        ]
        .into();
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(10.0, 5.0);
        style.spacing.interact_size.y = 26.0;
    });
    // Texte plus contrasté, rouge moins vif et champs de saisie plus visibles
    // que ceux d'egui.
    for (theme, texte, erreur, champ) in [
        (
            Theme::Dark,
            Color32::from_gray(212),
            Color32::from_rgb(255, 120, 110),
            Color32::from_gray(38),
        ),
        (
            Theme::Light,
            Color32::from_gray(35),
            Color32::from_rgb(180, 30, 25),
            Color32::from_gray(236),
        ),
    ] {
        ctx.style_mut_of(theme, |style| {
            style.visuals.widgets.noninteractive.fg_stroke.color = texte;
            style.visuals.error_fg_color = erreur;
            style.visuals.text_edit_bg_color = Some(champ);
        });
    }
}

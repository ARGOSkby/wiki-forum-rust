//! Couleurs choisies par l'utilisateur, gardées dans `couleurs.json`.

use std::{collections::BTreeMap, fs, io, path::Path};

use eframe::egui::{
    self, Align, Button, Color32, CursorIcon, Id, Label, Layout, Mesh, Rect, Response, RichText,
    Sense, Shape, Stroke, StrokeKind, TextEdit, Theme, Ui, Vec2, Visuals,
    ecolor::{Hsva, HsvaGamma},
    pos2, vec2,
};
use serde::{Deserialize, Serialize};

use crate::{
    apparence::{ERREUR_CLAIR, ERREUR_SOMBRE, gras, visuels_d_origine},
    base::{Erreur, Resultat, echange::ecrire},
};

const FICHIER: &str = "couleurs.json";
/// En dessous, un texte se distingue mal de son fond (de 1 à 21, selon WCAG).
const CONTRASTE_MINIMAL: f32 = 2.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Element {
    Accent,
    Boutons,
    Panneaux,
    Pages,
    Champs,
    Texte,
    Liens,
}

impl Element {
    const TOUS: [Self; 7] = [
        Self::Accent,
        Self::Boutons,
        Self::Panneaux,
        Self::Pages,
        Self::Champs,
        Self::Texte,
        Self::Liens,
    ];

    fn nom(self) -> &'static str {
        match self {
            Self::Accent => "Boutons principaux",
            Self::Boutons => "Autres boutons",
            Self::Panneaux => "Barre et panneau",
            Self::Pages => "Fond des pages",
            Self::Champs => "Champs de saisie",
            Self::Texte => "Texte",
            Self::Liens => "Liens",
        }
    }

    fn actuelle(self, visuels: &Visuals) -> Color32 {
        match self {
            Self::Accent => visuels.selection.bg_fill,
            Self::Boutons => visuels.widgets.inactive.weak_bg_fill,
            Self::Panneaux => visuels.panel_fill,
            Self::Pages => visuels.extreme_bg_color,
            Self::Champs => visuels.text_edit_bg_color(),
            Self::Texte => visuels.widgets.noninteractive.fg_stroke.color,
            Self::Liens => visuels.hyperlink_color,
        }
    }
}

/// Couleur opaque, écrite `#rrggbb`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
struct Teinte(Color32);

impl From<Teinte> for String {
    fn from(Teinte(couleur): Teinte) -> Self {
        let [r, g, b, _] = couleur.to_array();
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

impl TryFrom<String> for Teinte {
    type Error = &'static str;

    fn try_from(texte: String) -> Result<Self, Self::Error> {
        let texte = texte.trim();
        let chiffres = texte.strip_prefix('#').unwrap_or(texte);
        if chiffres.len() != 6 || !chiffres.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("couleur invalide");
        }
        let nombre = u32::from_str_radix(chiffres, 16).map_err(|_| "couleur invalide")?;
        let [_, r, g, b] = nombre.to_be_bytes();
        Ok(Self(Color32::from_rgb(r, g, b)))
    }
}

/// Seulement les couleurs qui diffèrent de celles d'origine.
type Palette = BTreeMap<Element, Teinte>;

/// Une palette par thème de Windows : un texte foncé, choisi sur le thème clair,
/// serait illisible sur le thème sombre.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Couleurs {
    clair: Palette,
    sombre: Palette,
}

impl Couleurs {
    pub fn lire(reglages: &Path) -> Resultat<Self> {
        let chemin = reglages.join(FICHIER);
        let texte = match fs::read_to_string(&chemin) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            texte => texte,
        };
        texte
            .and_then(|texte| Ok(serde_json::from_str(&texte)?))
            .map_err(|e| Erreur::Fichier(chemin, e))
    }

    pub fn ecrire(&self, reglages: &Path) -> Resultat<()> {
        let chemin = reglages.join(FICHIER);
        let texte = serde_json::to_string_pretty(self)
            .map_err(|e| Erreur::Fichier(chemin.clone(), e.into()))?;
        ecrire(&chemin, texte.as_bytes())
    }

    pub fn appliquer(&self, ctx: &egui::Context) {
        for theme in [Theme::Light, Theme::Dark] {
            ctx.set_visuals_of(theme, self.visuels(theme));
        }
    }

    fn palette(&self, theme: Theme) -> &Palette {
        match theme {
            Theme::Light => &self.clair,
            Theme::Dark => &self.sombre,
        }
    }

    fn palette_mut(&mut self, theme: Theme) -> &mut Palette {
        match theme {
            Theme::Light => &mut self.clair,
            Theme::Dark => &mut self.sombre,
        }
    }

    fn changer(&mut self, theme: Theme, element: Element, couleur: Color32) {
        let origine = element.actuelle(&visuels_d_origine(theme));
        let palette = self.palette_mut(theme);
        if couleur == origine {
            palette.remove(&element);
        } else {
            palette.insert(element, Teinte(couleur));
        }
    }

    fn visuels(&self, theme: Theme) -> Visuals {
        let palette = self.palette(theme);
        let choisie = |element| palette.get(&element).map(|teinte| teinte.0);
        let mut v = visuels_d_origine(theme);
        if let Some(couleur) = choisie(Element::Accent) {
            v.selection.bg_fill = couleur;
            v.selection.stroke.color = texte_sur(couleur);
        }
        if let Some(couleur) = choisie(Element::Boutons) {
            // Survolé ou enfoncé, un bouton s'éloigne un peu de sa couleur.
            let vers = texte_sur(couleur);
            let w = &mut v.widgets;
            for (etat, ecart) in [
                (&mut w.inactive, 0.0),
                (&mut w.hovered, 0.08),
                (&mut w.open, 0.08),
                (&mut w.active, 0.25),
            ] {
                etat.bg_fill = couleur.lerp_to_gamma(vers, ecart);
                etat.weak_bg_fill = etat.bg_fill;
            }
        }
        if let Some(couleur) = choisie(Element::Panneaux) {
            v.panel_fill = couleur;
            v.window_fill = couleur;
        }
        if let Some(couleur) = choisie(Element::Pages) {
            v.extreme_bg_color = couleur;
            v.error_fg_color =
                if contraste(ERREUR_CLAIR, couleur) >= contraste(ERREUR_SOMBRE, couleur) {
                    ERREUR_CLAIR
                } else {
                    ERREUR_SOMBRE
                };
        }
        if let Some(couleur) = choisie(Element::Champs) {
            v.text_edit_bg_color = Some(couleur);
        }
        if let Some(couleur) = choisie(Element::Texte) {
            let w = &mut v.widgets;
            for etat in
                [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.open, &mut w.active]
            {
                etat.fg_stroke.color = couleur;
            }
        }
        if choisie(Element::Texte).or(choisie(Element::Champs)).is_some() {
            v.text_cursor.stroke.color = v.widgets.inactive.fg_stroke.color;
        }
        if let Some(fond) = choisie(Element::Panneaux).or(choisie(Element::Pages)) {
            // Traits de séparation et bords des fenêtres.
            let trait_ = fond.lerp_to_gamma(texte_sur(fond), 0.25);
            v.widgets.noninteractive.bg_stroke.color = trait_;
            v.window_stroke.color = trait_;
        }
        if choisie(Element::Texte).or(choisie(Element::Pages)).is_some() {
            let texte = v.widgets.noninteractive.fg_stroke.color;
            v.code.bg_color = v.extreme_bg_color.lerp_to_gamma(texte, 0.12);
        }
        if let Some(couleur) = choisie(Element::Liens) {
            v.hyperlink_color = couleur;
        }
        v
    }

    /// Textes devenus difficiles à lire, avec le fond en cause.
    fn illisibles(&self, theme: Theme) -> Vec<(Element, Element)> {
        let palette = self.palette(theme);
        let visuels = self.visuels(theme);
        [
            (Element::Texte, Element::Panneaux),
            (Element::Texte, Element::Pages),
            (Element::Texte, Element::Boutons),
            (Element::Texte, Element::Champs),
            (Element::Liens, Element::Pages),
        ]
        .into_iter()
        .filter(|(texte, fond)| palette.contains_key(texte) || palette.contains_key(fond))
        .filter(|(texte, fond)| {
            contraste(texte.actuelle(&visuels), fond.actuelle(&visuels)) < CONTRASTE_MINIMAL
        })
        .collect()
    }
}

fn contraste(a: Color32, b: Color32) -> f32 {
    let luminance = |couleur: Color32| egui::Rgba::from(couleur).intensity();
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Noir ou blanc, selon ce qui se lit le mieux sur ce fond.
fn texte_sur(fond: Color32) -> Color32 {
    if contraste(Color32::WHITE, fond) >= contraste(Color32::BLACK, fond) {
        Color32::WHITE
    } else {
        Color32::BLACK
    }
}

// ------------------------------------------------------------- Interface

/// Élément en cours de réglage.
pub struct Selecteur {
    theme: Theme,
    element: Element,
    /// Gardée à part : le noir et le gris feraient oublier la nuance choisie.
    teinte: HsvaGamma,
    hexa: String,
}

impl Selecteur {
    pub fn nouveau(theme: Theme, couleurs: &Couleurs) -> Self {
        Self::sur(theme, Element::Accent, couleurs)
    }

    fn sur(theme: Theme, element: Element, couleurs: &Couleurs) -> Self {
        let couleur = element.actuelle(&couleurs.visuels(theme));
        Self { theme, element, teinte: Hsva::from(couleur).into(), hexa: Teinte(couleur).into() }
    }

    /// Affiche les réglages. Renvoie vrai si l'utilisateur veut fermer.
    pub fn afficher(&mut self, ui: &mut Ui, couleurs: &mut Couleurs) -> bool {
        // Windows peut changer de thème pendant ce temps.
        let theme = ui.ctx().theme();
        if theme != self.theme {
            *self = Self::sur(theme, self.element, couleurs);
        }

        ui.label(RichText::new("Couleurs").family(gras()).size(18.0));
        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(220.0);
                let visuels = couleurs.visuels(theme);
                for element in Element::TOUS {
                    let choisi = element == self.element;
                    if ligne(ui, element.nom(), element.actuelle(&visuels), choisi).clicked() {
                        *self = Self::sur(theme, element, couleurs);
                    }
                }
            });
            ui.add_space(12.0);
            ui.vertical(|ui| self.regler(ui, couleurs));
        });
        ui.add_space(8.0);

        let illisibles = couleurs.illisibles(theme);
        let remarque = match illisibles.first() {
            Some((texte, fond)) => RichText::new(format!(
                "Difficile à lire : « {} » sur « {} ».",
                texte.nom(),
                fond.nom()
            ))
            .color(ui.visuals().error_fg_color),
            None => RichText::new(match theme {
                Theme::Light => "Pour le thème clair de Windows. Le thème sombre a ses couleurs.",
                Theme::Dark => "Pour le thème sombre de Windows. Le thème clair a ses couleurs.",
            })
            .weak(),
        };
        ui.add(Label::new(remarque.size(13.0)).truncate());
        ui.separator();
        ui.horizontal(|ui| {
            let modifie = !couleurs.palette(theme).is_empty();
            let bouton = ui.add_enabled(modifie, Button::new("Tout rétablir"));
            if bouton.on_hover_text("Revenir à toutes les couleurs d'origine").clicked() {
                couleurs.palette_mut(theme).clear();
                *self = Self::sur(theme, self.element, couleurs);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.button("Fermer").clicked())
                .inner
        })
        .inner
    }

    fn regler(&mut self, ui: &mut Ui, couleurs: &mut Couleurs) {
        let HsvaGamma { h, s, v, .. } = self.teinte;
        let mut change = false;

        let (zone, reponse) = ui.allocate_exact_size(vec2(216.0, 140.0), Sense::click_and_drag());
        degrade(ui, zone, [16, 16], |x, y| nuance(h, x, 1.0 - y));
        repere(ui, zone, vec2(s, 1.0 - v), nuance(h, s, v));
        if let Some(position) = position(&reponse) {
            (self.teinte.s, self.teinte.v) = (position.x, 1.0 - position.y);
            change = true;
        }
        reponse.on_hover_cursor(CursorIcon::Crosshair);

        let (zone, reponse) = ui.allocate_exact_size(vec2(216.0, 18.0), Sense::click_and_drag());
        degrade(ui, zone, [36, 1], |x, _| nuance(x, 1.0, 1.0));
        repere(ui, zone, vec2(h, 0.5), nuance(h, 1.0, 1.0));
        if let Some(position) = position(&reponse) {
            self.teinte.h = position.x;
            change = true;
        }
        reponse.on_hover_cursor(CursorIcon::ResizeHorizontal);

        if change {
            let HsvaGamma { h, s, v, .. } = self.teinte;
            let couleur = nuance(h, s, v);
            couleurs.changer(self.theme, self.element, couleur);
            self.hexa = Teinte(couleur).into();
        }

        ui.horizontal(|ui| {
            let champ = ui
                .add(
                    TextEdit::singleline(&mut self.hexa)
                        .id(Id::unique("hexa"))
                        .char_limit(7)
                        .desired_width(92.0),
                )
                .on_hover_text("Code de la couleur, par exemple #90d1ff");
            if champ.changed()
                && let Ok(Teinte(couleur)) = Teinte::try_from(self.hexa.clone())
            {
                couleurs.changer(self.theme, self.element, couleur);
                self.teinte = Hsva::from(couleur).into();
            }
            // Un code incomplet ne reste pas affiché.
            let modifie = couleurs.palette(self.theme).contains_key(&self.element);
            let retablir = ui.add_enabled(modifie, Button::new("Rétablir"));
            if retablir.on_hover_text("Revenir à la couleur d'origine").clicked() {
                couleurs.palette_mut(self.theme).remove(&self.element);
                *self = Self::sur(self.theme, self.element, couleurs);
            } else if champ.lost_focus() {
                *self = Self::sur(self.theme, self.element, couleurs);
            }
        });
    }
}

fn nuance(h: f32, s: f32, v: f32) -> Color32 {
    HsvaGamma { h, s, v, a: 1.0 }.into()
}

/// Nom d'un élément, suivi de sa couleur.
fn ligne(ui: &mut Ui, nom: &str, couleur: Color32, choisie: bool) -> Response {
    let taille = vec2(ui.available_width(), 28.0);
    // Le texte vide à droite garde la place de la pastille.
    let bouton = Button::selectable(choisie, nom).right_text("").min_size(taille);
    let reponse = ui.add(bouton);
    let cadre = reponse.rect;
    let pastille =
        Rect::from_center_size(pos2(cadre.right() - 28.0, cadre.center().y), vec2(36.0, 16.0));
    let bord = Stroke::new(1.0, Color32::from_gray(128));
    ui.painter().rect(pastille, 4.0, couleur, bord, StrokeKind::Inside);
    reponse
}

/// Position du pointeur dans la zone, de 0 à 1, pendant un clic ou un glisser.
fn position(reponse: &Response) -> Option<Vec2> {
    let position =
        reponse.is_pointer_button_down_on().then(|| reponse.interact_pointer_pos())??;
    let relative = (position - reponse.rect.min) / reponse.rect.size();
    Some(relative.clamp(Vec2::ZERO, Vec2::splat(1.0)))
}

fn degrade(ui: &Ui, zone: Rect, cases: [u32; 2], couleur: impl Fn(f32, f32) -> Color32) {
    let [colonnes, lignes] = cases;
    let mut mesh = Mesh::default();
    for l in 0..=lignes {
        for c in 0..=colonnes {
            let (x, y) = (c as f32 / colonnes as f32, l as f32 / lignes as f32);
            mesh.colored_vertex(zone.min + vec2(x, y) * zone.size(), couleur(x, y));
            if l < lignes && c < colonnes {
                let coin = l * (colonnes + 1) + c;
                let dessous = coin + colonnes + 1;
                mesh.add_triangle(coin, coin + 1, dessous);
                mesh.add_triangle(coin + 1, dessous, dessous + 1);
            }
        }
    }
    ui.painter().add(Shape::mesh(mesh));
}

fn repere(ui: &Ui, zone: Rect, position: Vec2, couleur: Color32) {
    let centre = zone.min + position * zone.size();
    ui.painter().circle(centre, 6.0, couleur, Stroke::new(2.0, texte_sur(couleur)));
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUGE: Color32 = Color32::from_rgb(200, 10, 0);

    #[test]
    fn gardees_dans_un_fichier() {
        let dossier = tempfile::tempdir().unwrap();
        assert_eq!(Couleurs::lire(dossier.path()).unwrap(), Couleurs::default());
        let mut couleurs = Couleurs::default();
        couleurs.changer(Theme::Dark, Element::Liens, ROUGE);
        couleurs.ecrire(dossier.path()).unwrap();
        assert_eq!(Couleurs::lire(dossier.path()).unwrap(), couleurs);
        let texte = fs::read_to_string(dossier.path().join(FICHIER)).unwrap();
        assert!(texte.contains(r##""liens": "#c80a00""##), "{texte}");

        fs::write(dossier.path().join(FICHIER), r#"{"clair": {"liens": "rouge"}}"#).unwrap();
        assert!(matches!(Couleurs::lire(dossier.path()), Err(Erreur::Fichier(..))));
    }

    #[test]
    fn chaque_element_change_seulement_dans_son_theme() {
        for theme in [Theme::Light, Theme::Dark] {
            let autre = if theme == Theme::Light { Theme::Dark } else { Theme::Light };
            for element in Element::TOUS {
                let mut couleurs = Couleurs::default();
                assert_eq!(couleurs.visuels(theme), visuels_d_origine(theme));
                couleurs.changer(theme, element, ROUGE);
                let visuels = couleurs.visuels(theme);
                for e in Element::TOUS {
                    let attendue =
                        if e == element { ROUGE } else { e.actuelle(&visuels_d_origine(theme)) };
                    assert_eq!(e.actuelle(&visuels), attendue, "{element:?} {e:?}");
                }
                assert_eq!(couleurs.visuels(autre), visuels_d_origine(autre));
                // Choisir la couleur d'origine revient à ne rien choisir.
                couleurs.changer(theme, element, element.actuelle(&visuels_d_origine(theme)));
                assert_eq!(couleurs, Couleurs::default());
            }
        }
    }

    #[test]
    fn codes() {
        let lire = |texte: &str| Teinte::try_from(texte.to_owned()).ok().map(|t| t.0);
        assert_eq!(lire("#c80a00"), Some(ROUGE));
        assert_eq!(lire(" C80A00 "), Some(ROUGE));
        for faux in ["", "#c80a0", "#c80a000", "+c80a0", "éééé"] {
            assert_eq!(lire(faux), None, "{faux}");
        }
    }

    #[test]
    fn lisibilite() {
        assert_eq!(texte_sur(Color32::from_rgb(0, 40, 90)), Color32::WHITE);
        assert_eq!(texte_sur(Color32::from_rgb(255, 220, 90)), Color32::BLACK);
        let mut couleurs = Couleurs::default();
        assert!(couleurs.illisibles(Theme::Light).is_empty());
        couleurs.changer(Theme::Light, Element::Champs, Color32::from_gray(20));
        assert_eq!(couleurs.illisibles(Theme::Light), [(Element::Texte, Element::Champs)]);
        assert!(couleurs.illisibles(Theme::Dark).is_empty());
    }
}

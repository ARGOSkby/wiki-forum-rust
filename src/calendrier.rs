//! Dates en français, et calendrier pour choisir un jour.

use std::collections::BTreeSet;

use chrono::{Datelike, Local, Months, NaiveDate};
use eframe::egui::{
    Align, Button, Grid, Id, Layout, Popup, PopupCloseBehavior, Response, RichText, Ui, vec2,
};

use crate::apparence::gras;

const JOURS: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];
const MOIS: [&str; 12] = [
    "janvier",
    "février",
    "mars",
    "avril",
    "mai",
    "juin",
    "juillet",
    "août",
    "septembre",
    "octobre",
    "novembre",
    "décembre",
];

const LARGEUR_JOUR: f32 = 34.0;

pub fn aujourdhui() -> NaiveDate {
    Local::now().date_naive()
}

/// Par exemple « lundi 28 décembre 2026 ».
pub fn en_lettres(jour: NaiveDate) -> String {
    let nom = JOURS[jour.weekday().num_days_from_monday() as usize];
    let numero = if jour.day() == 1 { "1er".to_owned() } else { jour.day().to_string() };
    format!("{nom} {numero} {} {}", MOIS[jour.month0() as usize], jour.year())
}

/// Titre donné d'office à une page journalière.
pub fn titre(jour: NaiveDate) -> String {
    majuscule(en_lettres(jour))
}

fn majuscule(mut texte: String) -> String {
    // Les jours et les mois commencent tous par une lettre sans accent.
    if let Some(initiale) = texte.get_mut(..1) {
        initiale.make_ascii_uppercase();
    }
    texte
}

/// Ce que l'on peut choisir dans le calendrier.
#[derive(Clone, Copy, PartialEq)]
pub enum Choix {
    /// N'importe quel jour, pour ouvrir sa page ou la créer.
    Tous,
    /// Seulement les jours sans page, pour y déplacer celle de ce jour.
    Libres(NaiveDate),
}

/// Bouton qui ouvre un calendrier, où les jours `ecrits` ont déjà une page.
/// Renvoie aussi le jour que l'utilisateur vient de choisir.
pub fn bouton(
    ui: &mut Ui,
    texte: &str,
    choix: Choix,
    ecrits: &BTreeSet<NaiveDate>,
) -> (Response, Option<NaiveDate>) {
    let bouton = ui.button(texte);
    let mois_affiche = bouton.id.with("mois");
    if bouton.clicked() {
        // Rouvre toujours sur le mois de la page, ou sur le mois en cours.
        ui.data_mut(|d| d.remove::<NaiveDate>(mois_affiche));
    }
    let choisi = Popup::from_toggle_button_response(&bouton)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let choisi = calendrier(ui, mois_affiche, choix, ecrits);
            if choisi.is_some() {
                ui.close();
            }
            choisi
        })
        .and_then(|popup| popup.inner);
    (bouton, choisi)
}

fn calendrier(
    ui: &mut Ui,
    mois_affiche: Id,
    choix: Choix,
    ecrits: &BTreeSet<NaiveDate>,
) -> Option<NaiveDate> {
    let aujourdhui = aujourdhui();
    let actuel = match choix {
        Choix::Tous => None,
        Choix::Libres(jour) => Some(jour),
    };
    let mut mois = ui.data(|d| d.get_temp(mois_affiche)).unwrap_or(actuel.unwrap_or(aujourdhui));
    let mut choisi = None;

    ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
    // Les numéros à deux chiffres élargiraient sinon leur case.
    ui.spacing_mut().button_padding.x = 0.0;
    let largeur = 7.0 * LARGEUR_JOUR + 6.0 * ui.spacing().item_spacing.x;
    ui.allocate_ui_with_layout(vec2(largeur, 28.0), Layout::left_to_right(Align::Center), |ui| {
        let fleche = |ui: &mut Ui, texte: &str, nom: &str| {
            let bouton = Button::new(texte).min_size(vec2(LARGEUR_JOUR, 26.0));
            ui.add(bouton).on_hover_text(nom).clicked()
        };
        if fleche(ui, "‹", "Mois précédent") {
            mois = mois.checked_sub_months(Months::new(1)).unwrap_or(mois);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if fleche(ui, "›", "Mois suivant") {
                mois = mois.checked_add_months(Months::new(1)).unwrap_or(mois);
            }
            ui.centered_and_justified(|ui| {
                let nom = majuscule(format!("{} {}", MOIS[mois.month0() as usize], mois.year()));
                ui.label(RichText::new(nom).family(gras()));
            });
        });
    });
    ui.data_mut(|d| d.insert_temp(mois_affiche, mois));

    Grid::new("jours").min_col_width(LARGEUR_JOUR).show(ui, |ui| {
        for nom in JOURS {
            ui.vertical_centered(|ui| ui.label(RichText::new(&nom[..2]).weak().size(13.0)));
        }
        ui.end_row();
        for semaine in semaines(mois) {
            for jour in semaine {
                let Some(jour) = jour else {
                    ui.label("");
                    continue;
                };
                let ecrit = ecrits.contains(&jour);
                let mut numero = RichText::new(jour.day().to_string());
                if ecrit {
                    numero = numero.family(gras());
                }
                if ecrit && actuel != Some(jour) {
                    numero = numero.color(ui.visuals().hyperlink_color);
                }
                let mut bouton = Button::new(numero)
                    .selected(actuel == Some(jour))
                    .min_size(vec2(LARGEUR_JOUR, 28.0));
                if !ecrit && actuel != Some(jour) {
                    bouton = bouton.fill(ui.visuals().window_fill);
                }
                if jour == aujourdhui {
                    bouton = bouton.stroke(ui.visuals().widgets.active.bg_stroke);
                }
                let aide = match (choix, ecrit) {
                    (Choix::Libres(actuel), _) if actuel == jour => "Date de cette page",
                    (Choix::Libres(_), true) => "Ce jour a déjà une page",
                    (Choix::Libres(_), false) => "Choisir cette date",
                    (Choix::Tous, true) => "Ouvrir la page de ce jour",
                    (Choix::Tous, false) => "Créer la page de ce jour",
                };
                let permis = choix == Choix::Tous || !ecrit || actuel == Some(jour);
                let reponse =
                    ui.add_enabled(permis, bouton).on_hover_text(aide).on_disabled_hover_text(aide);
                if reponse.clicked() {
                    choisi = Some(jour);
                }
            }
            ui.end_row();
        }
    });
    choisi
}

/// Semaines du mois de `jour`, du lundi au dimanche. Les jours des mois voisins
/// valent `None`.
fn semaines(jour: NaiveDate) -> Vec<[Option<NaiveDate>; 7]> {
    let premier = jour.with_day(1).unwrap_or(jour);
    let mut semaines = vec![[None; 7]];
    for jour in premier.iter_days().take_while(|j| j.month() == premier.month()) {
        let colonne = jour.weekday().num_days_from_monday() as usize;
        if colonne == 0 && jour != premier {
            semaines.push([None; 7]);
        }
        if let Some(semaine) = semaines.last_mut() {
            semaine[colonne] = Some(jour);
        }
    }
    semaines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jour(texte: &str) -> NaiveDate {
        texte.parse().unwrap()
    }

    #[test]
    fn dates_en_francais() {
        assert_eq!(en_lettres(jour("2026-12-28")), "lundi 28 décembre 2026");
        assert_eq!(en_lettres(jour("2027-08-01")), "dimanche 1er août 2027");
        assert_eq!(titre(jour("2028-02-29")), "Mardi 29 février 2028");
    }

    #[test]
    fn semaines_d_un_mois() {
        let numeros = |texte: &str| -> Vec<Vec<u32>> {
            semaines(jour(texte))
                .iter()
                .map(|s| s.iter().map(|j| j.map_or(0, |j| j.day())).collect())
                .collect()
        };
        // Février 2027 commence un lundi et tient en quatre semaines.
        let fevrier = numeros("2027-02-15");
        assert_eq!(fevrier.len(), 4);
        assert_eq!(fevrier[0], [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(fevrier[3], [22, 23, 24, 25, 26, 27, 28]);
        // Août 2027 commence un dimanche.
        let aout = numeros("2027-08-31");
        assert_eq!(aout.len(), 6);
        assert_eq!(aout[0], [0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(aout[5], [30, 31, 0, 0, 0, 0, 0]);
    }
}

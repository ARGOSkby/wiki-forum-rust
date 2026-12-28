//! Analyse et affichage du Markdown.
//!
//! Le texte est d'abord converti en une liste de blocs, que l'on peut garder
//! d'une image à l'autre, puis ces blocs sont dessinés avec egui.

use std::{
    collections::{BTreeSet, HashSet},
    ops::Range,
    path::{Component, Path, PathBuf},
};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Frame, Id, Layout, Margin, RichText,
    Stroke, TextStyle, Ui, vec2,
};
use image::ImageReader;
use pulldown_cmark::{Alignment, Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::{
    apparence::{TAILLE_TEXTE, gras},
    texte::{cle, nettoyer},
};

#[derive(Clone, Debug, Default, PartialEq)]
struct Style {
    gras: bool,
    italique: bool,
    barre: bool,
    code: bool,
    lien: Option<Lien>,
}

#[derive(Clone, Debug, PartialEq)]
enum Lien {
    Adresse(String),
    /// Titre d'une page du wiki, qui n'existe pas forcément.
    Page(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Fragment {
    Texte(Style, String),
    Image { source: String, description: String },
    SautDeLigne,
}

type Ligne = Vec<Fragment>;

#[derive(Clone, Debug, PartialEq)]
enum Bloc {
    Titre(u8, Ligne),
    Paragraphe(Ligne),
    Code(String),
    Citation(Vec<Bloc>),
    Liste {
        debut: Option<u64>,
        elements: Vec<Element>,
    },
    /// La première ligne contient les en-têtes.
    Tableau {
        alignements: Vec<Alignment>,
        lignes: Vec<Vec<Ligne>>,
    },
    Separateur,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Element {
    /// Pour une liste de tâches : la case est-elle cochée ?
    coche: Option<bool>,
    blocs: Vec<Bloc>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document(Vec<Bloc>);

/// Lit le Markdown avec les extensions que l'application sait afficher.
pub fn evenements(source: &str) -> Parser<'_> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_WIKILINKS;
    Parser::new_ext(source, options)
}

/// Le texte sans la mise en forme, sur une seule ligne.
pub fn texte_brut(source: &str) -> String {
    let mut texte = String::new();
    for evenement in evenements(source) {
        match evenement {
            Event::Text(t) | Event::Code(t) | Event::Html(t) | Event::InlineHtml(t) => {
                texte.push_str(&t);
            }
            Event::SoftBreak | Event::HardBreak | Event::End(TagEnd::TableCell) => texte.push(' '),
            Event::End(fin) if !est_en_ligne(fin) => texte.push(' '),
            _ => {}
        }
    }
    nettoyer(&texte)
}

/// Position et clé du titre de chaque lien `[[Titre]]` ou `[[Titre|texte]]`.
fn liens_de_pages(source: &str) -> impl Iterator<Item = (Range<usize>, String)> {
    evenements(source).into_offset_iter().filter_map(|(evenement, place)| match evenement {
        Event::Start(Tag::Link { link_type: LinkType::WikiLink { .. }, dest_url, .. }) => {
            let debut = place.start + source[place].find(&*dest_url)?;
            Some((debut..debut + dest_url.len(), cle(&dest_url)))
        }
        _ => None,
    })
}

/// Clés des titres vers lesquels le texte contient un lien `[[Titre]]`.
pub fn pages_liees(source: &str) -> HashSet<String> {
    liens_de_pages(source).map(|(_, cle)| cle).collect()
}

/// Fait suivre vers `titre` les liens qui mènent à la page de clé `ancienne`.
/// `None` s'il n'y en a pas, ou si ce titre ne peut pas s'écrire dans un lien,
/// par exemple parce qu'il contient « | ».
pub fn renommer_liens(source: &str, ancienne: &str, titre: &str) -> Option<String> {
    corriger_liens(source, |cle| (cle == ancienne).then_some(titre))
}

/// Comme [`renommer_liens`], pour plusieurs pages à la fois : `nouveau` donne le
/// nouveau titre d'une page d'après son ancienne clé, s'il a changé.
pub fn corriger_liens<'a>(
    source: &str,
    nouveau: impl Fn(&str) -> Option<&'a str>,
) -> Option<String> {
    let (places, mut cles): (Vec<_>, Vec<_>) = liens_de_pages(source).unzip();
    let mut texte = source.to_owned();
    // Depuis la fin, pour ne pas décaler les liens qui restent à corriger.
    for (place, cle_du_lien) in places.into_iter().zip(&mut cles).rev() {
        if let Some(titre) = nouveau(cle_du_lien) {
            // Sinon, son « ] » final se confondrait avec la fin du lien.
            let espace = if titre.ends_with(']') { " " } else { "" };
            texte.replace_range(place, &format!("{titre}{espace}"));
            *cle_du_lien = cle(titre);
        }
    }
    (texte != source && liens_de_pages(&texte).map(|(_, cle)| cle).eq(cles)).then_some(texte)
}

/// Noms des images du wiki que le texte affiche, sans doublon.
pub fn images(source: &str) -> BTreeSet<String> {
    evenements(source)
        .filter_map(|evenement| match evenement {
            Event::Start(Tag::Image { dest_url, .. }) => nom_image(&dest_url),
            _ => None,
        })
        .collect()
}

/// Position de chaque image dans le texte, et son adresse.
fn adresses_d_images(source: &str) -> Vec<(Range<usize>, String)> {
    evenements(source)
        .into_offset_iter()
        .filter_map(|(evenement, place)| match evenement {
            Event::Start(Tag::Image { dest_url, .. }) => Some((place, dest_url.into_string())),
            _ => None,
        })
        .collect()
}

/// Remplace le nom des images du wiki qui en ont changé, donné par `nouveau`.
/// Renvoie aussi vrai si une adresse n'a pas pu être corrigée, par exemple parce
/// qu'elle est écrite ailleurs dans le texte (`![x][note]`).
pub fn corriger_images(source: &str, nouveau: impl Fn(&str) -> Option<String>) -> (String, bool) {
    let mut texte = source.to_owned();
    let mut reste = false;
    let mut images = adresses_d_images(source);
    let mut attendues: Vec<String> = images.iter().map(|(_, adresse)| adresse.clone()).collect();
    for rang in (0..images.len()).rev() {
        let (place, adresse) = images[rang].clone();
        let Some(nom) = nom_image(&adresse).and_then(|nom| nouveau(&nom)) else { continue };
        let nom = nom.replace(' ', "%20");
        attendues[rang].clone_from(&nom);
        // La description ou le titre peuvent contenir la même chose que
        // l'adresse : seul le bon remplacement change la bonne image.
        let corrige = texte[place.clone()].match_indices(&*adresse).find_map(|(debut, _)| {
            let debut = place.start + debut;
            let mut essai = texte.clone();
            essai.replace_range(debut..debut + adresse.len(), &nom);
            let obtenues = adresses_d_images(&essai);
            let juste = obtenues.iter().map(|(_, adresse)| adresse).eq(&attendues);
            juste.then_some((essai, obtenues))
        });
        match corrige {
            // Les positions ont pu changer, si une image en contient une autre.
            Some((corrige, places)) => (texte, images) = (corrige, places),
            None => {
                attendues[rang] = adresse;
                reste = true;
            }
        }
    }
    (texte, reste)
}

/// Le texte où les liens entre pages et les images sont réduits à ce qu'ils
/// désignent, après `simplifier`. Sert seulement à comparer deux pages.
pub fn forme_comparable(source: &str, simplifier: impl Fn(&str) -> String) -> String {
    let mut texte = source.to_owned();
    for (place, cle) in liens_de_pages(source).collect::<Vec<_>>().into_iter().rev() {
        texte.replace_range(place, &simplifier(&cle));
    }
    for rang in (0..adresses_d_images(&texte).len()).rev() {
        let images = adresses_d_images(&texte);
        let Some((place, adresse)) = images.get(rang) else { continue };
        let Some(nom) = nom_image(adresse) else { continue };
        let image = texte[place.clone()].replace(adresse, &simplifier(&nom)).to_lowercase();
        texte.replace_range(place.clone(), &image);
    }
    texte
}

fn est_en_ligne(fin: TagEnd) -> bool {
    matches!(
        fin,
        TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link | TagEnd::Image
    )
}

impl Document {
    pub fn analyser(source: &str) -> Self {
        let mut parser = evenements(source);
        Self(lire_blocs(&mut parser).blocs)
    }

    pub fn est_vide(&self) -> bool {
        self.0.is_empty()
    }

    /// `images` est le dossier où chercher les images des pages, et `titres`
    /// contient les clés des titres existants. Renvoie le titre de la page dont
    /// le lien vient d'être cliqué.
    pub fn afficher(&self, ui: &mut Ui, images: &Path, titres: &HashSet<String>) -> Option<String> {
        let mut rendu = Rendu { images, titres, page_choisie: None };
        ui.scope(|ui| {
            // Sinon la première ligne d'un paragraphe a la hauteur d'un bouton.
            ui.spacing_mut().interact_size.y = 0.0;
            afficher_blocs(ui, &self.0, &mut rendu);
        });
        rendu.page_choisie
    }
}

/// Lit les blocs jusqu'à la fin du conteneur en cours. Du texte peut s'y
/// trouver directement (listes serrées) : il forme alors un paragraphe.
fn lire_blocs(parser: &mut Parser) -> Element {
    let mut element = Element::default();
    let mut ligne = Ligne::new();
    let mut style = Vec::new();

    while let Some(evenement) = parser.next() {
        let bloc = match evenement {
            Event::TaskListMarker(coche) => {
                element.coche = Some(coche);
                continue;
            }
            Event::Rule => Bloc::Separateur,
            Event::Start(debut) => match debut {
                Tag::Paragraph => Bloc::Paragraphe(lire_ligne(parser)),
                Tag::Heading { level, .. } => Bloc::Titre(level as u8, lire_ligne(parser)),
                Tag::CodeBlock(_) => Bloc::Code(lire_texte(parser)),
                Tag::HtmlBlock => {
                    let html = lire_texte(parser);
                    Bloc::Paragraphe(vec![Fragment::Texte(Style::default(), html)])
                }
                Tag::BlockQuote(_) => Bloc::Citation(lire_blocs(parser).blocs),
                Tag::List(debut) => {
                    let mut elements = Vec::new();
                    while let Some(Event::Start(Tag::Item)) = parser.next() {
                        elements.push(lire_blocs(parser));
                    }
                    Bloc::Liste { debut, elements }
                }
                Tag::Table(alignements) => {
                    let mut lignes = Vec::new();
                    // En-tête puis lignes, chacune étant une suite de cellules.
                    while let Some(Event::Start(_)) = parser.next() {
                        let mut cellules = Vec::new();
                        while let Some(Event::Start(_)) = parser.next() {
                            cellules.push(lire_ligne(parser));
                        }
                        lignes.push(cellules);
                    }
                    Bloc::Tableau { alignements, lignes }
                }
                en_ligne => {
                    lire_fragment(Event::Start(en_ligne), parser, &mut style, &mut ligne);
                    continue;
                }
            },
            Event::End(fin) if !est_en_ligne(fin) => break,
            en_ligne => {
                lire_fragment(en_ligne, parser, &mut style, &mut ligne);
                continue;
            }
        };
        if !ligne.is_empty() {
            element.blocs.push(Bloc::Paragraphe(std::mem::take(&mut ligne)));
        }
        element.blocs.push(bloc);
    }
    if !ligne.is_empty() {
        element.blocs.push(Bloc::Paragraphe(ligne));
    }
    element
}

/// Lit le texte mis en forme jusqu'à la fin du bloc en cours.
fn lire_ligne(parser: &mut Parser) -> Ligne {
    let mut ligne = Ligne::new();
    let mut styles = Vec::new();
    while let Some(evenement) = parser.next() {
        if matches!(evenement, Event::End(fin) if !est_en_ligne(fin)) {
            break;
        }
        lire_fragment(evenement, parser, &mut styles, &mut ligne);
    }
    ligne
}

/// `styles` est la pile des mises en forme ouvertes ; la dernière s'applique.
fn lire_fragment(evt: Event, parser: &mut Parser, styles: &mut Vec<Style>, ligne: &mut Ligne) {
    let courant = styles.last().cloned().unwrap_or_default();
    match evt {
        Event::Start(Tag::Image { dest_url, .. }) => {
            let description = lire_texte(parser);
            ligne.push(Fragment::Image { source: dest_url.into_string(), description });
        }
        Event::Start(debut) => styles.push(match debut {
            Tag::Strong => Style { gras: true, ..courant },
            Tag::Emphasis => Style { italique: true, ..courant },
            Tag::Strikethrough => Style { barre: true, ..courant },
            Tag::Link { link_type: LinkType::WikiLink { .. }, dest_url, .. } => {
                Style { lien: Some(Lien::Page(nettoyer(&dest_url))), ..courant }
            }
            Tag::Link { dest_url, .. } => {
                Style { lien: Some(Lien::Adresse(dest_url.into_string())), ..courant }
            }
            _ => courant,
        }),
        Event::End(_) => {
            styles.pop();
        }
        Event::Code(t) => {
            ligne.push(Fragment::Texte(Style { code: true, ..courant }, t.into_string()));
        }
        Event::Text(t) | Event::InlineHtml(t) | Event::Html(t) => ajouter_texte(ligne, courant, &t),
        Event::SoftBreak => ajouter_texte(ligne, courant, " "),
        Event::HardBreak => ligne.push(Fragment::SautDeLigne),
        _ => {}
    }
}

fn ajouter_texte(ligne: &mut Ligne, style: Style, texte: &str) {
    match ligne.last_mut() {
        Some(Fragment::Texte(s, t)) if *s == style => t.push_str(texte),
        _ => ligne.push(Fragment::Texte(style, texte.to_owned())),
    }
}

/// Texte seul, jusqu'à la fin de l'élément en cours.
fn lire_texte(parser: &mut Parser) -> String {
    let mut texte = String::new();
    let mut profondeur = 0;
    for evenement in parser {
        match evenement {
            Event::Start(_) => profondeur += 1,
            Event::End(_) if profondeur == 0 => break,
            Event::End(_) => profondeur -= 1,
            Event::Text(t) | Event::Code(t) | Event::Html(t) | Event::InlineHtml(t) => {
                texte.push_str(&t);
            }
            Event::SoftBreak | Event::HardBreak => texte.push(' '),
            _ => {}
        }
    }
    texte.truncate(texte.trim_end().len());
    texte
}

// ---------------------------------------------------------------- Affichage

struct Rendu<'a> {
    images: &'a Path,
    titres: &'a HashSet<String>,
    /// Titre de la page dont le lien vient d'être cliqué.
    page_choisie: Option<String>,
}

fn afficher_blocs(ui: &mut Ui, blocs: &[Bloc], rendu: &mut Rendu) {
    for (i, bloc) in blocs.iter().enumerate() {
        if i > 0 {
            let espace = if matches!(bloc, Bloc::Titre(..)) { 14.0 } else { 6.0 };
            ui.add_space(espace);
        }
        ui.push_id(i, |ui| afficher_bloc(ui, bloc, rendu));
    }
}

fn afficher_bloc(ui: &mut Ui, bloc: &Bloc, rendu: &mut Rendu) {
    match bloc {
        Bloc::Titre(niveau, ligne) => {
            let taille = match niveau {
                1 => 27.0,
                2 => 22.0,
                3 => 18.5,
                _ => 16.0,
            };
            afficher_ligne(ui, ligne, taille, true, rendu);
            if *niveau <= 2 {
                ui.separator();
            }
        }
        Bloc::Paragraphe(ligne) => afficher_ligne(ui, ligne, TAILLE_TEXTE, false, rendu),
        Bloc::Code(code) => {
            Frame::new()
                .fill(ui.visuals().text_edit_bg_color())
                .corner_radius(6)
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    egui::ScrollArea::horizontal().show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.add(egui::Label::new(RichText::new(code).monospace()).extend());
                    });
                });
        }
        Bloc::Citation(blocs) => {
            let reponse = Frame::new()
                .inner_margin(Margin { left: 16, right: 0, top: 2, bottom: 2 })
                .show(ui, |ui| {
                    ui.visuals_mut().override_text_color = Some(ui.visuals().weak_text_color());
                    afficher_blocs(ui, blocs, rendu);
                })
                .response;
            let barre = egui::Rect::from_min_size(
                reponse.rect.min + vec2(2.0, 0.0),
                vec2(4.0, reponse.rect.height()),
            );
            let couleur = ui.visuals().widgets.noninteractive.bg_stroke.color;
            ui.painter().rect_filled(barre, CornerRadius::same(2), couleur);
        }
        Bloc::Liste { debut, elements } => {
            for (i, element) in elements.iter().enumerate() {
                ui.push_id(i, |ui| afficher_element(ui, *debut, i, element, rendu));
            }
        }
        Bloc::Tableau { alignements, lignes } => afficher_tableau(ui, alignements, lignes, rendu),
        Bloc::Separateur => {
            ui.separator();
        }
    }
}

fn afficher_element(
    ui: &mut Ui,
    debut: Option<u64>,
    i: usize,
    element: &Element,
    rendu: &mut Rendu,
) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let puce = match debut {
            Some(debut) => format!("{}.", debut + i as u64),
            None => "•".to_owned(),
        };
        let largeur = if debut.is_some() { 30.0 } else { 20.0 };
        let hauteur = ui.text_style_height(&TextStyle::Body);
        ui.allocate_ui_with_layout(
            vec2(largeur, hauteur),
            Layout::right_to_left(Align::Min),
            |ui| {
                ui.set_min_width(largeur);
                match element.coche {
                    Some(coche) => dessiner_case(ui, coche),
                    None => {
                        ui.label(puce);
                    }
                }
            },
        );
        ui.vertical(|ui| afficher_blocs(ui, &element.blocs, rendu));
    });
}

/// Case d'une liste de tâches, non cliquable.
fn dessiner_case(ui: &mut Ui, coche: bool) {
    let hauteur = ui.text_style_height(&TextStyle::Body);
    let (zone, reponse) = ui.allocate_exact_size(vec2(14.0, hauteur), egui::Sense::hover());
    reponse.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, false, coche, ""));
    let case = egui::Rect::from_center_size(zone.center(), vec2(13.0, 13.0));
    let trait_ = Stroke::new(1.3, ui.visuals().text_color());
    ui.painter().rect_stroke(case, 3, trait_, egui::StrokeKind::Inside);
    if coche {
        let p = |x: f32, y: f32| case.min + vec2(x, y);
        ui.painter().line(vec![p(3.2, 6.8), p(5.6, 9.4), p(10.0, 3.8)], trait_);
    }
}

fn texte_mis_en_forme(texte: &str, style: &Style, taille: f32, en_gras: bool) -> RichText {
    let mut rendu = RichText::new(texte).size(taille);
    if style.gras || en_gras {
        rendu = rendu.family(gras()).strong();
    }
    if style.italique {
        rendu = rendu.italics();
    }
    if style.barre {
        rendu = rendu.strikethrough();
    }
    if style.code {
        rendu = rendu.code().size(taille * 0.93);
    }
    rendu
}

fn afficher_ligne(ui: &mut Ui, ligne: &Ligne, taille: f32, en_gras: bool, rendu: &mut Rendu) {
    // Une image occupe sa propre ligne ; le reste s'écoule normalement.
    for partie in ligne.chunk_by(|a, b| !est_coupure(a) && !est_coupure(b)) {
        match &partie[0] {
            Fragment::Image { source, description } => {
                afficher_image(ui, source, description, rendu.images);
            }
            // Le changement de partie suffit à passer à la ligne.
            Fragment::SautDeLigne => {}
            Fragment::Texte(..) => {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for fragment in partie {
                        let Fragment::Texte(style, texte) = fragment else { continue };
                        let texte = texte_mis_en_forme(texte, style, taille, en_gras);
                        match &style.lien {
                            Some(Lien::Adresse(lien)) if lien_autorise(lien) => {
                                ui.hyperlink_to(texte, lien).on_hover_text(lien);
                            }
                            Some(Lien::Page(titre)) => {
                                if lien_vers_page(ui, texte, titre, rendu.titres).clicked() {
                                    rendu.page_choisie = Some(titre.clone());
                                }
                            }
                            _ => {
                                ui.label(texte);
                            }
                        }
                    }
                });
            }
        }
    }
}

/// Le lien est rouge si la page n'existe pas encore.
fn lien_vers_page(
    ui: &mut Ui,
    texte: RichText,
    titre: &str,
    titres: &HashSet<String>,
) -> egui::Response {
    if titres.contains(&cle(titre)) {
        ui.link(texte).on_hover_text(titre)
    } else {
        let rouge = ui.visuals().error_fg_color;
        ui.link(texte.color(rouge))
            .on_hover_text(format!("« {titre} » n'existe pas encore. Cliquez pour créer la page."))
    }
}

fn est_coupure(fragment: &Fragment) -> bool {
    !matches!(fragment, Fragment::Texte(..))
}

/// Seuls les liens web et les adresses mail s'ouvrent : un lien vers un
/// programme ou un fichier du PC reste du simple texte.
fn lien_autorise(lien: &str) -> bool {
    let lien = lien.to_ascii_lowercase();
    ["http://", "https://", "mailto:"].iter().any(|debut| lien.starts_with(debut))
}

/// Chemin d'une image, si elle se trouve bien dans le dossier des images.
fn chemin_image(source: &str, images: &Path) -> Option<PathBuf> {
    nom_image(source).map(|nom| images.join(nom)).filter(|chemin| chemin.is_file())
}

/// Dimensions de l'image si elle dépasse ce que la carte graphique accepte :
/// l'afficher arrêterait l'application. Elles ne sont lues qu'une fois, tant que
/// le fichier ne change pas.
fn trop_grande(ui: &Ui, chemin: &Path) -> Option<(u32, u32)> {
    let infos = std::fs::metadata(chemin).ok()?;
    let id = Id::unique(("dimensions", chemin, infos.modified().ok(), infos.len()));
    let dimensions = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| {
        // D'après le contenu, comme egui, car l'extension est parfois fausse.
        // Une image illisible est laissée à egui, qui affiche l'erreur.
        let lecteur = ImageReader::open(chemin).and_then(ImageReader::with_guessed_format);
        let lues = lecteur.ok().and_then(|lecteur| lecteur.into_dimensions().ok());
        ui.data_mut(|d| d.insert_temp(id, lues));
        lues
    });
    let max = ui.input(|i| i.max_texture_side);
    dimensions.filter(|(largeur, hauteur)| (*largeur).max(*hauteur) as usize > max)
}

/// Nom d'une image du wiki, avec des « / » entre les dossiers. `None` si elle
/// se trouve ailleurs.
fn nom_image(source: &str) -> Option<String> {
    let source = source.replace("%20", " ").replace('\\', "/");
    if source.contains(':') {
        return None;
    }
    let mut parties = Vec::new();
    for partie in Path::new(&source).components() {
        match partie {
            Component::Normal(partie) => parties.push(partie.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!parties.is_empty()).then(|| parties.join("/"))
}

/// Adresse sous laquelle egui charge un fichier. Un chemin Windows a besoin
/// d'une barre de plus (`file:///C:\…`), sauf sur un partage réseau.
fn uri_fichier(chemin: &str) -> String {
    match chemin.strip_prefix(r"\\") {
        Some(partage) => format!("file://{partage}"),
        None if chemin.starts_with('/') => format!("file://{chemin}"),
        None => format!("file:///{chemin}"),
    }
}

fn afficher_image(ui: &mut Ui, source: &str, description: &str, images: &Path) {
    match chemin_image(source, images) {
        Some(chemin) if let Some((largeur, hauteur)) = trop_grande(ui, &chemin) => {
            let texte = format!("[Image trop grande : {source}, {largeur} × {hauteur} pixels]");
            ui.label(RichText::new(texte).weak().italics())
                .on_hover_text("La carte graphique de ce PC ne peut pas l'afficher. Réduisez-la.");
        }
        Some(chemin) => {
            ui.add(
                egui::Image::from_uri(uri_fichier(&chemin.display().to_string()))
                    .alt_text(description)
                    .fit_to_original_size(1.0)
                    .max_width(ui.available_width()),
            );
        }
        None => {
            ui.label(RichText::new(format!("[Image introuvable : {source}]")).weak().italics())
                .on_hover_text("Ajoutez l'image avec le bouton « Insérer une image ».");
        }
    }
}

fn afficher_tableau(
    ui: &mut Ui,
    alignements: &[Alignment],
    lignes: &[Vec<Ligne>],
    rendu: &mut Rendu,
) {
    const MARGE: f32 = 8.0;
    let colonnes = alignements.len();
    if colonnes == 0 {
        return;
    }

    // Largeur idéale de chaque colonne, réduite si le tableau ne tient pas.
    let mut largeurs = vec![30.0_f32; colonnes];
    for (l, ligne) in lignes.iter().enumerate() {
        for (largeur, cellule) in largeurs.iter_mut().zip(ligne) {
            *largeur = largeur.max(largeur_naturelle(ui, cellule, l == 0) + 2.0);
        }
    }
    let disponible = ui.available_width() - colonnes as f32 * 2.0 * MARGE - 2.0;
    repartir(&mut largeurs, disponible);

    let bordure = ui.visuals().widgets.noninteractive.bg_stroke;
    let total = largeurs.iter().sum::<f32>() + colonnes as f32 * 2.0 * MARGE;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        for (l, ligne) in lignes.iter().enumerate() {
            let fond = ui.painter().add(egui::Shape::Noop);
            let zone = ui
                .horizontal_top(|ui| {
                    for (c, cellule) in ligne.iter().enumerate().take(colonnes) {
                        let alignement = match alignements[c] {
                            Alignment::Center => Align::Center,
                            Alignment::Right => Align::Max,
                            _ => Align::Min,
                        };
                        Frame::new().inner_margin(Margin::symmetric(MARGE as i8, 5)).show(
                            ui,
                            |ui| {
                                ui.allocate_ui_with_layout(
                                    vec2(largeurs[c], 0.0),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.set_width(largeurs[c]);
                                        let marge =
                                            largeurs[c] - largeur_naturelle(ui, cellule, l == 0);
                                        let decalage = match alignement {
                                            Align::Min => 0.0,
                                            Align::Center => marge / 2.0,
                                            Align::Max => marge - 1.0,
                                        };
                                        ui.horizontal_top(|ui| {
                                            if decalage > 0.0 {
                                                ui.add_space(decalage);
                                            }
                                            ui.vertical(|ui| {
                                                afficher_ligne(
                                                    ui,
                                                    cellule,
                                                    TAILLE_TEXTE,
                                                    l == 0,
                                                    rendu,
                                                );
                                            });
                                        });
                                    },
                                );
                            },
                        );
                    }
                })
                .response
                .rect;
            let zone = egui::Rect::from_min_size(zone.min, vec2(total, zone.height()));
            let couleur = if l == 0 { ui.visuals().faint_bg_color } else { Color32::TRANSPARENT };
            ui.painter().set(fond, egui::Shape::rect_filled(zone, 0, couleur));
            ui.painter().rect_stroke(zone, 0, bordure, egui::StrokeKind::Middle);
            let mut x = zone.left();
            for largeur in &largeurs[..colonnes - 1] {
                x += largeur + 2.0 * MARGE;
                ui.painter().vline(x, zone.y_range(), bordure);
            }
        }
    });
}

fn largeur_naturelle(ui: &Ui, ligne: &Ligne, en_gras: bool) -> f32 {
    ligne
        .iter()
        .map(|fragment| match fragment {
            Fragment::Texte(style, texte) => {
                let famille = match style {
                    Style { code: true, .. } => FontFamily::Monospace,
                    Style { gras: true, .. } => gras(),
                    _ if en_gras => gras(),
                    _ => FontFamily::Proportional,
                };
                let police = FontId::new(TAILLE_TEXTE, famille);
                let mise_en_page = |f: &mut egui::epaint::text::FontsView<'_>| {
                    f.layout_no_wrap(texte.clone(), police, Color32::WHITE).size().x
                };
                ui.fonts_mut(mise_en_page)
            }
            Fragment::Image { .. } => 160.0,
            Fragment::SautDeLigne => 0.0,
        })
        .sum()
}

/// Réduit les colonnes les plus larges jusqu'à ce que l'ensemble tienne.
fn repartir(largeurs: &mut [f32], disponible: f32) {
    let mut triees = largeurs.to_vec();
    triees.sort_by(f32::total_cmp);
    let mut reste = disponible.max(0.0);
    for (i, &largeur) in triees.iter().enumerate() {
        let part = reste / (triees.len() - i) as f32;
        if largeur > part {
            // Toutes les colonnes suivantes sont au moins aussi larges.
            for l in largeurs.iter_mut() {
                *l = l.min(part.max(30.0));
            }
            return;
        }
        reste -= largeur;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocs(source: &str) -> Vec<Bloc> {
        Document::analyser(source).0
    }

    fn texte(t: &str) -> Fragment {
        Fragment::Texte(Style::default(), t.into())
    }

    #[test]
    fn mise_en_forme_imbriquee() {
        let gras = Style { gras: true, ..Default::default() };
        let gras_italique = Style { italique: true, ..gras.clone() };
        assert_eq!(
            blocs("a **b *c* d** e"),
            [Bloc::Paragraphe(vec![
                texte("a "),
                Fragment::Texte(gras.clone(), "b ".into()),
                Fragment::Texte(gras_italique, "c".into()),
                Fragment::Texte(gras, " d".into()),
                texte(" e"),
            ])]
        );
    }

    #[test]
    fn listes_imbriquees_et_taches() {
        let b = blocs("- [x] fait\n- [ ] à faire\n  1. sous\n  2. liste\n\nfin");
        let Bloc::Liste { debut: None, elements } = &b[0] else { panic!("{b:?}") };
        assert_eq!(elements[0].coche, Some(true));
        assert_eq!(elements[0].blocs, [Bloc::Paragraphe(vec![texte("fait")])]);
        assert_eq!(elements[1].coche, Some(false));
        let Bloc::Liste { debut: Some(1), elements } = &elements[1].blocs[1] else {
            panic!("{b:?}")
        };
        assert_eq!(elements.len(), 2);
        assert_eq!(b[1], Bloc::Paragraphe(vec![texte("fin")]));
    }

    #[test]
    fn tableau_puis_suite() {
        let b = blocs(
            "| A | B |\n|---|--:|\n| 1 | **2** |\n| 3 | 4 |\n\n> cité\n\n```rust\nfn x() {}\n```\n\n---",
        );
        let Bloc::Tableau { alignements, lignes } = &b[0] else { panic!("{b:?}") };
        assert_eq!(alignements, &[Alignment::None, Alignment::Right]);
        assert_eq!(lignes.len(), 3);
        assert_eq!(lignes[2], [vec![texte("3")], vec![texte("4")]]);
        assert_eq!(b[1], Bloc::Citation(vec![Bloc::Paragraphe(vec![texte("cité")])]));
        assert_eq!(b[2], Bloc::Code("fn x() {}".into()));
        assert_eq!(b[3], Bloc::Separateur);
    }

    #[test]
    fn le_html_reste_visible() {
        assert_eq!(blocs("<b>x</b>"), [Bloc::Paragraphe(vec![texte("<b>x</b>")])]);
        assert_eq!(blocs("<div>\nx\n</div>"), [Bloc::Paragraphe(vec![texte("<div>\nx\n</div>")])]);
    }

    #[test]
    fn texte_brut_sans_syntaxe() {
        assert_eq!(
            texte_brut(
                "# Titre\n\nUn **mot**, [lien](http://x.fr)\nsuite\n\n- a\n- b\n\n|x|y|\n|-|-|\n|1|2|"
            ),
            "Titre Un mot, lien suite a b x y 1 2"
        );
    }

    #[test]
    fn liens_entre_pages() {
        let lien = |titre: &str, t: &str| {
            let lien = Some(Lien::Page(titre.into()));
            Fragment::Texte(Style { lien, ..Default::default() }, t.into())
        };
        assert_eq!(
            blocs("Voir [[Été 2026]] et [[ Été  2026 |l'été]]."),
            [Bloc::Paragraphe(vec![
                texte("Voir "),
                lien("Été 2026", "Été 2026"),
                texte(" et "),
                lien("Été 2026", "l'été"),
                texte("."),
            ])]
        );
        assert_eq!(
            blocs("[[Projet [v2] ]]"),
            [Bloc::Paragraphe(vec![lien("Projet [v2]", "Projet [v2] ")])]
        );
        assert_eq!(
            blocs("[[A_b_ *c* & d]]"),
            [Bloc::Paragraphe(vec![lien("A_b_ *c* & d", "A_b_ *c* & d")])]
        );
        assert_eq!(texte_brut("a [[Page|b]] [[c]]"), "a b c");

        let source = "- [[Été]]\n- **[[ETE|x]]**\n\n|a|\n|-|\n|[[Cœur]]|\n\n\
                      `[[code]]` \\[[non]] [[]] [web](http://x.fr)\n\n```\n[[bloc]]\n```";
        assert_eq!(pages_liees(source), HashSet::from(["ete".into(), "coeur".into()]));
    }

    #[test]
    fn liens_renommes() {
        let renommer = |source: &str, titre: &str| renommer_liens(source, "ete", titre);
        assert_eq!(
            renommer(
                "é [[Été]], [[ ETE |l'[été]]] **[[ete|]]** [[Été 2]] Été\n\n|a|\n|-|\n|[[Été]]|\n\n\
                 `[[Été]]` \\[[Été]] [Été](Été)\n\n```\n[[Été]]\n```\n- [[Été]]",
                "L'hiver 🦀"
            )
            .unwrap(),
            "é [[L'hiver 🦀]], [[L'hiver 🦀|l'[été]]] **[[L'hiver 🦀|]]** [[Été 2]] Été\n\n|a|\n|-|\n\
             |[[L'hiver 🦀]]|\n\n`[[Été]]` \\[[Été]] [Été](Été)\n\n```\n[[Été]]\n```\n- [[L'hiver 🦀]]"
        );
        assert_eq!(renommer("[[Autre]] Été", "Hiver"), None);
        // Un titre qui finit par « ] » demande une espace.
        assert_eq!(renommer("[[Été]]", "Projet [v2]").unwrap(), "[[Projet [v2] ]]");
        assert_eq!(renommer("[[Été|x]]", "Projet [v2]").unwrap(), "[[Projet [v2] |x]]");
        // Mieux vaut garder l'ancien lien que d'en écrire un qui mène ailleurs.
        for titre in ["Hiver | neige", "a]] b", "a [[b", "`"] {
            assert_eq!(renommer("[[Été]] `x`", titre), None, "{titre}");
        }
    }

    #[test]
    fn plusieurs_liens_corriges_a_la_fois() {
        let nouveau = |cle: &str| match cle {
            "a" => Some("A (importée)"),
            "a (importee)" => Some("A (importée) (importée)"),
            _ => None,
        };
        assert_eq!(
            corriger_liens("[[A]] [[A (importée)|x]] [[B]]", nouveau).unwrap(),
            "[[A (importée)]] [[A (importée) (importée)|x]] [[B]]"
        );
        assert_eq!(corriger_liens("[[B]]", nouveau), None);
    }

    #[test]
    fn images_corrigees() {
        let nouveau = |nom: &str| {
            let ancien = ["chat.png", "mon chat.png", "a/b.png"].contains(&&*nom.to_lowercase());
            ancien
                .then(|| nom.replace(".png", " (importée).png").replace(".PNG", " (importée).PNG"))
        };
        let corriger = |source: &str| corriger_images(source, nouveau);
        assert_eq!(
            corriger(
                "![chat.png](chat.png \"chat.png\") é ![](Chat.PNG) ![](chien.png)\n\n\
                 - ![](<mon chat.png>) ![x](mon%20chat.png) ![](./a/b.png)\n\n\
                 `![](chat.png)` [lien](chat.png) ![](https://x.fr/chat.png)"
            ),
            (
                "![chat.png](chat%20(importée).png \"chat.png\") é ![](Chat%20(importée).PNG) \
                 ![](chien.png)\n\n- ![](<mon%20chat%20(importée).png>) \
                 ![x](mon%20chat%20(importée).png) ![](a/b%20(importée).png)\n\n\
                 `![](chat.png)` [lien](chat.png) ![](https://x.fr/chat.png)"
                    .to_owned(),
                false
            )
        );
        assert_eq!(images(&corriger("![](chat.png)").0), ["chat (importée).png".into()].into());
        // L'adresse est écrite plus loin : la page reste telle quelle.
        let note = "![x][n] ![](chat.png)\n\n[n]: chat.png";
        assert_eq!(
            corriger(note),
            ("![x][n] ![](chat%20(importée).png)\n\n[n]: chat.png".into(), true)
        );
    }

    #[test]
    fn image_trop_grande() {
        let dossier = tempfile::tempdir().unwrap();
        let chemin = dossier.path().join("a.png");
        let ctx = egui::Context::default();
        let essayer = |largeur| {
            image::GrayImage::new(largeur, 1).save(&chemin).unwrap();
            let entree = egui::RawInput { max_texture_side: Some(4096), ..Default::default() };
            let mut resultat = None;
            let mut sortie = ctx.run_ui(entree, |ui| resultat = trop_grande(ui, &chemin));
            sortie.textures_delta.clear();
            resultat
        };
        assert_eq!(essayer(4096), None);
        assert_eq!(essayer(5000), Some((5000, 1)));
    }

    #[test]
    fn liens_et_images_restreints() {
        assert!(lien_autorise("https://exemple.fr"));
        assert!(!lien_autorise("file:///C:/Windows/System32/calc.exe"));
        assert!(!lien_autorise("C:\\programme.exe"));

        let dossier = tempfile::tempdir().unwrap();
        let images = dossier.path().join("images");
        std::fs::create_dir(&images).unwrap();
        std::fs::write(images.join("ma photo.png"), "").unwrap();
        std::fs::write(dossier.path().join("secret.png"), "").unwrap();
        assert!(chemin_image("ma%20photo.png", &images).is_some());
        assert!(chemin_image("../secret.png", &images).is_none());
        assert!(chemin_image("absente.png", &images).is_none());
        assert!(chemin_image("https://x.fr/a.png", &images).is_none());
    }

    #[test]
    fn images_du_texte() {
        let source = "![](b.png) ![x](./sous%20dossier\\a.png)\n\n![](b.png) `![](c.png)`\n\n\
                      ![](https://x.fr/d.png) ![](../e.png) [f](f.png)";
        assert_eq!(images(source).into_iter().collect::<Vec<_>>(), ["b.png", "sous dossier/a.png"]);
    }

    #[test]
    fn adresses_des_images() {
        assert_eq!(uri_fichier("/home/a.png"), "file:///home/a.png");
        assert_eq!(uri_fichier(r"C:\wiki\a.png"), r"file:///C:\wiki\a.png");
        assert_eq!(uri_fichier(r"\\nas\wiki\a.png"), r"file://nas\wiki\a.png");
    }

    #[test]
    fn colonnes_reparties() {
        let mut l = vec![50.0, 400.0, 300.0];
        repartir(&mut l, 1000.0);
        assert_eq!(l, [50.0, 400.0, 300.0]);
        repartir(&mut l, 450.0);
        assert_eq!(l, [50.0, 200.0, 200.0]);
    }
}

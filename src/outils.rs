//! Barres d'outils de l'éditeur : boutons et mise en forme du texte sélectionné.
//!
//! Les positions dans le texte sont en octets. Un outil déjà appliqué à la
//! sélection est retiré.

use std::{
    f32::consts::{FRAC_PI_2, FRAC_PI_4, PI},
    ops::Range,
};

use eframe::egui::{
    Align2, Area, Button, Color32, Context, FontId, Frame, Id, IntoAtoms, Order, Painter, Rangef,
    Rect, Response, RichText, Role, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
    vec2,
};
use pulldown_cmark::{CodeBlockKind, Event, LinkType, Tag};

use crate::{apparence::gras, markdown::evenements};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outil {
    /// Niveau du titre, ou 0 pour revenir à du texte normal.
    Titre(usize),
    Gras,
    Italique,
    Barre,
    Puces,
    Numeros,
    Taches,
    Citation,
    Code,
    Lien,
    /// Lien vers une autre page du wiki.
    LienPage,
    Tableau,
    Separateur,
}

/// Modifie le texte et renvoie la nouvelle sélection.
fn appliquer(outil: Outil, texte: &mut String, selection: Range<usize>) -> Range<usize> {
    match outil {
        Outil::Titre(_) | Outil::Puces | Outil::Numeros | Outil::Taches => {
            marquer_lignes(outil, texte, selection)
        }
        Outil::Citation => citer(texte, selection),
        Outil::Gras => styler(outil, "**", "texte en gras", texte, selection),
        Outil::Italique => styler(outil, "*", "texte en italique", texte, selection),
        Outil::Barre => styler(outil, "~~", "texte barré", texte, selection),
        Outil::Code => coder(texte, selection),
        Outil::Lien | Outil::LienPage => lier(outil, texte, selection),
        Outil::Tableau => {
            let tableau = "| Colonne 1 | Colonne 2 |\n\
                           | --------- | --------- |\n\
                           | texte     | texte     |\n\
                           | texte     | texte     |";
            let debut = inserer_bloc(texte, &selection, tableau).start + 2;
            debut..debut + "Colonne 1".len()
        }
        Outil::Separateur => inserer_puis_continuer(texte, &selection, "---"),
    }
}

// ----------------------------------------------------------- Modifications

/// Remplacements à faire dans le texte, du premier au dernier.
#[derive(Default)]
struct Retouches(Vec<(Range<usize>, String)>);

impl Retouches {
    fn ajouter(&mut self, plage: Range<usize>, nouveau: impl Into<String>) {
        self.0.push((plage, nouveau.into()));
    }

    /// Ce que devient une position du texte d'origine. Si du texte est inséré
    /// juste à cet endroit, `apres` indique de quel côté se placer.
    fn deplacer(&self, position: usize, apres: bool) -> usize {
        let (mut ajoute, mut retire) = (0, 0);
        let mut nouvelle = position;
        for (plage, nouveau) in &self.0 {
            if position < plage.start {
                break;
            }
            let debut = plage.start + ajoute - retire;
            ajoute += nouveau.len();
            retire += plage.len();
            let depasse = position > plage.end || (position == plage.end && !plage.is_empty());
            nouvelle = if depasse {
                position + ajoute - retire
            } else if apres {
                debut + nouveau.len()
            } else {
                debut
            };
        }
        nouvelle
    }

    /// Fait les remplacements et renvoie la nouvelle sélection.
    fn terminer(mut self, texte: &mut String, selection: Range<usize>) -> Range<usize> {
        self.0.sort_by_key(|(plage, _)| plage.start);
        let debut = self.deplacer(selection.start, true);
        let fin = self.deplacer(selection.end, selection.is_empty());
        for (plage, nouveau) in self.0.into_iter().rev() {
            texte.replace_range(plage, &nouveau);
        }
        debut..fin.max(debut)
    }
}

// ------------------------------------------------------------------ Lignes

/// Lignes touchées par la sélection, sans leur retour à la ligne.
fn lignes(texte: &str, selection: &Range<usize>) -> Vec<Range<usize>> {
    let mut debut = texte[..selection.start].rfind('\n').map_or(0, |i| i + 1);
    let mut lignes = Vec::new();
    loop {
        let fin = texte[debut..].find('\n').map_or(texte.len(), |i| debut + i);
        lignes.push(debut..fin);
        debut = fin + 1;
        // Une sélection qui s'arrête au début d'une ligne ne la contient pas.
        if debut >= selection.end {
            return lignes;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Marque {
    Titre(usize),
    Puce,
    Numero(u32),
    Tache,
}

/// Début d'une ligne, avant son texte : `> `, espaces, puis `- `, `## `…
#[derive(Debug, PartialEq)]
struct Prefixe {
    citation: usize,
    retrait: usize,
    marque: Option<Marque>,
    longueur: usize,
}

/// Longueur du premier niveau de citation de la ligne.
fn premiere_citation(ligne: &str) -> Option<usize> {
    let suite = ligne.trim_start_matches(' ').strip_prefix('>')?;
    Some(ligne.len() - suite.strip_prefix(' ').unwrap_or(suite).len())
}

fn prefixe(ligne: &str) -> Prefixe {
    let mut citation = 0;
    while let Some(longueur) = premiere_citation(&ligne[citation..]) {
        citation += longueur;
    }
    let contenu = ligne[citation..].trim_start();
    let retrait = ligne.len() - contenu.len();
    let (marque, longueur) = match lire_marque(contenu) {
        Some((marque, longueur)) => (Some(marque), retrait + longueur),
        None => (None, retrait),
    };
    Prefixe { citation, retrait, marque, longueur }
}

/// Reconnaît la marque au début du texte et donne sa longueur.
fn lire_marque(contenu: &str) -> Option<(Marque, usize)> {
    let (mot, suite) = contenu.split_once(' ').unwrap_or((contenu, ""));
    let longueur = contenu.len() - suite.len();
    if (1..=6).contains(&mot.len()) && mot.bytes().all(|o| o == b'#') {
        return Some((Marque::Titre(mot.len()), longueur));
    }
    if ["-", "*", "+"].contains(&mot) {
        let case = ["[ ]", "[x]", "[X]"].iter().find_map(|case| suite.strip_prefix(case));
        return Some(match case {
            Some("") => (Marque::Tache, contenu.len()),
            Some(suite) if suite.starts_with(' ') => {
                (Marque::Tache, contenu.len() - suite.len() + 1)
            }
            _ => (Marque::Puce, longueur),
        });
    }
    let numero = mot.strip_suffix(['.', ')'])?;
    let valide = (1..=9).contains(&numero.len()) && numero.bytes().all(|o| o.is_ascii_digit());
    valide.then(|| (Marque::Numero(numero.parse().unwrap_or(1)), longueur))
}

/// Titres et listes : une ligne ne peut avoir qu'une seule de ces marques.
fn marquer_lignes(outil: Outil, texte: &mut String, selection: Range<usize>) -> Range<usize> {
    let mut lignes: Vec<_> = lignes(texte, &selection)
        .into_iter()
        .map(|ligne| (ligne.start, prefixe(&texte[ligne.clone()]), ligne))
        .collect();
    // Les lignes vides ne comptent que s'il n'y a rien d'autre.
    let est_remplie = |(_, prefixe, ligne): &(usize, Prefixe, Range<usize>)| {
        prefixe.marque.is_some() || prefixe.longueur < ligne.len()
    };
    if lignes.iter().any(est_remplie) {
        lignes.retain(est_remplie);
    }

    let deja = lignes.iter().all(|(_, prefixe, _)| match outil {
        Outil::Titre(niveau) => prefixe.marque == Some(Marque::Titre(niveau)),
        Outil::Puces => prefixe.marque == Some(Marque::Puce),
        Outil::Taches => prefixe.marque == Some(Marque::Tache),
        _ => matches!(prefixe.marque, Some(Marque::Numero(_))),
    });
    // Continue la liste numérotée qui se trouve juste au-dessus.
    let mut numero = 1;
    if let Some((debut, premier, _)) = lignes.first()
        && let Some(precedente) = texte[..*debut].strip_suffix('\n')
        && let ligne = &precedente[precedente.rfind('\n').map_or(0, |i| i + 1)..]
        && let Prefixe { marque: Some(Marque::Numero(n)), retrait, .. } = prefixe(ligne)
        && retrait == premier.retrait
    {
        numero = n + 1;
    }

    let mut retouches = Retouches::default();
    for (debut, prefixe, _) in lignes {
        let marque = match outil {
            _ if deja => String::new(),
            Outil::Titre(0) => String::new(),
            Outil::Titre(niveau) => format!("{} ", "#".repeat(niveau)),
            Outil::Puces => "- ".to_owned(),
            Outil::Taches => "- [ ] ".to_owned(),
            _ => format!("{numero}. "),
        };
        numero += 1;
        // Seule une liste garde son retrait : ailleurs, il en ferait du code.
        let garde_retrait = !deja && !matches!(outil, Outil::Titre(_));
        let remplace = if garde_retrait { prefixe.retrait } else { prefixe.citation };
        retouches.ajouter(debut + remplace..debut + prefixe.longueur, marque);
    }
    retouches.terminer(texte, selection)
}

fn citer(texte: &mut String, selection: Range<usize>) -> Range<usize> {
    let lignes = lignes(texte, &selection);
    let est_vide = |ligne: &Range<usize>| texte[ligne.clone()].trim().is_empty();
    let deja = !lignes.iter().all(est_vide)
        && lignes
            .iter()
            .filter(|ligne| !est_vide(ligne))
            .all(|ligne| premiere_citation(&texte[(*ligne).clone()]).is_some());

    let mut retouches = Retouches::default();
    for ligne in lignes {
        if deja {
            let longueur = premiere_citation(&texte[ligne.clone()]).unwrap_or(0);
            retouches.ajouter(ligne.start..ligne.start + longueur, "");
        } else {
            // Les lignes vides aussi, pour ne faire qu'une seule citation.
            retouches.ajouter(ligne.start..ligne.start, "> ");
        }
    }
    retouches.terminer(texte, selection)
}

/// Insère un bloc entouré de lignes vides, sur la ligne du curseur si elle est
/// vide ou juste après. Renvoie la place du bloc.
fn inserer_bloc(texte: &mut String, selection: &Range<usize>, bloc: &str) -> Range<usize> {
    let ligne = lignes(texte, selection).pop().unwrap_or_default();
    let vide = texte[ligne.clone()].trim().is_empty();
    let place = if vide { ligne } else { ligne.end..ligne.end };

    let sauts = |blancs: &str| 2_usize.saturating_sub(blancs.matches('\n').count());
    let (avant, apres) = (&texte[..place.start], &texte[place.end..]);
    let sauts_avant = match avant.trim_end() {
        "" => 0,
        contenu => sauts(&avant[contenu.len()..]),
    };
    let sauts_apres = sauts(&apres[..apres.len() - apres.trim_start().len()]);

    let nouveau = format!("{}{bloc}{}", "\n".repeat(sauts_avant), "\n".repeat(sauts_apres));
    let debut = place.start + sauts_avant;
    texte.replace_range(place, &nouveau);
    debut..debut + bloc.len()
}

/// Insère un bloc et place le curseur après la ligne vide qui le suit.
fn inserer_puis_continuer(
    texte: &mut String,
    selection: &Range<usize>,
    bloc: &str,
) -> Range<usize> {
    let fin = inserer_bloc(texte, selection, bloc).end;
    let suite = texte[fin..].match_indices('\n').nth(1).map_or(texte.len(), |(i, _)| fin + i + 1);
    suite..suite
}

// ------------------------------------------------------- Dans une ligne

/// Passage du texte déjà mis en forme.
struct Passage {
    /// L'outil qui le produit ; aucun pour une image.
    outil: Option<Outil>,
    /// Avec ses marques, par exemple `**mot**`.
    plage: Range<usize>,
    /// Sans ses marques. Pour un lien, son texte ; vide si rien n'est modifiable.
    interieur: Range<usize>,
}

fn passages(texte: &str) -> Vec<Passage> {
    let passage = |(evenement, plage): (Event, Range<usize>)| {
        let source = &texte[plage.clone()];
        let serie = |c: char| source.len() - source.trim_start_matches(c).len();
        let (outil, marque) = match evenement {
            Event::Start(Tag::Strong) => (Outil::Gras, 2),
            Event::Start(Tag::Emphasis) => (Outil::Italique, 1),
            Event::Start(Tag::Strikethrough) => (Outil::Barre, serie('~')),
            Event::Code(_) => (Outil::Code, serie('`')),
            Event::Start(Tag::Link { link_type: LinkType::WikiLink { has_pothole }, .. }) => {
                // Sans texte à part, `[[Titre]]` n'a rien à mettre en forme.
                let texte = source.find('|').filter(|_| has_pothole);
                let interieur = match texte {
                    Some(barre) => plage.start + barre + 1..plage.end - 2,
                    None => plage.start..plage.start,
                };
                return Some(Passage { outil: Some(Outil::LienPage), plage, interieur });
            }
            Event::Start(Tag::Link { .. }) => {
                let fin = source.rfind("](").unwrap_or(0);
                let interieur = plage.start + fin.min(1)..plage.start + fin;
                return Some(Passage { outil: Some(Outil::Lien), plage, interieur });
            }
            Event::Start(Tag::Image { .. }) => {
                let interieur = plage.start..plage.start;
                return Some(Passage { outil: None, plage, interieur });
            }
            _ => return None,
        };
        let interieur = plage.start + marque..plage.end - marque;
        Some(Passage { outil: Some(outil), plage, interieur })
    };
    evenements(texte).into_offset_iter().filter_map(passage).collect()
}

fn contient(grande: &Range<usize>, petite: &Range<usize>) -> bool {
    grande.start <= petite.start && petite.end <= grande.end
}

/// Ce que la sélection contient sur chaque ligne, sans les espaces autour ni
/// les marques de liste ou de titre : le Markdown ne met pas en forme au-delà.
fn morceaux(texte: &str, selection: &Range<usize>) -> Vec<Range<usize>> {
    let morceau = |ligne: Range<usize>| {
        let debut = ligne.start + prefixe(&texte[ligne.clone()]).longueur;
        let debut = debut.max(selection.start);
        let contenu = texte.get(debut..ligne.end.min(selection.end))?;
        let debut = debut + contenu.len() - contenu.trim_start().len();
        let fin = debut + contenu.trim().len();
        (debut < fin).then_some(debut..fin)
    };
    lignes(texte, selection).into_iter().filter_map(morceau).collect()
}

/// Le mot dans lequel se trouve le curseur, s'il n'est pas à son bord.
fn mot_autour(texte: &str, position: usize) -> Option<Range<usize>> {
    let (avant, apres) = texte.split_at(position);
    let debut = avant.trim_end_matches(char::is_alphanumeric).len();
    let fin = texte.len() - apres.trim_start_matches(char::is_alphanumeric).len();
    (debut < position && position < fin).then_some(debut..fin)
}

/// Agrandit le morceau pour ne pas couper un passage déjà mis en forme, et
/// pour absorber ceux du même outil qui le touchent. Deux liens voisins, eux,
/// restent distincts.
fn etendre(mut morceau: Range<usize>, outil: Outil, passages: &[Passage]) -> Range<usize> {
    loop {
        let avant = morceau.clone();
        for Passage { outil: autre, plage, interieur } in passages {
            let touche = morceau.start <= plage.end && plage.start <= morceau.end;
            let chevauche = morceau.start < plage.end && plage.start < morceau.end;
            // Dans du code, les marques s'afficheraient telles quelles.
            let dedans = *autre != Some(Outil::Code) && contient(interieur, &morceau);
            let absorbe = touche && *autre == Some(outil) && !est_lien(*autre);
            if absorbe || (chevauche && !dedans) {
                morceau = morceau.start.min(plage.start)..morceau.end.max(plage.end);
            }
        }
        if morceau == avant {
            return morceau;
        }
    }
}

fn styler(
    outil: Outil,
    marque: &str,
    exemple: &str,
    texte: &mut String,
    selection: Range<usize>,
) -> Range<usize> {
    let mut passages = passages(texte);
    let mut morceaux = morceaux(texte, &selection);
    let selection = match (morceaux.first(), morceaux.last()) {
        (Some(premier), Some(dernier)) => premier.start..dernier.end,
        _ => selection.end..selection.end,
    };

    if selection.is_empty() {
        let position = selection.start;
        if let Some(sortie) = sortir(outil, marque, texte, position) {
            return sortie..sortie;
        }
        let du_style = |p: &&Passage| p.outil == Some(outil);
        if let Some(passage) = passages.iter().filter(du_style).find(|p| p.plage.end == position) {
            return passage.interieur.end..passage.interieur.end;
        }
        if passages.iter().filter(du_style).any(|p| contient(&p.plage, &selection)) {
            morceaux.push(selection.clone());
        } else if let Some(mot) = mot_autour(texte, position) {
            morceaux.push(mot);
        } else {
            texte.insert_str(position, &format!("{marque}{exemple}{marque}"));
            let debut = position + marque.len();
            return debut..debut + exemple.len();
        }
    }

    let style = |morceau: &Range<usize>| {
        passages.iter().any(|p| p.outil == Some(outil) && contient(&p.plage, morceau))
    };
    let mut retouches = Retouches::default();
    if morceaux.iter().all(style) {
        passages.retain(|p| {
            p.outil == Some(outil) && morceaux.iter().any(|morceau| contient(&p.plage, morceau))
        });
        for Passage { plage, interieur, .. } in passages {
            retouches.ajouter(plage.start..interieur.start, "");
            retouches.ajouter(interieur.end..plage.end, "");
        }
        return retouches.terminer(texte, selection);
    }

    let mut etendus: Vec<Range<usize>> = Vec::new();
    for morceau in morceaux {
        let etendu = etendre(morceau, outil, &passages);
        match etendus.last_mut() {
            Some(dernier) if etendu.start <= dernier.end => {
                dernier.end = dernier.end.max(etendu.end)
            }
            _ => etendus.push(etendu),
        }
    }
    for etendu in etendus {
        retouches.ajouter(etendu.start..etendu.start, marque);
        for passage in &passages {
            if passage.outil == Some(outil) && contient(&etendu, &passage.plage) {
                retouches.ajouter(passage.plage.start..passage.interieur.start, "");
                retouches.ajouter(passage.interieur.end..passage.plage.end, "");
            }
        }
        retouches.ajouter(etendu.end..etendu.end, marque);
    }
    retouches.terminer(texte, selection)
}

/// Curseur juste avant la marque de fin : passe après elle, pour continuer à
/// écrire normalement. Les espaces déjà tapés sortent aussi, sinon la mise en
/// forme ne serait pas reconnue.
fn sortir(outil: Outil, marque: &str, texte: &mut String, position: usize) -> Option<usize> {
    if !texte[position..].starts_with(marque) {
        return None;
    }
    let contenu = texte[..position].trim_end_matches(' ').len();
    let sortie = position + marque.len();
    let espaces = " ".repeat(position - contenu);
    let mut essai = texte.clone();
    essai.replace_range(contenu..sortie, &format!("{marque}{espaces}"));
    let reconnu = passages(&essai)
        .iter()
        .any(|p| p.outil == Some(outil) && p.plage.end == contenu + marque.len());
    reconnu.then(|| {
        *texte = essai;
        sortie
    })
}

/// Code dans une ligne, ou bloc de code pour plusieurs lignes.
fn coder(texte: &mut String, selection: Range<usize>) -> Range<usize> {
    let mut retouches = Retouches::default();
    let bloc = evenements(texte).into_offset_iter().find_map(|(evenement, plage)| {
        let cloture = matches!(evenement, Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))));
        (cloture && contient(&plage, &selection)).then_some(plage)
    });
    if let Some(bloc) = bloc {
        // Retire la première ligne et, si elle ferme le bloc, la dernière.
        let bloc = bloc.start..bloc.start + texte[bloc].trim_end().len();
        let lignes = lignes(texte, &bloc);
        let (premiere, derniere) = (&lignes[0], &lignes[lignes.len() - 1]);
        let fin = texte[derniere.clone()].trim_start_matches([' ', '>']);
        let ferme = lignes.len() > 1 && (fin.starts_with("```") || fin.starts_with("~~~"));
        retouches.ajouter(premiere.start..(premiere.end + 1).min(texte.len()), "");
        if ferme && lignes.len() > 2 {
            retouches.ajouter(derniere.start - 1..derniere.end, "");
        } else if ferme {
            retouches.ajouter(derniere.clone(), "");
        }
        return retouches.terminer(texte, selection);
    }

    let lignes = lignes(texte, &selection);
    if lignes.len() == 1 {
        return styler(Outil::Code, "`", "code", texte, selection);
    }
    let contenu = lignes[0].start..lignes[lignes.len() - 1].end;
    retouches.ajouter(contenu.start..contenu.start, "```\n");
    retouches.ajouter(contenu.end..contenu.end, "\n```");
    retouches.terminer(texte, contenu)
}

fn est_lien(outil: Option<Outil>) -> bool {
    matches!(outil, Some(Outil::Lien | Outil::LienPage))
}

/// Lien vers une adresse ou une page.
fn lier(outil: Outil, texte: &mut String, selection: Range<usize>) -> Range<usize> {
    const EXEMPLE: &str = "texte du lien";
    let passages = passages(texte);
    // Dans un lien, choisit son adresse ou sa page pour en changer.
    for Passage { outil: autre, plage, interieur } in &passages {
        let au_bord = selection.is_empty() && [plage.start, plage.end].contains(&selection.start);
        if est_lien(*autre) && contient(plage, &selection) && !au_bord {
            if *autre == Some(Outil::LienPage) {
                let fin = if interieur.is_empty() { plage.end - 2 } else { interieur.start - 1 };
                return plage.start + 2..fin;
            }
            // Une adresse seule s'écrit `<https://…>`.
            let seule = interieur.start == plage.start;
            let debut = if seule { plage.start + 1 } else { interieur.end + 2 };
            return debut..plage.end - 1;
        }
    }

    let morceau = morceaux(texte, &selection)
        .into_iter()
        .next()
        .or_else(|| mot_autour(texte, selection.end))
        .map(|morceau| etendre(morceau, outil, &passages))
        .unwrap_or(selection.end..selection.end);
    let contenu = &texte[morceau.clone()];
    let est_adresse = !contenu.contains(char::is_whitespace)
        && ["http://", "https://", "mailto:"].iter().any(|debut| contenu.starts_with(debut));
    let (lien, choisi) = if outil == Outil::LienPage {
        let titre = if contenu.is_empty() { "Titre de la page" } else { contenu };
        (format!("[[{titre}]]"), 2..2 + titre.len())
    } else if est_adresse {
        (format!("[{EXEMPLE}]({contenu})"), 1..1 + EXEMPLE.len())
    } else if contenu.is_empty() {
        (format!("[{EXEMPLE}](https://)"), 1..1 + EXEMPLE.len())
    } else {
        let adresse = contenu.len() + 3;
        (format!("[{contenu}](https://)"), adresse..adresse + "https://".len())
    };
    let debut = morceau.start;
    texte.replace_range(morceau, &lien);
    debut + choisi.start..debut + choisi.end
}

// ------------------------------------------------------------- Affichage

/// Applique l'outil au texte d'un champ de saisie et renvoie où y placer le
/// curseur. Sans curseur au départ, l'outil s'applique à la fin du texte.
pub fn appliquer_au_champ(
    ctx: &Context,
    champ: Id,
    texte: &mut String,
    curseur: Option<CCursorRange>,
    outil: Outil,
) -> CCursorRange {
    modifier_le_champ(ctx, champ, texte, curseur, |t, selection| appliquer(outil, t, selection))
}

/// Insère des images, déjà en Markdown, après la ligne du curseur.
pub fn inserer_images(
    ctx: &Context,
    champ: Id,
    texte: &mut String,
    curseur: Option<CCursorRange>,
    images: &str,
) -> CCursorRange {
    modifier_le_champ(ctx, champ, texte, curseur, |t, selection| {
        inserer_puis_continuer(t, &selection, images)
    })
}

fn modifier_le_champ(
    ctx: &Context,
    champ: Id,
    texte: &mut String,
    curseur: Option<CCursorRange>,
    modifier: impl FnOnce(&mut String, Range<usize>) -> Range<usize>,
) -> CCursorRange {
    let curseur = curseur.unwrap_or_else(|| CCursorRange::one(CCursor::end_of_str(texte)));
    // egui compte en caractères.
    let [debut, fin] = curseur
        .sorted_cursors()
        .map(|c| texte.char_indices().nth(c.index.0).map_or(texte.len(), |(position, _)| position));

    // Un Ctrl+Z ramène à l'état d'avant la modification.
    let mut etat = TextEditState::load(ctx, champ).unwrap_or_default();
    let mut annulation = etat.undoer();
    annulation.add_undo(&(curseur, texte.clone()));
    etat.set_undoer(annulation);
    etat.store(ctx, champ);

    let Range { start, end } = modifier(texte, debut..fin);
    let [debut, fin] = [start, end].map(|o| CCursor::new(texte[..o].chars().count()));
    CCursorRange::two(debut, fin)
}

/// Sélectionne du texte dans un champ de saisie et le rend actif.
pub fn selectionner(ctx: &Context, champ: Id, curseur: CCursorRange) {
    let mut etat = TextEditState::load(ctx, champ).unwrap_or_default();
    etat.cursor.set_char_range(Some(curseur));
    etat.store(ctx, champ);
    ctx.memory_mut(|m| m.request_focus(champ));
}

/// Affiche la barre au-dessus du texte. Renvoie l'outil choisi, et si le bouton
/// « Image » a été cliqué : il faut alors choisir un fichier avant d'insérer.
pub fn barre(ui: &mut Ui) -> (Option<Outil>, bool) {
    let mut choisi = None;
    let mut image = false;
    ui.horizontal_wrapped(|ui| {
        ui.menu_button("Titre…", |ui| {
            for (niveau, nom, taille) in
                [(1, "Titre 1", 22.0), (2, "Titre 2", 18.5), (3, "Titre 3", 16.0)]
            {
                if ui.button(RichText::new(nom).family(gras()).size(taille)).clicked() {
                    choisi = Some(Outil::Titre(niveau));
                }
            }
            if ui.button("Texte normal").clicked() {
                choisi = Some(Outil::Titre(0));
            }
        });
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.separator();
        let autre = boutons(
            ui,
            &[
                &[Outil::Gras, Outil::Italique, Outil::Barre],
                &[Outil::Puces, Outil::Numeros, Outil::Taches],
                &[Outil::Citation, Outil::Code, Outil::Lien, Outil::LienPage],
                &[Outil::Tableau, Outil::Separateur],
            ],
        );
        choisi = choisi.or(autre);
        ui.separator();
        image = icone(ui, "Insérer une image", dessiner_image).clicked();
    });
    (choisi, image)
}

/// Affiche une petite barre sous la ligne du curseur, ou au-dessus si cette
/// ligne est trop bas dans la zone visible du texte. Renvoie l'outil choisi, et
/// si la souris est sur la barre.
pub fn barre_flottante(
    ctx: &Context,
    centre: f32,
    ligne: Rangef,
    visible: Rect,
) -> (Option<Outil>, bool) {
    const HAUTEUR: f32 = 44.0;
    // Elle disparaît avec la ligne quand on fait défiler le texte.
    if !visible.y_range().contains(ligne.center()) {
        return (None, false);
    }
    let (place, pivot) = if ligne.max + HAUTEUR <= visible.bottom() {
        (pos2(centre, ligne.max + 6.0), Align2::CENTER_TOP)
    } else {
        (pos2(centre, ligne.min - 6.0), Align2::CENTER_BOTTOM)
    };
    let mut limites = ctx.content_rect();
    limites.min.x = visible.left();
    let barre = Area::new(Id::unique("barre flottante"))
        .order(Order::Foreground)
        .fixed_pos(place)
        .pivot(pivot)
        .constrain_to(limites)
        .show(ctx, |ui| {
            Frame::popup(ui.style()).inner_margin(4).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    boutons(
                        ui,
                        &[
                            &[Outil::Titre(1), Outil::Titre(2)],
                            &[Outil::Gras, Outil::Italique, Outil::Barre],
                            &[Outil::Puces, Outil::Numeros],
                            &[Outil::Code, Outil::Lien, Outil::LienPage],
                        ],
                    )
                })
            })
        });
    (barre.inner.inner.inner, barre.response.contains_pointer())
}

/// Affiche des groupes de boutons, séparés par un trait.
fn boutons(ui: &mut Ui, groupes: &[&[Outil]]) -> Option<Outil> {
    ui.spacing_mut().button_padding.x = 6.0;
    let texte = |t: &str| RichText::new(t).size(15.0);
    let mut choisi = None;
    for (i, groupe) in groupes.iter().enumerate() {
        if i > 0 {
            ui.separator();
        }
        for &outil in *groupe {
            let reponse = match outil {
                Outil::Titre(niveau) => {
                    let sigle = texte(&format!("T{niveau}")).family(gras());
                    bouton(ui, &format!("Titre {niveau}"), sigle)
                }
                Outil::Gras => bouton(ui, "Gras", texte("G").family(gras())),
                Outil::Italique => bouton(ui, "Italique", texte("I").italics()),
                Outil::Barre => bouton(ui, "Barré", texte("ab").strikethrough()),
                Outil::Puces => icone(ui, "Liste à puces", dessiner_puces),
                Outil::Numeros => icone(ui, "Liste numérotée", dessiner_numeros),
                Outil::Taches => icone(ui, "Liste de tâches", dessiner_taches),
                Outil::Citation => icone(ui, "Citation", dessiner_citation),
                Outil::Code => bouton(ui, "Code", RichText::new("</>").monospace().size(13.0)),
                Outil::Lien => icone(ui, "Lien", dessiner_lien),
                Outil::LienPage => {
                    bouton(ui, "Lien vers une page", RichText::new("[[ ]]").monospace().size(13.0))
                }
                Outil::Tableau => icone(ui, "Tableau", dessiner_tableau),
                Outil::Separateur => icone(ui, "Ligne de séparation", dessiner_separateur),
            };
            if reponse.clicked() {
                choisi = Some(outil);
            }
        }
    }
    choisi
}

fn bouton<'a>(ui: &mut Ui, nom: &str, contenu: impl IntoAtoms<'a>) -> Response {
    let bouton = Button::new(contenu).min_size(vec2(30.0, 26.0)).frame_when_inactive(false);
    let reponse = ui.add(bouton).on_hover_text(nom);
    reponse.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), nom));
    reponse
}

fn icone(ui: &mut Ui, nom: &str, dessiner: impl FnOnce(&Painter, Rect, Color32)) -> Response {
    let reponse = bouton(ui, nom, "");
    let zone = Rect::from_center_size(reponse.rect.center(), vec2(17.0, 15.0));
    dessiner(ui.painter(), zone, ui.style().interact(&reponse).text_color());
    reponse
}

const EPAISSEUR: f32 = 1.4;

fn dessiner_puces(dessin: &Painter, zone: Rect, couleur: Color32) {
    for y in [2.0, 7.5, 13.0] {
        let y = zone.top() + y;
        dessin.circle_filled(pos2(zone.left() + 1.8, y), 1.7, couleur);
        dessin.hline(zone.left() + 6.5..=zone.right(), y, Stroke::new(EPAISSEUR, couleur));
    }
}

fn dessiner_numeros(dessin: &Painter, zone: Rect, couleur: Color32) {
    for (y, numero) in [(3.0, "1"), (12.0, "2")] {
        let y = zone.top() + y;
        let police = FontId::proportional(10.0);
        dessin.text(pos2(zone.left() + 2.0, y), Align2::CENTER_CENTER, numero, police, couleur);
        dessin.hline(zone.left() + 6.5..=zone.right(), y, Stroke::new(EPAISSEUR, couleur));
    }
}

fn dessiner_taches(dessin: &Painter, zone: Rect, couleur: Color32) {
    let trait_ = Stroke::new(EPAISSEUR, couleur);
    for y in [3.0, 12.0] {
        let centre = pos2(zone.left() + 3.0, zone.top() + y);
        let case = Rect::from_center_size(centre, vec2(6.5, 6.5));
        dessin.rect_stroke(case, 1, Stroke::new(1.1, couleur), StrokeKind::Middle);
        dessin.hline(zone.left() + 9.5..=zone.right(), centre.y, trait_);
    }
}

fn dessiner_citation(dessin: &Painter, zone: Rect, couleur: Color32) {
    dessin.vline(zone.left() + 1.5, zone.y_range(), Stroke::new(2.6, couleur));
    for (y, droite) in [(2.0, 0.0), (7.5, 0.0), (13.0, 4.0)] {
        let largeur = zone.left() + 6.5..=zone.right() - droite;
        dessin.hline(largeur, zone.top() + y, Stroke::new(EPAISSEUR, couleur));
    }
}

/// Deux maillons d'une chaîne en diagonale.
fn dessiner_lien(dessin: &Painter, zone: Rect, couleur: Color32) {
    const RAYON: f32 = 2.8;
    let axe = Vec2::angled(-FRAC_PI_4);
    for sens in [-1.0, 1.0] {
        let centre = zone.center() + axe * 3.4 * sens;
        // Un demi-cercle de neuf points à chaque bout du maillon.
        let contour = (0..18).map(|i| {
            let bout = if i < 9 { 1.0 } else { -1.0 };
            let angle = (i - i / 9) as f32 * PI / 8.0 - FRAC_PI_2 - FRAC_PI_4;
            centre + axe * 2.0 * bout + Vec2::angled(angle) * RAYON
        });
        dessin.add(Shape::closed_line(contour.collect(), Stroke::new(EPAISSEUR, couleur)));
    }
}

fn dessiner_tableau(dessin: &Painter, zone: Rect, couleur: Color32) {
    let trait_ = Stroke::new(1.2, couleur);
    dessin.rect_stroke(zone, 1, trait_, StrokeKind::Inside);
    for y in [5.0, 10.0] {
        dessin.hline(zone.x_range(), zone.top() + y, trait_);
    }
    dessin.vline(zone.center().x, zone.y_range(), trait_);
}

/// Un paysage encadré : deux montagnes et le soleil.
fn dessiner_image(dessin: &Painter, zone: Rect, couleur: Color32) {
    dessin.rect_stroke(zone, 2, Stroke::new(EPAISSEUR, couleur), StrokeKind::Inside);
    let p = |x: f32, y: f32| zone.min + vec2(x, y);
    dessin.circle_filled(p(12.0, 4.7), 1.6, couleur);
    let montagnes = vec![p(1.5, 11.5), p(6.0, 6.0), p(9.5, 10.5), p(11.5, 8.5), p(15.5, 12.5)];
    dessin.add(Shape::line(montagnes, Stroke::new(EPAISSEUR, couleur)));
}

fn dessiner_separateur(dessin: &Painter, zone: Rect, couleur: Color32) {
    dessin.hline(zone.x_range(), zone.center().y, Stroke::new(2.0, couleur));
    for y in [1.0, 14.0] {
        let discret = Stroke::new(1.0, couleur.gamma_multiply(0.5));
        dessin.hline(zone.left() + 3.0..=zone.right() - 3.0, zone.top() + y, discret);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applique l'outil à un texte où `‹` et `›` entourent la sélection, ou
    /// bien où `¦` marque le curseur, et rend le résultat de la même façon.
    fn essayer(outil: Outil, source: &str) -> String {
        let (debut, fin) = match source.find('‹') {
            Some(debut) => (debut, source.find('›').unwrap() - '‹'.len_utf8()),
            None => (source.find('¦').unwrap(), source.find('¦').unwrap()),
        };
        let mut texte = source.replace(['‹', '›', '¦'], "");
        let Range { start, end } = appliquer(outil, &mut texte, debut..fin);
        if start == end {
            texte.insert(start, '¦');
        } else {
            texte.insert(end, '›');
            texte.insert(start, '‹');
        }
        texte
    }

    /// Vérifie qu'un outil donne `apres`, et que l'appliquer encore ramène à
    /// `avant`.
    fn aller_retour(outil: Outil, avant: &str, apres: &str) {
        assert_eq!(essayer(outil, avant), apres);
        assert_eq!(essayer(outil, apres), avant);
    }

    #[test]
    fn styles_sur_une_selection() {
        aller_retour(Outil::Gras, "un ‹été› chaud", "un **‹été›** chaud");
        aller_retour(Outil::Italique, "un ‹été› chaud", "un *‹été›* chaud");
        aller_retour(Outil::Barre, "un ‹été› chaud", "un ~~‹été›~~ chaud");
        aller_retour(Outil::Code, "un ‹été› chaud", "un `‹été›` chaud");
        // Les espaces aux bords empêcheraient la mise en forme.
        assert_eq!(essayer(Outil::Gras, "un‹ été ›chaud"), "un **‹été›** chaud");
        // Les marques peuvent faire partie de la sélection.
        assert_eq!(essayer(Outil::Gras, "un ‹**été**› chaud"), "un ‹été› chaud");
        assert_eq!(essayer(Outil::Gras, "un ‹__été__› chaud"), "un ‹été› chaud");
    }

    #[test]
    fn gras_et_italique_se_combinent() {
        aller_retour(Outil::Italique, "**‹mot›**", "***‹mot›***");
        aller_retour(Outil::Gras, "*‹mot›*", "***‹mot›***");
        assert_eq!(essayer(Outil::Italique, "‹**mot**› x"), "*‹**mot**›* x");
    }

    #[test]
    fn styles_deja_presents_en_partie() {
        assert_eq!(essayer(Outil::Gras, "‹a **b** c **d**›"), "**‹a b c d›**");
        assert_eq!(essayer(Outil::Gras, "a **b ‹c** d›"), "a **b ‹c d›**");
        assert_eq!(essayer(Outil::Gras, "**a**‹b›"), "**a‹b›**");
        // Un autre style n'est jamais coupé en deux.
        assert_eq!(essayer(Outil::Italique, "a **b ‹c** d› e"), "a ***b ‹c** d›* e");
        assert_eq!(essayer(Outil::Gras, "a `b ‹c› d`"), "a **`b ‹c› d`**");
        // Une étoile isolée n'est pas une marque.
        assert_eq!(essayer(Outil::Italique, "‹2 * 3› = 6"), "*‹2 * 3›* = 6");
    }

    #[test]
    fn styles_sans_selection() {
        assert_eq!(essayer(Outil::Gras, "a ¦"), "a **‹texte en gras›**");
        aller_retour(Outil::Gras, "bon¦jour à tous", "**bon¦jour** à tous");
        // À la fin du passage, le bouton en sort puis y rentre.
        aller_retour(Outil::Gras, "un **mot¦**", "un **mot**¦");
        assert_eq!(essayer(Outil::Gras, "un **mot ¦**"), "un **mot** ¦");
        assert_eq!(essayer(Outil::Italique, "un *mot ¦*."), "un *mot* ¦.");
    }

    #[test]
    fn styles_sur_plusieurs_lignes() {
        aller_retour(
            Outil::Gras,
            "- ‹un\n- deux\n\n## trois›",
            "- **‹un**\n- **deux**\n\n## **trois›**",
        );
    }

    #[test]
    fn titres() {
        aller_retour(Outil::Titre(2), "Mon ¦titre", "## Mon ¦titre");
        aller_retour(Outil::Titre(1), "¦", "# ¦");
        assert_eq!(essayer(Outil::Titre(3), "# Mon ¦titre"), "### Mon ¦titre");
        assert_eq!(essayer(Outil::Titre(0), "# Mon ¦titre"), "Mon ¦titre");
        assert_eq!(essayer(Outil::Titre(0), "Mon ¦texte"), "Mon ¦texte");
        assert_eq!(essayer(Outil::Titre(1), "  - ¦a"), "# ¦a");
    }

    #[test]
    fn listes() {
        aller_retour(Outil::Puces, "‹a\nb›\nc", "- ‹a\n- b›\nc");
        aller_retour(Outil::Numeros, "‹a\n\nb›", "1. ‹a\n\n2. b›");
        aller_retour(Outil::Taches, "¦", "- [ ] ¦");
        assert_eq!(essayer(Outil::Taches, "- ‹a\n- b›"), "- [ ] ‹a\n- [ ] b›");
        assert_eq!(essayer(Outil::Puces, "- [x] a¦"), "- a¦");
        assert_eq!(essayer(Outil::Puces, "# a¦"), "- a¦");
        assert_eq!(essayer(Outil::Puces, "‹- a\nb›"), "- ‹a\n- b›");
        assert_eq!(essayer(Outil::Numeros, "- a\n  - ¦b"), "- a\n  1. ¦b");
        assert_eq!(essayer(Outil::Numeros, "1. a\n2. b\nc¦"), "1. a\n2. b\n3. c¦");
        assert_eq!(essayer(Outil::Puces, "**a**¦"), "- **a**¦");
        // La ligne où la sélection s'arrête au tout début n'est pas touchée.
        assert_eq!(essayer(Outil::Puces, "‹a\n›b"), "- ‹a\n›b");
    }

    #[test]
    fn citations() {
        aller_retour(Outil::Citation, "‹a\n\n- b›\nc", "> ‹a\n> \n> - b›\nc");
        assert_eq!(essayer(Outil::Citation, "> > ¦a"), "> ¦a");
        assert_eq!(essayer(Outil::Puces, "> ¦a"), "> - ¦a");
    }

    #[test]
    fn blocs_de_code() {
        aller_retour(Outil::Code, "x\n‹a\nb›\ny", "x\n```\n‹a\nb›\n```\ny");
        assert_eq!(essayer(Outil::Code, "```rust\na¦\n```"), "a¦");
        assert_eq!(essayer(Outil::Code, "```\na¦"), "a¦");
        assert_eq!(essayer(Outil::Code, "```\n¦```"), "¦");
    }

    #[test]
    fn liens() {
        assert_eq!(essayer(Outil::Lien, "voir ‹ici›."), "voir [ici](‹https://›).");
        assert_eq!(essayer(Outil::Lien, "voir ¦"), "voir [‹texte du lien›](https://)");
        assert_eq!(essayer(Outil::Lien, "‹https://x.fr/é›"), "[‹texte du lien›](https://x.fr/é)");
        // Sur un lien existant, choisit son adresse.
        assert_eq!(essayer(Outil::Lien, "[i¦ci](https://x.fr)"), "[ici](‹https://x.fr›)");
        assert_eq!(essayer(Outil::Lien, "[¦](https://x.fr)"), "[](‹https://x.fr›)");
        assert_eq!(essayer(Outil::Lien, "<https¦://x.fr>"), "<‹https://x.fr›>");
        // Le texte d'un lien se met en forme sans casser le lien.
        assert_eq!(
            essayer(Outil::Gras, "[un ‹mot›](https://x.fr)"),
            "[un **‹mot›**](https://x.fr)"
        );
        assert_eq!(essayer(Outil::Gras, "[a](https://‹x›.fr)"), "**[a](https://‹x›.fr)**");
    }

    #[test]
    fn liens_vers_une_page() {
        assert_eq!(essayer(Outil::LienPage, "voir ‹Été 2026›."), "voir [[‹Été 2026›]].");
        assert_eq!(essayer(Outil::LienPage, "voir É¦té."), "voir [[‹Été›]].");
        assert_eq!(essayer(Outil::LienPage, "voir ¦"), "voir [[‹Titre de la page›]]");
        // Sur un lien existant, choisit la page ou l'adresse.
        assert_eq!(essayer(Outil::LienPage, "[[É¦té]]"), "[[‹Été›]]");
        assert_eq!(essayer(Outil::Lien, "[[Été|l'é¦té]]"), "[[‹Été›|l'été]]");
        assert_eq!(essayer(Outil::LienPage, "[i¦ci](https://x.fr)"), "[ici](‹https://x.fr›)");
        // La mise en forme entoure le lien au lieu de changer le titre.
        aller_retour(Outil::Gras, "‹[[Été]]›", "**‹[[Été]]›**");
        assert_eq!(essayer(Outil::Gras, "[[‹Été› 2026]]"), "**[[‹Été› 2026]]**");
        assert_eq!(essayer(Outil::Gras, "[[Été|un ‹mot›]]"), "[[Été|un **‹mot›**]]");
    }

    #[test]
    fn tableaux_et_separateurs() {
        let tableau = "| ‹Colonne 1› | Colonne 2 |\n| --------- | --------- |\n\
                       | texte     | texte     |\n| texte     | texte     |";
        assert_eq!(essayer(Outil::Tableau, "¦"), format!("{tableau}\n\n"));
        assert_eq!(essayer(Outil::Tableau, "a¦b\nc"), format!("ab\n\n{tableau}\n\nc"));
        assert_eq!(essayer(Outil::Separateur, "a¦"), "a\n\n---\n\n¦");
        assert_eq!(essayer(Outil::Separateur, "a\n\n¦\n\u{a0}\nb"), "a\n\n---\n\u{a0}\n¦b");
    }

    #[test]
    fn images() {
        let inserer = |avant: &str| {
            let position = avant.find('¦').unwrap();
            let mut texte = avant.replace('¦', "");
            let suite =
                inserer_puis_continuer(&mut texte, &(position..position), "![a](a.png)").start;
            texte.insert(suite, '¦');
            texte
        };
        assert_eq!(inserer("¦"), "![a](a.png)\n\n¦");
        assert_eq!(inserer("un m¦ot\nsuite"), "un mot\n\n![a](a.png)\n\n¦suite");
    }

    /// Aucun outil ne doit planter, où que soit la sélection.
    #[test]
    fn toutes_les_selections() {
        let source = "# é *a* **b\n> c** `d\n\n1. [e](f) ![g](h)\r\n  - [x] ~~i~~ <b>\n\n\
                      ```x\n***j*\n```\n\u{a0}[[m]] [[n|o]] [[p|]]\n|k|\n|-|\n> ```\nl";
        let positions: Vec<usize> =
            source.char_indices().map(|(i, _)| i).chain([source.len()]).collect();
        for outil in [
            Outil::Titre(0),
            Outil::Titre(2),
            Outil::Gras,
            Outil::Italique,
            Outil::Barre,
            Outil::Puces,
            Outil::Numeros,
            Outil::Taches,
            Outil::Citation,
            Outil::Code,
            Outil::Lien,
            Outil::LienPage,
            Outil::Tableau,
            Outil::Separateur,
        ] {
            for (i, &debut) in positions.iter().enumerate() {
                for &fin in &positions[i..] {
                    let mut texte = source.to_owned();
                    let selection = appliquer(outil, &mut texte, debut..fin);
                    assert!(texte.get(selection).is_some(), "{outil:?} {debut}..{fin}");
                }
            }
        }
    }
}

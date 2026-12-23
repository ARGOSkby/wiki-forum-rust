//! Interface de l'application.

use std::path::PathBuf;

use chrono::{DateTime, Local, Utc};
use eframe::egui::{
    self, Align, Button, CentralPanel, Context, CursorIcon, Frame, Id, Key, KeyboardShortcut,
    Label, Layout, Margin, Modal, Modifiers, Panel, RichText, ScrollArea, Sense, TextEdit, Ui,
    UiBuilder, ViewportCommand,
};

use crate::{
    apparence::gras,
    base::{
        Apercu, Base, Etiquette, Filtre, FiltreCategorie, LIMITE_RESULTATS, Page, Resultat, Saisie,
    },
    markdown::Document,
    texte::{nettoyer, plier},
};

const LARGEUR_LECTURE: f32 = 840.0;
const NOUVELLE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
const CHERCHER: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);
const ENREGISTRER: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);

enum Vue {
    Liste,
    Lecture(Box<Lecture>),
    Edition(Box<Editeur>),
}

struct Lecture {
    page: Page,
    document: Document,
}

struct Editeur {
    /// `None` pour une nouvelle page.
    id: Option<i64>,
    titre: String,
    categorie: String,
    /// Séparés par des virgules.
    tags: String,
    contenu: String,
    /// Saisie au dernier enregistrement, pour détecter les modifications.
    origine: Saisie,
    document: Document,
    apercu: bool,
}

impl Editeur {
    fn nouveau(categorie: String) -> Self {
        let mut editeur = Self {
            id: None,
            titre: String::new(),
            categorie,
            tags: String::new(),
            contenu: String::new(),
            origine: Saisie::default(),
            document: Document::default(),
            apercu: true,
        };
        editeur.origine = editeur.saisie();
        editeur
    }

    fn modifier(page: &Page) -> Self {
        let mut editeur = Self {
            id: Some(page.id),
            titre: page.titre.clone(),
            categorie: page.categorie.as_ref().map(|c| c.nom.clone()).unwrap_or_default(),
            tags: page.tags.iter().map(|t| t.nom.as_str()).collect::<Vec<_>>().join(", "),
            contenu: page.contenu.clone(),
            origine: Saisie::default(),
            document: Document::analyser(&page.contenu),
            apercu: true,
        };
        editeur.origine = editeur.saisie();
        editeur
    }

    fn saisie(&self) -> Saisie {
        Saisie {
            titre: self.titre.clone(),
            contenu: self.contenu.clone(),
            categorie: nettoyer(&self.categorie),
            tags: separer_tags(&self.tags),
        }
    }

    fn est_modifie(&self) -> bool {
        self.contenu != self.origine.contenu || self.saisie() != self.origine
    }
}

fn separer_tags(tags: &str) -> Vec<String> {
    tags.split(',').map(nettoyer).filter(|t| !t.is_empty()).collect()
}

/// Ce que l'utilisateur demande. Exécuté une fois l'affichage terminé, et
/// après confirmation si une page en cours d'édition serait perdue.
#[derive(Clone)]
enum Action {
    Lister(Filtre),
    Ouvrir(i64),
    Creer,
    Modifier(i64),
    Supprimer(i64),
    Quitter,
}

enum Dialogue {
    Abandonner(Action),
    Supprimer { id: i64, titre: String },
}

pub struct Application {
    base: Base,
    images: PathBuf,
    vue: Vue,
    filtre: Filtre,
    resultats: Vec<Apercu>,
    categories: Vec<(Etiquette, u32)>,
    tags: Vec<(Etiquette, u32)>,
    total: u32,
    sans_categorie: u32,
    dialogue: Option<Dialogue>,
    erreur: Option<String>,
    fermeture_confirmee: bool,
}

impl Application {
    pub fn new(base: Base, images: PathBuf) -> Self {
        let mut application = Self {
            base,
            images,
            vue: Vue::Liste,
            filtre: Filtre::default(),
            resultats: Vec::new(),
            categories: Vec::new(),
            tags: Vec::new(),
            total: 0,
            sans_categorie: 0,
            dialogue: None,
            erreur: None,
            fermeture_confirmee: false,
        };
        application.actualiser();
        application
    }

    /// Recharge les listes depuis la base.
    fn actualiser(&mut self) {
        let resultat = self.recharger();
        self.retenir_erreur(resultat);
    }

    fn recharger(&mut self) -> Resultat<()> {
        self.categories = self.base.categories()?;
        self.tags = self.base.tags()?;
        (self.total, self.sans_categorie) = self.base.compter()?;
        // Une catégorie ou un tag disparaît avec sa dernière page.
        if let FiltreCategorie::Une(id) = self.filtre.categorie
            && !self.categories.iter().any(|(c, _)| c.id == id)
        {
            self.filtre.categorie = FiltreCategorie::Toutes;
        }
        self.filtre.tags.retain(|id| self.tags.iter().any(|(t, _)| t.id == *id));
        self.resultats = self.base.rechercher(&self.filtre)?;
        Ok(())
    }

    fn retenir_erreur<T>(&mut self, resultat: Resultat<T>) -> Option<T> {
        match resultat {
            Ok(valeur) => Some(valeur),
            Err(erreur) => {
                self.erreur = Some(erreur.to_string());
                None
            }
        }
    }

    fn modifications_en_cours(&self) -> bool {
        matches!(&self.vue, Vue::Edition(editeur) if editeur.est_modifie())
    }

    fn demander(&mut self, action: Action, ctx: &Context) {
        if self.modifications_en_cours() {
            self.dialogue = Some(Dialogue::Abandonner(action));
        } else {
            self.executer(action, ctx);
        }
    }

    fn executer(&mut self, action: Action, ctx: &Context) {
        self.erreur = None;
        match action {
            Action::Lister(filtre) => {
                self.filtre = filtre;
                self.vue = Vue::Liste;
                self.actualiser();
            }
            Action::Ouvrir(id) => self.ouvrir(id),
            Action::Creer => {
                // Reprend la catégorie que l'utilisateur est en train de consulter.
                let categorie = match self.filtre.categorie {
                    FiltreCategorie::Une(id) => self.categories.iter().find(|(c, _)| c.id == id),
                    _ => None,
                };
                let nom = categorie.map(|(c, _)| c.nom.clone()).unwrap_or_default();
                self.vue = Vue::Edition(Box::new(Editeur::nouveau(nom)));
                ctx.memory_mut(|m| m.request_focus(Id::unique("titre")));
            }
            Action::Modifier(id) => {
                let page = self.base.lire(id);
                if let Some(page) = self.retenir_erreur(page) {
                    self.vue = Vue::Edition(Box::new(Editeur::modifier(&page)));
                }
            }
            Action::Supprimer(id) => {
                let resultat = self.base.supprimer(id);
                if self.retenir_erreur(resultat).is_some() {
                    self.vue = Vue::Liste;
                    self.actualiser();
                }
            }
            Action::Quitter => {
                self.fermeture_confirmee = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn ouvrir(&mut self, id: i64) {
        let page = self.base.lire(id);
        if let Some(page) = self.retenir_erreur(page) {
            let document = Document::analyser(&page.contenu);
            self.vue = Vue::Lecture(Box::new(Lecture { page, document }));
        }
    }

    /// Enregistre la page en cours d'édition. Renvoie `false` en cas d'échec,
    /// l'éditeur restant alors ouvert avec son contenu.
    fn enregistrer(&mut self) -> bool {
        let Vue::Edition(editeur) = &self.vue else { return false };
        let resultat = self.base.enregistrer(editeur.id, &editeur.saisie());
        self.erreur = None;
        let Some(id) = self.retenir_erreur(resultat) else { return false };
        self.ouvrir(id);
        self.actualiser();
        true
    }

    // ------------------------------------------------------------ Affichage

    fn barre_du_haut(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            let accueil = ui
                .add(
                    Label::new(RichText::new("Wiki").family(gras()).size(20.0).strong())
                        .sense(Sense::click())
                        .selectable(false),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Afficher toutes les pages");
            if accueil.clicked() {
                actions.push(Action::Lister(Filtre::default()));
            }
            ui.add_space(16.0);

            // Pendant l'édition, la recherche passe par la confirmation : le
            // texte tapé n'est retenu que si l'éditeur n'a rien à perdre.
            let mut texte = self.filtre.texte.clone();
            let largeur = (ui.available_width() - 190.0).clamp(160.0, 520.0);
            let champ = ui.add(
                TextEdit::singleline(&mut texte)
                    .id(Id::unique("recherche"))
                    .hint_text("Rechercher un titre, un mot, un tag…")
                    .desired_width(largeur)
                    .margin(Margin::symmetric(10, 6)),
            );
            if ui.input_mut(|i| i.consume_shortcut(&CHERCHER)) {
                champ.request_focus();
            }
            let effacer = !self.filtre.texte.is_empty()
                && ui.button("Effacer").on_hover_text("Effacer la recherche").clicked();
            if effacer {
                texte.clear();
            }
            if texte != self.filtre.texte {
                actions.push(Action::Lister(Filtre { texte, ..self.filtre.clone() }));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let bouton = ui.add(bouton_principal(ui, "Nouvelle page")).on_hover_text("Ctrl+N");
                if bouton.clicked() || ui.input_mut(|i| i.consume_shortcut(&NOUVELLE)) {
                    actions.push(Action::Creer);
                }
            });
        });
    }

    fn panneau_lateral(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            // Hors de la liste, rien n'est surligné : un clic y ramène.
            let dans_la_liste = matches!(self.vue, Vue::Liste);

            titre_de_section(ui, "Catégories");
            let mut ligne = |ui: &mut Ui, nom: &str, nombre: u32, categorie| {
                let choisie = dans_la_liste && self.filtre.categorie == categorie;
                if ligne_categorie(ui, nom, nombre, choisie).clicked() {
                    actions.push(Action::Lister(Filtre { categorie, ..self.filtre.clone() }));
                }
            };
            ligne(ui, "Toutes les pages", self.total, FiltreCategorie::Toutes);
            for (categorie, nombre) in &self.categories {
                ligne(ui, &categorie.nom, *nombre, FiltreCategorie::Une(categorie.id));
            }
            if self.sans_categorie > 0 && !self.categories.is_empty() {
                ligne(ui, "Sans catégorie", self.sans_categorie, FiltreCategorie::Sans);
            }

            if self.tags.is_empty() {
                return;
            }
            ui.add_space(18.0);
            titre_de_section(ui, "Tags");
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                for (tag, nombre) in &self.tags {
                    let choisi = dans_la_liste && self.filtre.tags.contains(&tag.id);
                    let texte = format!("{}  {nombre}", tag.nom);
                    if puce(ui, &texte, choisi).clicked() {
                        let mut filtre = self.filtre.clone();
                        if choisi {
                            filtre.tags.retain(|id| *id != tag.id);
                        } else if !filtre.tags.contains(&tag.id) {
                            filtre.tags.push(tag.id);
                        }
                        actions.push(Action::Lister(filtre));
                    }
                }
            });
        });
    }

    fn liste(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            colonne(ui, |ui| {
                if self.total == 0 {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.heading("Votre wiki est vide");
                        ui.label("Créez une première page pour commencer.");
                        ui.add_space(10.0);
                        if ui.add(bouton_principal(ui, "Créer une page")).clicked() {
                            actions.push(Action::Creer);
                        }
                    });
                    return;
                }

                let filtre_actif = self.filtre != Filtre::default();
                ui.horizontal(|ui| {
                    let nombre = match self.resultats.len() {
                        0 => "Aucune page trouvée".to_owned(),
                        1 => "1 page".to_owned(),
                        LIMITE_RESULTATS => format!("Les {LIMITE_RESULTATS} premières pages"),
                        n => format!("{n} pages"),
                    };
                    ui.label(RichText::new(nombre).weak());
                    if filtre_actif && ui.link("Effacer les filtres").clicked() {
                        actions.push(Action::Lister(Filtre::default()));
                    }
                });
                ui.add_space(4.0);
                for apercu in &self.resultats {
                    carte(ui, apercu, actions);
                    ui.add_space(4.0);
                }
            });
        });
    }

    fn lecture(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Vue::Lecture(lecture) = &self.vue else { return };
        let Lecture { page, document } = &**lecture;
        let mut supprimer = false;

        ScrollArea::vertical().id_salt(page.id).auto_shrink(false).show(ui, |ui| {
            colonne(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Retour à la liste").clicked() {
                        actions.push(Action::Lister(self.filtre.clone()));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Modifier").clicked() {
                            actions.push(Action::Modifier(page.id));
                        }
                        supprimer = ui.button("Supprimer").clicked();
                    });
                });
                ui.add_space(12.0);
                ui.label(RichText::new(&page.titre).heading().strong());
                ui.horizontal_wrapped(|ui| {
                    if let Some(categorie) = &page.categorie {
                        if ui.link(&categorie.nom).clicked() {
                            actions.push(Action::Lister(Filtre {
                                categorie: FiltreCategorie::Une(categorie.id),
                                ..Default::default()
                            }));
                        }
                        ui.label(RichText::new("·").weak());
                    }
                    let dates = if page.cree_le == page.modifie_le {
                        format!("Créée le {}", date_locale(page.cree_le))
                    } else {
                        format!(
                            "Créée le {}, modifiée le {}",
                            date_locale(page.cree_le),
                            date_locale(page.modifie_le)
                        )
                    };
                    ui.label(RichText::new(dates).weak());
                });
                if !page.tags.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        for tag in &page.tags {
                            if puce(ui, &tag.nom, false).clicked() {
                                actions.push(Action::Lister(Filtre {
                                    tags: vec![tag.id],
                                    ..Default::default()
                                }));
                            }
                        }
                    });
                }
                ui.separator();
                ui.add_space(8.0);
                if document.est_vide() {
                    ui.label(RichText::new("Cette page est vide.").weak().italics());
                }
                document.afficher(ui, &self.images);
                ui.add_space(40.0);
            });
        });
        if supprimer {
            self.dialogue = Some(Dialogue::Supprimer { id: page.id, titre: page.titre.clone() });
        }
    }

    fn edition(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Vue::Edition(editeur) = &mut self.vue else { return };
        let mut enregistrer = ui.input_mut(|i| i.consume_shortcut(&ENREGISTRER));

        ui.horizontal(|ui| {
            let titre = if editeur.id.is_some() { "Modifier la page" } else { "Nouvelle page" };
            ui.label(RichText::new(titre).family(gras()).size(18.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                enregistrer |=
                    ui.add(bouton_principal(ui, "Enregistrer")).on_hover_text("Ctrl+S").clicked();
                if ui.button("Annuler").clicked() {
                    actions.push(match editeur.id {
                        Some(id) => Action::Ouvrir(id),
                        None => Action::Lister(self.filtre.clone()),
                    });
                }
                ui.checkbox(&mut editeur.apercu, "Aperçu");
            });
        });
        ui.add_space(6.0);

        champ(ui, "Titre", |ui| {
            ui.add(saisie(&mut editeur.titre).id(Id::unique("titre")).desired_width(f32::INFINITY))
        });
        champ(ui, "Catégorie", |ui| {
            let reponse = ui.add(
                saisie(&mut editeur.categorie)
                    .desired_width(260.0)
                    .hint_text("Nouvelle ou existante"),
            );
            ui.add_enabled_ui(!self.categories.is_empty(), |ui| {
                ui.menu_button("Choisir…", |ui| {
                    ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        if ui.button("Aucune").clicked() {
                            editeur.categorie.clear();
                        }
                        for (categorie, _) in &self.categories {
                            if ui.button(&categorie.nom).clicked() {
                                editeur.categorie = categorie.nom.clone();
                            }
                        }
                    });
                });
            });
            reponse
        });
        champ(ui, "Tags", |ui| {
            let deja: Vec<String> = separer_tags(&editeur.tags).iter().map(|t| plier(t)).collect();
            let restants: Vec<&Etiquette> = self
                .tags
                .iter()
                .map(|(tag, _)| tag)
                .filter(|tag| !deja.contains(&plier(&tag.nom)))
                .collect();
            let reponse = ui.add(
                saisie(&mut editeur.tags)
                    .desired_width((ui.available_width() - 110.0).min(520.0))
                    .hint_text("Séparés par des virgules"),
            );
            ui.add_enabled_ui(!restants.is_empty(), |ui| {
                ui.menu_button("Ajouter…", |ui| {
                    ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        for tag in restants {
                            if ui.button(&tag.nom).clicked() {
                                let mut tags = separer_tags(&editeur.tags);
                                tags.push(tag.nom.clone());
                                editeur.tags = tags.join(", ");
                            }
                        }
                    });
                });
            });
            reponse
        });
        ui.add_space(6.0);

        if editeur.apercu {
            let largeur = ui.available_width() / 2.0;
            Panel::right("apercu")
                .resizable(true)
                .default_size(largeur)
                .size_range(220.0..=(ui.available_width() - 260.0).max(220.0))
                .frame(Frame::new().inner_margin(Margin { left: 14, right: 0, top: 0, bottom: 0 }))
                .show(ui, |ui| {
                    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        if editeur.document.est_vide() {
                            ui.label(RichText::new("L'aperçu s'affichera ici.").weak().italics());
                        }
                        editeur.document.afficher(ui, &self.images);
                    });
                });
        }
        CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin { left: 0, right: 10, top: 0, bottom: 0 }))
            .show(ui, |ui| {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let reponse = ui.add(
                        TextEdit::multiline(&mut editeur.contenu)
                            .id(Id::unique("contenu"))
                            .code_editor()
                            .hint_text("Contenu de la page, en Markdown")
                            .margin(Margin::same(10))
                            .desired_width(f32::INFINITY)
                            .min_size(ui.available_size()),
                    );
                    if reponse.changed() {
                        editeur.document = Document::analyser(&editeur.contenu);
                    }
                });
            });

        if enregistrer {
            self.enregistrer();
        }
    }

    fn afficher_dialogue(&mut self, ctx: &Context) {
        enum Choix {
            Rester,
            Executer(Action),
            EnregistrerPuis(Action),
        }

        let Some(dialogue) = &self.dialogue else { return };
        let mut choix = None;
        let cadre = Frame::popup(&ctx.global_style()).inner_margin(20);
        let modal = Modal::new(Id::unique("dialogue")).frame(cadre).show(ctx, |ui| {
            ui.set_width(400.0);
            match dialogue {
                Dialogue::Abandonner(action) => {
                    ui.label(
                        RichText::new("Enregistrer les modifications ?").family(gras()).size(18.0),
                    );
                    ui.label("Cette page contient des modifications non enregistrées.");
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(bouton_principal(ui, "Enregistrer")).clicked() {
                            choix = Some(Choix::EnregistrerPuis(action.clone()));
                        }
                        if ui.button("Ne pas enregistrer").clicked() {
                            choix = Some(Choix::Executer(action.clone()));
                        }
                        if ui.button("Annuler").clicked() {
                            choix = Some(Choix::Rester);
                        }
                    });
                }
                Dialogue::Supprimer { id, titre } => {
                    ui.label(RichText::new("Supprimer cette page ?").family(gras()).size(18.0));
                    ui.label(format!("« {titre} » sera définitivement supprimée."));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let rouge = ui.visuals().error_fg_color;
                        if ui.button(RichText::new("Supprimer").color(rouge)).clicked() {
                            choix = Some(Choix::Executer(Action::Supprimer(*id)));
                        }
                        if ui.button("Annuler").clicked() {
                            choix = Some(Choix::Rester);
                        }
                    });
                }
            }
        });
        if modal.should_close() && choix.is_none() {
            choix = Some(Choix::Rester);
        }

        let Some(choix) = choix else { return };
        self.dialogue = None;
        match choix {
            Choix::Rester => {}
            Choix::Executer(action) => self.executer(action, ctx),
            Choix::EnregistrerPuis(action) => {
                if self.enregistrer() {
                    self.executer(action, ctx);
                }
            }
        }
    }
}

impl eframe::App for Application {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut actions = Vec::new();

        if ctx.input(|i| i.viewport().close_requested())
            && !self.fermeture_confirmee
            && self.modifications_en_cours()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.dialogue = Some(Dialogue::Abandonner(Action::Quitter));
        }

        // Un dialogue ouvert bloque la souris, mais pas les raccourcis clavier.
        let bloque = self.dialogue.is_some();
        let contenu = |ui: &mut Ui| {
            if bloque {
                ui.disable();
            }
        };

        let fond = ui.visuals().panel_fill;
        Panel::top("haut")
            .frame(Frame::new().fill(fond).inner_margin(Margin::symmetric(16, 10)))
            .show(ui, |ui| {
                contenu(ui);
                self.barre_du_haut(ui, &mut actions);
            });
        Panel::left("lateral")
            .default_size(230.0)
            .size_range(170.0..=360.0)
            .frame(Frame::new().fill(fond).inner_margin(Margin::symmetric(12, 12)))
            .show(ui, |ui| {
                contenu(ui);
                self.panneau_lateral(ui, &mut actions);
            });
        let fond = ui.visuals().extreme_bg_color;
        CentralPanel::default()
            .frame(Frame::new().fill(fond).inner_margin(Margin::symmetric(20, 14)))
            .show(ui, |ui| {
                contenu(ui);
                if let Some(erreur) = &self.erreur {
                    let couleur = ui.visuals().error_fg_color;
                    ui.add(Label::new(RichText::new(erreur).color(couleur)).wrap());
                    ui.add_space(6.0);
                }
                match self.vue {
                    Vue::Liste => self.liste(ui, &mut actions),
                    Vue::Lecture(_) => self.lecture(ui, &mut actions),
                    Vue::Edition(_) => self.edition(ui, &mut actions),
                }
            });

        self.afficher_dialogue(&ctx);
        if !bloque && let Some(action) = actions.into_iter().next() {
            self.demander(action, &ctx);
        }
    }
}

// ------------------------------------------------------------- Composants

fn bouton_principal(ui: &Ui, texte: &str) -> Button<'static> {
    let selection = ui.visuals().selection;
    Button::new(RichText::new(texte).color(selection.stroke.color)).fill(selection.bg_fill)
}

fn titre_de_section(ui: &mut Ui, texte: &str) {
    ui.label(RichText::new(texte).family(gras()).strong());
    ui.add_space(2.0);
}

fn ligne_categorie(ui: &mut Ui, nom: &str, nombre: u32, choisie: bool) -> egui::Response {
    let bouton = Button::selectable(choisie, nom)
        .right_text(RichText::new(nombre.to_string()).weak())
        .truncate()
        .min_size(egui::vec2(ui.available_width(), 0.0));
    ui.add(bouton)
}

fn puce(ui: &mut Ui, texte: &str, choisie: bool) -> egui::Response {
    let bouton = Button::new(RichText::new(texte).size(13.0))
        .selected(choisie)
        .corner_radius(10)
        .min_size(egui::vec2(0.0, 22.0));
    ui.add(bouton)
}

fn saisie(texte: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(texte).margin(Margin::symmetric(8, 5))
}

/// Champ de saisie précédé de son nom.
fn champ(ui: &mut Ui, nom: &str, contenu: impl FnOnce(&mut Ui) -> egui::Response) {
    ui.horizontal(|ui| {
        let etiquette = ui
            .allocate_ui_with_layout(
                egui::vec2(80.0, 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(80.0);
                    ui.label(nom)
                },
            )
            .inner;
        contenu(ui).labelled_by(etiquette.id);
    });
}

/// Colonne centrée, assez étroite pour rester lisible sur un grand écran.
fn colonne(ui: &mut Ui, contenu: impl FnOnce(&mut Ui)) {
    let largeur = ui.available_width().min(LARGEUR_LECTURE);
    let marge = ((ui.available_width() - largeur) / 2.0).max(0.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(marge);
        ui.vertical(|ui| {
            ui.style_mut().spacing.item_spacing.x = 8.0;
            ui.set_width(largeur);
            contenu(ui);
        });
    });
}

/// Une page dans la liste ; toute la carte est cliquable.
fn carte(ui: &mut Ui, apercu: &Apercu, actions: &mut Vec<Action>) {
    let reponse = ui
        .scope_builder(UiBuilder::new().id_salt(apercu.id).sense(Sense::click()), |ui| {
            let survolee = ui.response().hovered();
            let visuels = ui.visuals();
            let bordure = if survolee {
                visuels.widgets.hovered.bg_stroke
            } else {
                visuels.widgets.noninteractive.bg_stroke
            };
            Frame::new()
                .stroke(bordure)
                .corner_radius(6)
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.style_mut().interaction.selectable_labels = false;
                    ui.label(RichText::new(&apercu.titre).family(gras()).size(17.0).strong());
                    if !apercu.extrait.is_empty() {
                        ui.label(&apercu.extrait);
                    }
                    let mut details = Vec::new();
                    details.extend(apercu.categorie.as_ref().map(|c| c.nom.clone()));
                    if !apercu.tags.is_empty() {
                        let noms: Vec<&str> = apercu.tags.iter().map(|t| t.nom.as_str()).collect();
                        details.push(noms.join(", "));
                    }
                    details.push(date_locale(apercu.modifie_le));
                    ui.label(RichText::new(details.join("  ·  ")).weak().size(13.0));
                });
        })
        .response
        .on_hover_cursor(CursorIcon::PointingHand);
    reponse.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &apercu.titre));
    if reponse.clicked() {
        actions.push(Action::Ouvrir(apercu.id));
    }
}

fn date_locale(date: DateTime<Utc>) -> String {
    date.with_timezone(&Local).format("%d/%m/%Y à %H:%M").to_string()
}

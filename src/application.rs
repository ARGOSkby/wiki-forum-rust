//! Interface de l'application.

use std::{
    collections::{BTreeSet, HashSet},
    fmt::Display,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    thread,
    time::Duration,
};

use chrono::{DateTime, Local, NaiveDate, Utc};
use eframe::egui::{
    self, Align, Align2, Button, CentralPanel, Color32, ComboBox, Context, CursorIcon, Frame, Id,
    Key, KeyboardShortcut, Label, Layout, Margin, Modal, Modifiers, Panel, RichText, ScrollArea,
    Sense, TextEdit, Ui, UiBuilder, ViewportCommand, text::CCursorRange, text_edit::TextEditState,
};

use crate::{
    apparence::{gras, visuels_d_origine},
    base::{
        Apercu, Base, Erreur, Etiquette, Filtre, FiltreCategorie, LIMITE_RESULTATS, Nombres, Ordre,
        Page, Resultat, Saisie, Version,
        echange::{self, Bilan, Import, Mode},
        en_ligne::{Reglages, Securite},
        separer_tags,
    },
    calendrier::{self, Choix as ChoixDuJour},
    connexion,
    couleurs::{Couleurs, Selecteur},
    emplacement::{self, Emplacement, Remplissage},
    images,
    markdown::{self, Document},
    mise_a_jour::{self, Numero, VersionPubliee},
    outils::{self, Outil},
    texte::{nettoyer, plier},
};

const LARGEUR_LECTURE: f32 = 840.0;
const LARGEUR_ETIQUETTE: f32 = 104.0;
const CONTENU: &str = "contenu";
const REVENIR: &str = "Revenir à une version précédente…";
/// Une opération plus courte se fait sans afficher de message d'attente.
const ATTENTE_DISCRETE: Duration = Duration::from_millis(150);
/// Pour une opération qui laisse l'interface utilisable, comme une recherche :
/// évite seulement d'afficher un instant les anciens résultats.
const ATTENTE_EN_FOND: Duration = Duration::from_millis(20);
const NOUVELLE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
const PAGE_DU_JOUR: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::J);
const CHERCHER: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);
const ENREGISTRER: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);

enum Vue {
    Liste,
    Lecture(Box<Lecture>),
    Edition(Box<Editeur>),
    Historique(Box<Historique>),
    /// La base en ligne est choisie, mais pas encore joignable.
    Deconnectee,
    /// La base de ce PC est choisie, mais elle ne s'ouvre pas.
    Introuvable,
}

struct Lecture {
    page: Page,
    document: Document,
    /// Id et titre des pages qui contiennent un lien vers celle-ci.
    renvois: Vec<(i64, String)>,
}

impl Lecture {
    fn lire(base: &Base, id: i64) -> Resultat<Self> {
        let page = base.lire(id)?;
        let renvois = base.renvois(&page)?;
        let document = Document::analyser(&page.contenu);
        Ok(Self { page, document, renvois })
    }
}

/// Ce que montrent la liste des pages et le panneau de gauche.
struct Listes {
    /// Celui demandé, sans la catégorie ni les tags qui n'existent plus.
    filtre: Filtre,
    resultats: Vec<Apercu>,
    categories: Vec<(Etiquette, u32)>,
    tags: Vec<(Etiquette, u32)>,
    nombres: Nombres,
    jours: BTreeSet<NaiveDate>,
    titres: HashSet<String>,
}

impl Listes {
    fn lire(base: &Base, mut filtre: Filtre) -> Resultat<Self> {
        let categories = base.categories()?;
        let tags = base.tags()?;
        // Une catégorie ou un tag disparaît avec sa dernière page.
        if let FiltreCategorie::Une(id) = filtre.categorie
            && !categories.iter().any(|(c, _)| c.id == id)
        {
            filtre.categorie = FiltreCategorie::Toutes;
        }
        filtre.tags.retain(|id| tags.iter().any(|(t, _)| t.id == *id));
        Ok(Self {
            resultats: base.rechercher(&filtre)?,
            nombres: base.compter()?,
            jours: base.jours()?,
            titres: base.cles()?,
            filtre,
            categories,
            tags,
        })
    }
}

/// Une base qui vient d'être ouverte, et ses pages.
type Ouverte = (Base, Listes);

fn avec_listes(base: Base) -> Resultat<Ouverte> {
    let listes = Listes::lire(&base, Filtre::default())?;
    Ok((base, listes))
}

/// Les anciennes versions d'une page, dont une affichée.
struct Historique {
    page: Page,
    /// De la plus récente à la plus ancienne.
    versions: Vec<Version>,
    /// Position dans `versions`.
    choisie: usize,
    /// Contenu de la version choisie.
    document: Document,
}

struct Editeur {
    /// `None` pour une nouvelle page.
    id: Option<i64>,
    titre: String,
    categorie: String,
    /// Séparés par des virgules.
    tags: String,
    /// Pour une page journalière.
    jour: Option<NaiveDate>,
    contenu: String,
    /// Dernière sélection dans le contenu, pour la barre d'outils.
    curseur: Option<CCursorRange>,
    /// Centre de la petite barre d'outils affichée sous un texte sélectionné à
    /// la souris. Il reste fixe quand un outil décale le texte, pour pouvoir
    /// cliquer plusieurs fois au même endroit.
    barre_flottante: Option<f32>,
    /// Outil choisi dans cette barre, appliqué à l'affichage suivant.
    outil_choisi: Option<Outil>,
    /// Le bouton « Image » vient d'être cliqué.
    image_demandee: bool,
    /// Images choisies, en Markdown, insérées à l'affichage suivant.
    images_choisies: Option<String>,
    /// Saisie au dernier enregistrement, pour détecter les modifications.
    origine: Saisie,
    /// La page telle que la base la contenait, pour ne pas écraser sans le dire
    /// une modification faite ailleurs.
    lue: Option<Saisie>,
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
            jour: None,
            contenu: String::new(),
            curseur: None,
            barre_flottante: None,
            outil_choisi: None,
            image_demandee: false,
            images_choisies: None,
            origine: Saisie::default(),
            lue: None,
            document: Document::default(),
            apercu: true,
        };
        editeur.origine = editeur.saisie();
        editeur
    }

    fn du_jour(jour: NaiveDate) -> Self {
        let mut editeur = Self {
            titre: calendrier::titre(jour),
            jour: Some(jour),
            ..Self::nouveau(String::new())
        };
        editeur.origine = editeur.saisie();
        editeur
    }

    fn titree(titre: String) -> Self {
        let mut editeur = Self { titre, ..Self::nouveau(String::new()) };
        editeur.origine = editeur.saisie();
        editeur
    }

    fn modifier(page: &Page) -> Self {
        let mut editeur = Self {
            id: Some(page.id),
            titre: page.titre.clone(),
            categorie: page.categorie.as_ref().map(|c| c.nom.clone()).unwrap_or_default(),
            tags: page.tags.iter().map(|t| t.nom.as_str()).collect::<Vec<_>>().join(", "),
            jour: page.jour,
            contenu: page.contenu.clone(),
            curseur: None,
            barre_flottante: None,
            outil_choisi: None,
            image_demandee: false,
            images_choisies: None,
            origine: Saisie::default(),
            lue: Some(page.saisie()),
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
            jour: self.jour,
        }
    }

    /// Change le jour d'une page journalière. Son titre suit, sauf si
    /// l'utilisateur en a choisi un autre.
    fn changer_jour(&mut self, jour: NaiveDate) {
        if self.jour.is_some_and(|ancien| nettoyer(&self.titre) == calendrier::titre(ancien)) {
            self.titre = calendrier::titre(jour);
        }
        self.jour = Some(jour);
    }

    fn est_modifie(&self) -> bool {
        self.contenu != self.origine.contenu || self.saisie() != self.origine
    }
}

/// Ce que l'utilisateur demande. Exécuté une fois l'affichage terminé, et
/// après confirmation si une page en cours d'édition serait perdue.
#[derive(Clone)]
enum Action {
    Lister(Filtre),
    Ouvrir(i64),
    /// Ouvrir la page journalière de ce jour, ou la créer.
    OuvrirJour(NaiveDate),
    /// Ouvrir la page qui porte ce titre, ou la créer.
    OuvrirTitre(String),
    Creer,
    Modifier(i64),
    /// Afficher les anciennes versions de cette page.
    VoirHistorique(i64),
    /// Remettre la page dans l'état de la version affichée.
    Restaurer,
    /// Enregistrer la page en cours d'édition.
    Enregistrer,
    /// Choisir des images à insérer dans la page en cours d'édition.
    ChoisirImages,
    Supprimer(i64),
    Exporter,
    /// Choisir un fichier, puis demander confirmation avant de l'importer.
    Importer,
    /// Saisir les réglages de la base en ligne.
    ReglerConnexion,
    UtiliserBaseLocale,
    /// Revenir à la base en ligne, avec les derniers réglages s'ils suffisent.
    UtiliserBaseEnLigne,
    /// Choisir un autre dossier pour la base de ce PC.
    ChoisirDossier,
    /// Remplacer l'application par cette version, puis la relancer.
    Installer(VersionPubliee),
    Quitter,
}

/// Saisie des réglages de la base en ligne.
struct Formulaire {
    reglages: Reglages,
    port: String,
    mot_de_passe: String,
    retenir: bool,
    erreur: Option<String>,
}

impl Formulaire {
    fn nouveau(choix: &connexion::Choix) -> Self {
        Self {
            reglages: choix.reglages.clone(),
            port: choix.reglages.port.to_string(),
            mot_de_passe: choix.mot_de_passe().unwrap_or_default(),
            retenir: true,
            erreur: None,
        }
    }

    /// Réglages saisis, ou ce qu'il faut corriger.
    fn verifier(&self) -> Result<Reglages, &'static str> {
        let reglages = Reglages {
            serveur: self.reglages.serveur.trim().to_owned(),
            port: self.port.trim().parse().unwrap_or(0),
            base: self.reglages.base.trim().to_owned(),
            utilisateur: self.reglages.utilisateur.trim().to_owned(),
            securite: self.reglages.securite,
        };
        if reglages.serveur.is_empty() {
            Err("Indiquez l'adresse du serveur.")
        } else if reglages.port == 0 {
            Err("Le port doit être un nombre entre 1 et 65535.")
        } else if reglages.base.is_empty() {
            Err("Indiquez le nom de la base.")
        } else if reglages.utilisateur.is_empty() {
            Err("Indiquez l'utilisateur.")
        } else {
            Ok(reglages)
        }
    }
}

/// Ce que l'interface fait du résultat d'une longue opération.
type Suite = Box<dyn FnOnce(&mut Application) + Send>;

/// Une longue opération, menée sans figer la fenêtre.
struct Tache {
    texte: String,
    /// L'interface reste utilisable. Une action qui a besoin de la base attend
    /// la fin de l'opération.
    en_fond: bool,
    suite: Receiver<Suite>,
}

enum Dialogue {
    Parametres,
    Couleurs(Selecteur),
    Connexion(Box<Formulaire>),
    /// Proposer de copier les pages de ce PC dans une base en ligne vide.
    CopierVersEnLigne {
        pages: u32,
    },
    /// Confirmer le nouveau dossier de la base de ce PC.
    ChangerDossier {
        dossier: PathBuf,
        /// Nombre de pages du wiki qui s'y trouve déjà.
        pages: Option<u32>,
    },
    Abandonner(Action),
    /// La page à enregistrer a été modifiée ailleurs entre-temps.
    Conflit {
        page: i64,
        /// À faire une fois la page enregistrée.
        puis: Option<Action>,
    },
    Supprimer {
        id: i64,
        titre: String,
    },
    Importer(Box<Import>),
    /// Proposer d'installer une nouvelle version.
    MettreAJour(VersionPubliee),
    /// Choisir une version précédente à installer.
    Revenir {
        versions: Vec<VersionPubliee>,
        /// Position dans `versions`.
        choisie: usize,
    },
    /// Compte rendu d'une opération réussie.
    Information {
        titre: &'static str,
        lignes: Vec<String>,
    },
}

pub struct Application {
    ctx: Context,
    /// Remplacée par une base vide pendant qu'une opération s'en sert.
    base: Base,
    en_ligne: bool,
    /// Dossier de la base de ce PC, et celui des réglages.
    emplacement: Emplacement,
    /// Fichier de l'application, à remplacer pour la mettre à jour.
    executable: PathBuf,
    /// Images de la base utilisée.
    images: PathBuf,
    choix: connexion::Choix,
    couleurs: Couleurs,
    /// Dernières couleurs enregistrées.
    couleurs_gardees: Couleurs,
    tache: Option<Tache>,
    /// Action déjà confirmée, qui attend la fin de l'opération en cours.
    suivante: Option<Action>,
    /// Le filtre a changé pendant une opération : relire les résultats, et aussi
    /// le panneau de gauche si c'est vrai.
    liste_a_relire: Option<bool>,
    /// Affichages pendant lesquels placer le curseur dans le contenu. Un seul ne
    /// suffit pas : egui le refuse tant que le message d'attente vient de se
    /// fermer.
    activer_contenu: u8,
    /// Contenu affiché dont les images sont peut-être à télécharger.
    images_a_verifier: Option<String>,
    vue: Vue,
    filtre: Filtre,
    resultats: Vec<Apercu>,
    categories: Vec<(Etiquette, u32)>,
    tags: Vec<(Etiquette, u32)>,
    nombres: Nombres,
    /// Jours qui ont déjà une page journalière.
    jours: BTreeSet<NaiveDate>,
    /// Clés des titres de toutes les pages, pour les liens entre elles.
    titres: HashSet<String>,
    /// Dernier ordre choisi pour les pages journalières.
    ordre: Ordre,
    dialogue: Option<Dialogue>,
    erreur: Option<String>,
    fermeture_confirmee: bool,
}

impl Application {
    pub fn new(
        emplacement: Emplacement,
        executable: PathBuf,
        ctx: &Context,
    ) -> Result<Self, Erreur> {
        let mut application = Self {
            ctx: ctx.clone(),
            base: Base::absente()?,
            en_ligne: false,
            images: emplacement.images(),
            emplacement,
            executable,
            choix: connexion::Choix::default(),
            couleurs: Couleurs::default(),
            couleurs_gardees: Couleurs::default(),
            tache: None,
            suivante: None,
            liste_a_relire: None,
            activer_contenu: 0,
            images_a_verifier: None,
            vue: Vue::Liste,
            filtre: Filtre::default(),
            resultats: Vec::new(),
            categories: Vec::new(),
            tags: Vec::new(),
            nombres: Nombres::default(),
            jours: BTreeSet::new(),
            titres: HashSet::new(),
            ordre: Ordre::default(),
            dialogue: None,
            erreur: None,
            fermeture_confirmee: false,
        };
        let choix = connexion::Choix::lire(application.emplacement.reglages());
        application.choix = application.retenir_erreur(choix).unwrap_or_default();
        let couleurs = Couleurs::lire(application.emplacement.reglages());
        application.couleurs = application.retenir_erreur(couleurs).unwrap_or_default();
        application.couleurs_gardees = application.couleurs.clone();
        application.couleurs.appliquer(ctx);
        // Même si la base en ligne est choisie, pour reprendre l'ancien wiki.
        application.ouvrir_base_locale(|application, resultat| {
            if application.choix.en_ligne {
                application.vue = Vue::Deconnectee;
                application.reconnecter();
            } else {
                application.afficher_base_locale(resultat);
            }
        });
        Ok(application)
    }

    /// Mène `travail` à part, puis applique son résultat. En attendant, un
    /// message s'affiche et l'interface est bloquée.
    fn lancer<S>(&mut self, texte: impl Into<String>, travail: impl FnOnce() -> S + Send + 'static)
    where
        S: FnOnce(&mut Self) + Send + 'static,
    {
        self.demarrer(texte.into(), false, travail);
    }

    fn demarrer<S>(
        &mut self,
        texte: String,
        en_fond: bool,
        travail: impl FnOnce() -> S + Send + 'static,
    ) where
        S: FnOnce(&mut Self) + Send + 'static,
    {
        let (envoi, suite) = mpsc::channel::<Suite>();
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            // Échoue seulement si l'application se ferme.
            let _ = envoi.send(Box::new(travail()));
            ctx.request_repaint();
        });
        match suite.recv_timeout(if en_fond { ATTENTE_EN_FOND } else { ATTENTE_DISCRETE }) {
            Ok(suite) => suite(self),
            Err(RecvTimeoutError::Timeout) => self.tache = Some(Tache { texte, en_fond, suite }),
            Err(RecvTimeoutError::Disconnected) => panic!("une opération s'est arrêtée"),
        }
    }

    /// Comme [`Self::lancer`], pour un travail qui se sert de la base.
    fn lancer_avec_base<T: Send + 'static>(
        &mut self,
        texte: &str,
        travail: impl FnOnce(&mut Base) -> Resultat<T> + Send + 'static,
        suite: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        self.demarrer_avec_base(texte, false, travail, suite);
    }

    /// Comme [`Self::lancer_avec_base`], sans bloquer l'interface.
    fn lancer_en_fond<T: Send + 'static>(
        &mut self,
        texte: &str,
        travail: impl FnOnce(&mut Base) -> Resultat<T> + Send + 'static,
        suite: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        self.demarrer_avec_base(texte, true, travail, suite);
    }

    fn demarrer_avec_base<T: Send + 'static>(
        &mut self,
        texte: &str,
        en_fond: bool,
        travail: impl FnOnce(&mut Base) -> Resultat<T> + Send + 'static,
        suite: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        debug_assert!(self.tache.is_none(), "la base est déjà utilisée");
        let Some(absente) = self.retenir_erreur(Base::absente()) else { return };
        let mut base = std::mem::replace(&mut self.base, absente);
        self.demarrer(texte.to_owned(), en_fond, move || {
            let resultat = travail(&mut base);
            move |application: &mut Self| {
                application.base = base;
                match application.retenir_erreur(resultat) {
                    Some(valeur) => suite(application, valeur),
                    // Sinon, il cacherait l'erreur.
                    None => application.dialogue = None,
                }
            }
        });
    }

    fn suivre_tache(&mut self) {
        let Some(tache) = &self.tache else { return };
        match tache.suite.try_recv() {
            Ok(suite) => {
                self.tache = None;
                suite(self);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => panic!("une opération s'est arrêtée"),
        }
    }

    /// Vrai s'il faut attendre la fin de l'opération en cours pour continuer.
    fn doit_attendre(&self) -> bool {
        self.tache.as_ref().is_some_and(|tache| {
            !tache.en_fond || self.suivante.is_some() || self.dialogue.is_some()
        })
    }

    // --------------------------------------------------------- Base en ligne

    /// Se connecte avec les derniers réglages.
    fn reconnecter(&mut self) {
        self.erreur = None;
        match self.choix.mot_de_passe() {
            Some(mot_de_passe) => {
                let reglages = self.choix.reglages.clone();
                self.connecter(reglages, mot_de_passe, |application, resultat| match resultat {
                    Ok(ouverte) => application.passer_en_ligne(ouverte),
                    Err(erreur) => application.erreur = Some(erreur.to_string()),
                });
            }
            None => self.regler_connexion(),
        }
    }

    fn regler_connexion(&mut self) {
        self.dialogue = Some(Dialogue::Connexion(Box::new(Formulaire::nouveau(&self.choix))));
    }

    /// Se connecte avec les réglages saisis, et les garde s'ils sont bons.
    fn valider_connexion(&mut self, mut formulaire: Box<Formulaire>) {
        let reglages = match formulaire.verifier() {
            Ok(reglages) => reglages,
            Err(erreur) => {
                formulaire.erreur = Some(erreur.to_owned());
                self.dialogue = Some(Dialogue::Connexion(formulaire));
                return;
            }
        };
        let mot_de_passe = formulaire.mot_de_passe.clone();
        self.connecter(
            reglages.clone(),
            mot_de_passe,
            move |application, resultat| match resultat {
                Ok(ouverte) => {
                    let mot_de_passe =
                        formulaire.retenir.then_some(formulaire.mot_de_passe.as_str());
                    application.choix = connexion::Choix::en_ligne(reglages, mot_de_passe);
                    application.passer_en_ligne(ouverte);
                    let resultat = application.choix.ecrire(application.emplacement.reglages());
                    application.retenir_erreur(resultat);
                    application.proposer_copie();
                    if application.erreur.is_some() {
                        application.dialogue = None;
                    }
                }
                Err(erreur) => {
                    formulaire.erreur = Some(erreur.to_string());
                    application.dialogue = Some(Dialogue::Connexion(formulaire));
                }
            },
        );
    }

    fn connecter(
        &mut self,
        reglages: Reglages,
        mot_de_passe: String,
        suite: impl FnOnce(&mut Self, Resultat<Ouverte>) + Send + 'static,
    ) {
        self.lancer(format!("Connexion à {}…", reglages.serveur), move || {
            let ouverte = Base::ouvrir_en_ligne(&reglages, &mot_de_passe).and_then(avec_listes);
            move |application: &mut Self| suite(application, ouverte)
        });
    }

    fn passer_en_ligne(&mut self, ouverte: Ouverte) {
        let dossier = self.choix.reglages.nom_de_dossier();
        let images = self.emplacement.reglages().join("images-en-ligne").join(dossier);
        self.changer_de_base(ouverte, images);
        self.en_ligne = true;
    }

    /// Se reconnecte sans rien demander si le mot de passe est retenu.
    fn utiliser_base_en_ligne(&mut self) {
        if self.choix.mot_de_passe().is_some() {
            self.valider_connexion(Box::new(Formulaire::nouveau(&self.choix)));
        } else {
            self.regler_connexion();
        }
    }

    fn changer_de_base(&mut self, (base, listes): Ouverte, images: PathBuf) {
        self.base = base;
        self.images = images;
        self.vue = Vue::Liste;
        self.liste_a_relire = None;
        // Un autre wiki peut avoir des images différentes au même endroit.
        self.ctx.forget_all_images();
        self.montrer_listes(listes);
    }

    // ------------------------------------------------------- Base de ce PC

    fn utiliser_base_locale(&mut self) {
        self.erreur = None;
        self.ouvrir_base_locale(Self::afficher_base_locale);
    }

    /// `suite` reçoit aussi le dossier de l'ancien wiki, s'il vient d'être copié.
    fn ouvrir_base_locale(
        &mut self,
        suite: impl FnOnce(&mut Self, Resultat<(Ouverte, Option<PathBuf>)>) + Send + 'static,
    ) {
        let mut emplacement = self.emplacement.clone();
        self.lancer("Ouverture du wiki…", move || {
            let resultat =
                emplacement.ouvrir().and_then(|(base, repris)| Ok((avec_listes(base)?, repris)));
            move |application: &mut Self| {
                application.emplacement = emplacement;
                suite(application, resultat);
            }
        });
    }

    fn afficher_base_locale(&mut self, resultat: Resultat<(Ouverte, Option<PathBuf>)>) {
        let absente = Base::absente();
        match self.retenir_erreur(resultat) {
            Some((ouverte, repris)) => {
                self.passer_en_local(ouverte);
                if let Some(ancien) = repris {
                    self.dialogue = Some(Dialogue::Information {
                        titre: "Votre wiki a changé de dossier",
                        lignes: vec![
                            "Vos pages, vos images et vos sauvegardes ont été copiées dans :"
                                .to_owned(),
                            self.emplacement.dossier().display().to_string(),
                            format!(
                                "L'ancien dossier n'a pas été modifié, mais il ne sert plus : {}",
                                ancien.display()
                            ),
                        ],
                    });
                }
            }
            None => {
                if let Some(absente) = self.retenir_erreur(absente) {
                    self.base = absente;
                }
                self.en_ligne = false;
                self.vue = Vue::Introuvable;
                self.dialogue = None;
            }
        }
    }

    fn passer_en_local(&mut self, ouverte: Ouverte) {
        self.changer_de_base(ouverte, self.emplacement.images());
        self.en_ligne = false;
        if self.choix.en_ligne {
            self.choix.en_ligne = false;
            let resultat = self.choix.ecrire(self.emplacement.reglages());
            if self.retenir_erreur(resultat).is_none() {
                self.dialogue = None;
            }
        }
    }

    /// Fait choisir un dossier, puis demande quoi y mettre.
    fn choisir_dossier(&mut self, fenetre: &eframe::Frame) {
        let choix = rfd::FileDialog::new()
            .set_parent(fenetre)
            .set_title("Choisir le dossier du wiki")
            .set_directory(self.emplacement.dossier())
            .pick_folder();
        let Some(choisi) = choix else { return };
        let destination = self.emplacement.destination(&choisi);
        let Some(destination) = self.retenir_erreur(destination) else { return };
        let Some(dossier) = destination else {
            if matches!(self.vue, Vue::Introuvable) {
                self.utiliser_base_locale();
            } else {
                self.dialogue = Some(Dialogue::Information {
                    titre: "Rien à changer",
                    lignes: vec!["Votre wiki se trouve déjà dans ce dossier.".to_owned()],
                });
            }
            return;
        };
        self.proposer_dossier(dossier);
    }

    /// Demande quoi mettre dans ce dossier, d'après ce qu'il contient.
    fn proposer_dossier(&mut self, dossier: PathBuf) {
        let pages = emplacement::compter(&dossier);
        if let Some(pages) = self.retenir_erreur(pages) {
            self.dialogue = Some(Dialogue::ChangerDossier { dossier, pages });
        }
    }

    fn changer_dossier(&mut self, dossier: PathBuf, remplissage: Remplissage) {
        self.erreur = None;
        let mut emplacement = self.emplacement.clone();
        let texte = match remplissage {
            Remplissage::Copier => "Copie de votre wiki…",
            Remplissage::Garder => "Ouverture du wiki…",
        };
        self.lancer(texte, move || {
            let resultat = emplacement.changer(&dossier, remplissage).and_then(avec_listes);
            move |application: &mut Self| {
                let Some(ouverte) = application.retenir_erreur(resultat) else { return };
                let introuvable = matches!(application.vue, Vue::Introuvable);
                let ancien = std::mem::replace(&mut application.emplacement, emplacement);
                application.passer_en_local(ouverte);
                if application.erreur.is_some() {
                    return;
                }
                if introuvable {
                    // Le choix ne vient pas des paramètres.
                    return;
                }
                application.dialogue = Some(match remplissage {
                    Remplissage::Copier => Dialogue::Information {
                        titre: "Dossier changé",
                        lignes: vec![
                            "Votre wiki se trouve maintenant dans :".to_owned(),
                            dossier.display().to_string(),
                            format!(
                                "Les pages laissées dans l'ancien dossier ne changeront plus : {}",
                                ancien.dossier().display()
                            ),
                        ],
                    },
                    Remplissage::Garder => Dialogue::Parametres,
                });
            }
        });
    }

    /// Une base en ligne toute neuve est vide : les pages de ce PC peuvent y
    /// être copiées.
    fn proposer_copie(&mut self) {
        let inconnue = self.emplacement.est_illisible();
        if self.erreur.is_some() || self.nombres.total > 0 || inconnue {
            return;
        }
        let pages = emplacement::compter(self.emplacement.dossier());
        if let Some(pages) = self.retenir_erreur(pages).flatten().filter(|n| *n > 0) {
            self.dialogue = Some(Dialogue::CopierVersEnLigne { pages });
        }
    }

    fn copier_vers_en_ligne(&mut self) {
        let (emplacement, images) = (self.emplacement.clone(), self.images.clone());
        self.lancer_avec_base(
            "Copie de vos pages dans la base en ligne…",
            move |base| {
                let locale = Base::ouvrir(&emplacement.base())?;
                let copie = emplacement.dossier().join("copie-vers-en-ligne.db");
                echange::exporter(&locale, &emplacement.images(), &copie)?;
                let bilan = Import::preparer(base, &copie)
                    .and_then(|import| import.fusionner(base, &images, Mode::Ajouter));
                // Un reste de copie ne gêne pas : la prochaine le remplacera.
                let _ = std::fs::remove_file(&copie);
                Ok((bilan?, Listes::lire(base, Filtre::default())?))
            },
            |application, (bilan, listes)| {
                application.montrer_listes(listes);
                let mut lignes = decrire(&bilan, Temps::Passe);
                lignes.push("Les pages de ce PC n'ont pas changé.".to_owned());
                application.dialogue =
                    Some(Dialogue::Information { titre: "Copie terminée", lignes });
            },
        );
    }

    /// Télécharge les images de la page affichée que ce PC n'a pas encore.
    fn verifier_images(&mut self) {
        if self.tache.is_some() {
            return;
        }
        let Some(contenu) = self.images_a_verifier.take() else { return };
        let noms: Vec<String> = markdown::images(&contenu).into_iter().collect();
        if !self.en_ligne || noms.is_empty() {
            return;
        }
        let images = self.images.clone();
        self.lancer_en_fond(
            "Téléchargement des images…",
            move |base| {
                let manquantes = base.images_a_telecharger(&images, &noms)?;
                base.telecharger_images(&images, &manquantes)?;
                Ok(!manquantes.is_empty())
            },
            |application, nouvelles| {
                if nouvelles {
                    application.ctx.forget_all_images();
                }
            },
        );
    }

    /// Relit les pages qui correspondent au filtre, et le reste si `tout`.
    fn relire_liste(&mut self, tout: bool) {
        if self.tache.is_some() {
            // Pendant la frappe d'une recherche, seul le dernier texte compte.
            self.liste_a_relire = Some(tout || self.liste_a_relire == Some(true));
            return;
        }
        let filtre = self.filtre.clone();
        if tout {
            self.lancer_en_fond(
                "Recherche…",
                move |base| Listes::lire(base, filtre),
                Self::montrer_listes,
            );
        } else {
            self.lancer_en_fond(
                "Recherche…",
                move |base| base.rechercher(&filtre),
                |application, resultats| application.resultats = resultats,
            );
        }
    }

    fn montrer_listes(&mut self, listes: Listes) {
        let Listes { filtre, resultats, categories, tags, nombres, jours, titres } = listes;
        // Sinon, l'utilisateur en a déjà choisi un autre.
        if self.liste_a_relire.is_none() {
            self.filtre = filtre;
            self.ordre = self.filtre.journal.unwrap_or(self.ordre);
        }
        self.resultats = resultats;
        self.categories = categories;
        self.tags = tags;
        self.nombres = nombres;
        self.jours = jours;
        self.titres = titres;
    }

    fn retenir_erreur<T, E: Display>(&mut self, resultat: Result<T, E>) -> Option<T> {
        match resultat {
            Ok(valeur) => Some(valeur),
            Err(erreur) => {
                self.erreur = Some(erreur.to_string());
                None
            }
        }
    }

    /// Applique les couleurs choisies, et les garde une fois la souris relâchée.
    fn suivre_couleurs(&mut self, ctx: &Context) {
        if self.couleurs == self.couleurs_gardees || ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        self.couleurs_gardees = self.couleurs.clone();
        let resultat = self.couleurs.ecrire(self.emplacement.reglages());
        self.retenir_erreur(resultat);
    }

    fn modifications_en_cours(&self) -> bool {
        matches!(&self.vue, Vue::Edition(editeur) if editeur.est_modifie())
    }

    fn demander(&mut self, action: Action, ctx: &Context, fenetre: &eframe::Frame) {
        if self.modifications_en_cours() {
            self.dialogue = Some(Dialogue::Abandonner(action));
        } else {
            self.executer(action, ctx, fenetre);
        }
    }

    fn executer(&mut self, action: Action, ctx: &Context, fenetre: &eframe::Frame) {
        if self.tache.is_some() && !matches!(action, Action::Lister(_)) {
            self.suivante = Some(action);
            return;
        }
        self.erreur = None;
        match action {
            Action::Lister(filtre) => {
                // Pendant la frappe d'une recherche, le reste n'est pas relu :
                // une base en ligne répond moins vite.
                let frappe = matches!(self.vue, Vue::Liste)
                    && filtre.texte != self.filtre.texte
                    && filtre == Filtre { texte: filtre.texte.clone(), ..self.filtre.clone() };
                self.filtre = filtre;
                self.vue = Vue::Liste;
                self.relire_liste(!frappe);
            }
            Action::Ouvrir(id) => self.ouvrir(id),
            Action::OuvrirJour(jour) => self.ouvrir_ou_creer(
                move |base| base.page_du_jour(jour),
                move || Editeur::du_jour(jour),
            ),
            Action::OuvrirTitre(titre) => {
                let cherche = titre.clone();
                self.ouvrir_ou_creer(
                    move |base| base.page_titree(&cherche),
                    move || Editeur::titree(titre),
                );
            }
            Action::Creer => {
                // Reprend la catégorie que l'utilisateur est en train de consulter.
                let categorie = match self.filtre.categorie {
                    FiltreCategorie::Une(id) => self.categories.iter().find(|(c, _)| c.id == id),
                    _ => None,
                };
                let nom = categorie.map(|(c, _)| c.nom.clone()).unwrap_or_default();
                self.editer(Editeur::nouveau(nom));
                ctx.memory_mut(|m| m.request_focus(Id::unique("titre")));
            }
            Action::Modifier(id) => {
                self.lancer_avec_base(
                    "Ouverture de la page…",
                    move |base| base.lire(id),
                    |application, page| {
                        application.images_a_verifier = Some(page.contenu.clone());
                        application.editer(Editeur::modifier(&page));
                    },
                );
            }
            Action::VoirHistorique(id) => self.lancer_avec_base(
                "Ouverture de l'historique…",
                move |base| Ok((base.lire(id)?, base.versions(id)?)),
                |application, (page, versions)| {
                    let contenu = versions.first().map(|v| v.saisie.contenu.clone());
                    let document = contenu.as_deref().map(Document::analyser).unwrap_or_default();
                    application.images_a_verifier = contenu;
                    let historique = Historique { page, versions, choisie: 0, document };
                    application.vue = Vue::Historique(Box::new(historique));
                },
            ),
            Action::Restaurer => self.restaurer(),
            Action::Enregistrer => self.enregistrer(false, None),
            Action::ChoisirImages => self.choisir_images(fenetre),
            Action::Supprimer(id) => {
                let filtre = self.filtre.clone();
                self.lancer_avec_base(
                    "Suppression…",
                    move |base| {
                        base.supprimer(id)?;
                        Listes::lire(base, filtre)
                    },
                    |application, listes| {
                        application.vue = Vue::Liste;
                        application.montrer_listes(listes);
                    },
                );
            }
            Action::Exporter => self.exporter(fenetre),
            Action::Importer => {
                let choix = choisir_fichier(fenetre).set_title("Importer une base").pick_file();
                if let Some(fichier) = choix {
                    self.lancer_avec_base(
                        "Lecture du fichier…",
                        move |base| Import::preparer(base, &fichier),
                        |application, import| {
                            application.dialogue = Some(Dialogue::Importer(Box::new(import)));
                        },
                    );
                }
            }
            Action::ReglerConnexion => self.regler_connexion(),
            Action::UtiliserBaseLocale => self.utiliser_base_locale(),
            Action::UtiliserBaseEnLigne => self.utiliser_base_en_ligne(),
            Action::ChoisirDossier => self.choisir_dossier(fenetre),
            Action::Installer(version) => self.installer(version),
            Action::Quitter => self.quitter(),
        }
    }

    fn quitter(&mut self) {
        self.fermeture_confirmee = true;
        self.ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn chercher_mise_a_jour(&mut self) {
        self.lancer("Recherche d'une mise à jour…", || {
            let resultat = mise_a_jour::chercher();
            move |application: &mut Self| {
                let trouvee = application.retenir_erreur(resultat);
                // En cas d'erreur, les paramètres la cacheraient.
                application.dialogue = trouvee.map(|trouvee| match trouvee {
                    Some(mise_a_jour) => Dialogue::MettreAJour(mise_a_jour),
                    None => Dialogue::Information {
                        titre: "L'application est à jour",
                        lignes: vec![format!(
                            "Vous avez la dernière version, {}.",
                            Numero::actuel()
                        )],
                    },
                });
            }
        });
    }

    fn chercher_versions_precedentes(&mut self) {
        self.lancer("Recherche des versions précédentes…", || {
            let resultat = mise_a_jour::precedentes();
            move |application: &mut Self| {
                let versions = application.retenir_erreur(resultat);
                application.dialogue = versions.map(|versions| {
                    if versions.is_empty() {
                        Dialogue::Information {
                            titre: "Aucune version précédente",
                            lignes: vec![
                                "Aucune version plus ancienne ne sait ouvrir votre wiki actuel."
                                    .to_owned(),
                            ],
                        }
                    } else {
                        Dialogue::Revenir { versions, choisie: 0 }
                    }
                });
            }
        });
    }

    fn installer(&mut self, version: VersionPubliee) {
        // Sinon, il cacherait une erreur.
        self.dialogue = None;
        let executable = self.executable.clone();
        self.lancer(format!("Installation de la version {}…", version.version), move || {
            let resultat =
                version.installer(&executable).and_then(|()| mise_a_jour::relancer(&executable));
            move |application: &mut Self| {
                if application.retenir_erreur(resultat).is_some() {
                    application.quitter();
                }
            }
        });
    }

    fn editer(&mut self, editeur: Editeur) {
        self.vue = Vue::Edition(Box::new(editeur));
        // Sinon, Ctrl+Z ramènerait le contenu de la page modifiée avant.
        TextEditState::default().store(&self.ctx, Id::unique(CONTENU));
    }

    fn ouvrir(&mut self, id: i64) {
        self.lancer_avec_base(
            "Ouverture de la page…",
            move |base| Lecture::lire(base, id),
            Self::montrer_page,
        );
    }

    /// Ouvre la page que `chercher` trouve, ou commence celle de `creer`.
    fn ouvrir_ou_creer(
        &mut self,
        chercher: impl FnOnce(&Base) -> Resultat<Option<i64>> + Send + 'static,
        creer: impl FnOnce() -> Editeur + Send + 'static,
    ) {
        self.lancer_avec_base(
            "Ouverture de la page…",
            move |base| chercher(base)?.map(|id| Lecture::lire(base, id)).transpose(),
            |application, lecture| match lecture {
                Some(lecture) => application.montrer_page(lecture),
                None => {
                    application.editer(creer());
                    application.activer_contenu = 2;
                }
            },
        );
    }

    fn montrer_page(&mut self, lecture: Lecture) {
        self.images_a_verifier = Some(lecture.page.contenu.clone());
        self.vue = Vue::Lecture(Box::new(lecture));
    }

    fn restaurer(&mut self) {
        let Vue::Historique(historique) = &self.vue else { return };
        let Some(version) = historique.versions.get(historique.choisie).cloned() else { return };
        let (page, filtre) = (historique.page.id, self.filtre.clone());
        self.lancer_avec_base(
            "Restauration…",
            move |base| {
                base.restaurer(page, &version)?;
                let lecture = Lecture::lire(base, page)?;
                let ecarts = ecarts_de_restauration(&lecture.page, &version.saisie);
                Ok((lecture, ecarts, Listes::lire(base, filtre)?))
            },
            |application, (lecture, lignes, listes)| {
                application.montrer_page(lecture);
                application.montrer_listes(listes);
                if !lignes.is_empty() {
                    application.dialogue =
                        Some(Dialogue::Information { titre: "Version restaurée", lignes });
                }
            },
        );
    }

    fn exporter(&mut self, fenetre: &eframe::Frame) {
        let choix = choisir_fichier(fenetre)
            .set_title("Exporter la base")
            .set_file_name(Local::now().format("wiki %Y-%m-%d.db").to_string())
            .save_file();
        let Some(fichier) = choix else { return };
        // Vérifié ici aussi, car la base en ligne ne sait rien de ce fichier.
        if est_le_meme_fichier(&fichier, &self.emplacement.base()) {
            self.retenir_erreur::<(), _>(Err(Erreur::FichierDuWiki));
            return;
        }
        let images = self.images.clone();
        let destination = fichier.clone();
        self.lancer_avec_base(
            "Export en cours…",
            move |base| echange::exporter(base, &images, &destination),
            move |application, (pages, images)| {
                application.dialogue = Some(Dialogue::Information {
                    titre: "Export terminé",
                    lignes: vec![
                        format!("Le fichier contient {}.", contenu_du_fichier(pages, images)),
                        fichier.display().to_string(),
                    ],
                });
            },
        );
    }

    fn importer(&mut self, import: Box<Import>, mode: Mode) {
        let images = self.images.clone();
        let sauvegardes = self.emplacement.dossier().join("sauvegardes");
        self.lancer_avec_base(
            "Import en cours…",
            move |base| {
                // Un échec n'arrête pas ici : des images ont pu changer.
                let resultat = import.appliquer(base, &images, &sauvegardes, mode);
                Ok(resultat.and_then(|fait| Ok((fait, Listes::lire(base, Filtre::default())?))))
            },
            |application, resultat| {
                application.ctx.forget_all_images();
                let Some(((bilan, sauvegarde), listes)) = application.retenir_erreur(resultat)
                else {
                    return;
                };
                application.vue = Vue::Liste;
                application.montrer_listes(listes);
                let mut lignes = decrire(&bilan, Temps::Passe);
                lignes.push(format!(
                    "Votre ancien wiki est sauvegardé dans {}",
                    sauvegarde.display()
                ));
                application.dialogue =
                    Some(Dialogue::Information { titre: "Import terminé", lignes });
            },
        );
    }

    /// Fait choisir des images, les copie avec les données du wiki, puis les
    /// insère dans la page en cours d'édition.
    fn choisir_images(&mut self, fenetre: &eframe::Frame) {
        let choix = rfd::FileDialog::new()
            .set_parent(fenetre)
            .set_title("Insérer des images")
            .add_filter("Images", &images::EXTENSIONS)
            .pick_files();
        let Some(fichiers) = choix else { return };
        self.erreur = None;
        let images = self.images.clone();
        self.lancer_avec_base(
            "Ajout des images…",
            move |base| {
                // Une image refusée n'empêche pas d'insérer les autres.
                let ajouts = fichiers.iter().map(|f| images::ajouter(base, &images, f));
                Ok(ajouts.collect::<Vec<_>>())
            },
            |application, ajouts| {
                let mut ajoutees = Vec::new();
                for ajout in ajouts {
                    ajoutees.extend(application.retenir_erreur(ajout));
                }
                if let Vue::Edition(editeur) = &mut application.vue
                    && !ajoutees.is_empty()
                {
                    editeur.images_choisies = Some(ajoutees.join("\n\n"));
                }
                application.ctx.request_repaint();
            },
        );
    }

    /// Enregistre la page en cours d'édition, puis fait l'action demandée. En cas
    /// d'échec, l'éditeur reste ouvert avec son contenu. `remplacer` enregistre
    /// même si la page a été modifiée ailleurs.
    fn enregistrer(&mut self, remplacer: bool, puis: Option<Action>) {
        let Vue::Edition(editeur) = &self.vue else { return };
        let (id, saisie) = (editeur.id, editeur.saisie());
        let lue = editeur.lue.clone().filter(|_| !remplacer);
        let filtre = self.filtre.clone();
        self.erreur = None;
        self.lancer_avec_base(
            "Enregistrement…",
            move |base| {
                let id = match base.enregistrer_depuis(id, &saisie, lue.as_ref()) {
                    Err(Erreur::PageModifiee) => return Ok(None),
                    resultat => resultat?,
                };
                // La page est enregistrée, même si la suite échoue.
                Ok(Some((Lecture::lire(base, id), Listes::lire(base, filtre))))
            },
            move |application, enregistree| {
                // La fermeture de la fenêtre a pu être demandée entre-temps.
                let puis = match application.dialogue.take() {
                    Some(Dialogue::Abandonner(action)) => Some(action),
                    _ => puis,
                };
                let Some((lecture, listes)) = enregistree else {
                    if let Some(page) = id {
                        application.dialogue = Some(Dialogue::Conflit { page, puis });
                    }
                    return;
                };
                application.vue = Vue::Liste;
                if let Some(lecture) = application.retenir_erreur(lecture) {
                    application.montrer_page(lecture);
                }
                if let Some(listes) = application.retenir_erreur(listes) {
                    application.montrer_listes(listes);
                }
                application.suivante = puis;
                application.ctx.request_repaint();
            },
        );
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
            let largeur = (ui.available_width() - 456.0).clamp(160.0, 520.0);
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
                let bouton = ui
                    .button("Note du jour")
                    .on_hover_text("Ouvrir ou créer la note d'aujourd'hui (Ctrl+J)");
                if bouton.clicked() || ui.input_mut(|i| i.consume_shortcut(&PAGE_DU_JOUR)) {
                    actions.push(Action::OuvrirJour(calendrier::aujourdhui()));
                }
                if ui.button("Paramètres").clicked() {
                    self.dialogue = Some(Dialogue::Parametres);
                }
            });
        });
    }

    fn panneau_lateral(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            // Hors de la liste, rien n'est surligné : un clic y ramène.
            let dans_la_liste = matches!(self.vue, Vue::Liste);
            let journal = self.filtre.journal.is_some();

            if self.en_ligne {
                titre_de_section(ui, "Base en ligne");
                let Reglages { serveur, base, .. } = &self.choix.reglages;
                ui.add(
                    Label::new(RichText::new(format!("{base} sur {serveur}")).weak()).truncate(),
                );
                ui.add_space(18.0);
            }

            titre_de_section(ui, "Journal");
            let choisie = dans_la_liste && journal;
            let nombre = self.nombres.journalieres;
            if ligne_laterale(ui, "Notes Journalières", nombre, choisie).clicked() {
                actions.push(Action::Lister(Filtre {
                    categorie: FiltreCategorie::Toutes,
                    journal: Some(self.ordre),
                    ..self.filtre.clone()
                }));
            }

            ui.add_space(18.0);
            titre_de_section(ui, "Catégories");
            let mut ligne = |ui: &mut Ui, nom: &str, nombre: u32, categorie| {
                let choisie = dans_la_liste && !journal && self.filtre.categorie == categorie;
                if ligne_laterale(ui, nom, nombre, choisie).clicked() {
                    actions.push(Action::Lister(Filtre {
                        categorie,
                        journal: None,
                        ..self.filtre.clone()
                    }));
                }
            };
            ligne(ui, "Toutes les pages", self.nombres.total, FiltreCategorie::Toutes);
            for (categorie, nombre) in &self.categories {
                ligne(ui, &categorie.nom, *nombre, FiltreCategorie::Une(categorie.id));
            }
            let sans = self.nombres.sans_categorie;
            if sans > 0 && !self.categories.is_empty() {
                ligne(ui, "Sans catégorie", sans, FiltreCategorie::Sans);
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
                if self.filtre.journal.is_some() && self.nombres.journalieres == 0 {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.heading("Aucune note journalière");
                        ui.label("Créez une note par jour, puis retrouvez-les ici par date.");
                        ui.add_space(10.0);
                        if ui.add(bouton_principal(ui, "Créer la note du jour")).clicked() {
                            actions.push(Action::OuvrirJour(calendrier::aujourdhui()));
                        }
                        actions.extend(self.choisir_un_jour(ui));
                    });
                    return;
                }
                if self.nombres.total == 0 {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.heading("Votre wiki est vide");
                        ui.label("Créez une première page pour commencer.");
                        ui.add_space(10.0);
                        if ui.add(bouton_principal(ui, "Créer une page")).clicked() {
                            actions.push(Action::Creer);
                        }
                        if ui.button("Importer une base…").clicked() {
                            actions.push(Action::Importer);
                        }
                    });
                    return;
                }

                if let Some(ordre) = self.filtre.journal {
                    ui.horizontal(|ui| {
                        if let Some(ordre) = choisir_ordre(ui, ordre) {
                            actions.push(Action::Lister(Filtre {
                                journal: Some(ordre),
                                ..self.filtre.clone()
                            }));
                        }
                        actions.extend(self.choisir_un_jour(ui));
                    });
                    ui.add_space(4.0);
                }
                let filtre_actif = self.filtre != Filtre::default();
                ui.horizontal(|ui| {
                    let nombre = match self.resultats.len() {
                        _ if self.tache.is_some() => "Recherche…".to_owned(),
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

    fn deconnectee(&mut self, ui: &mut Ui) {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| {
            ui.heading("La base en ligne n'est pas connectée");
            let Reglages { serveur, base, .. } = &self.choix.reglages;
            ui.label(format!("{base} sur {serveur}"));
            ui.add_space(10.0);
            if ui.add(bouton_principal(ui, "Réessayer")).clicked() {
                self.reconnecter();
            }
            if ui.button("Modifier la connexion…").clicked() {
                self.regler_connexion();
            }
            if ui
                .button("Utiliser la base de ce PC")
                .on_hover_text("Les pages de la base en ligne n'y sont pas")
                .clicked()
            {
                self.utiliser_base_locale();
            }
            self.proposer_de_revenir(ui);
        });
    }

    fn introuvable(&mut self, ui: &mut Ui, fenetre: &eframe::Frame) {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| {
            ui.heading("Le wiki de ce PC ne s'ouvre pas");
            ui.label(self.emplacement.dossier().display().to_string());
            ui.add_space(10.0);
            if self.emplacement.est_illisible() {
                if ui.add(bouton_principal(ui, "Utiliser le dossier habituel…")).clicked() {
                    self.proposer_dossier(self.emplacement.reglages().to_owned());
                }
            } else if ui.add(bouton_principal(ui, "Réessayer")).clicked() {
                self.utiliser_base_locale();
            }
            if ui.button("Choisir un autre dossier…").clicked() {
                self.choisir_dossier(fenetre);
            }
            if self.choix.en_ligne && ui.button("Revenir à la base en ligne").clicked() {
                self.vue = Vue::Deconnectee;
                self.reconnecter();
            }
            self.proposer_de_revenir(ui);
        });
    }

    /// Sans base, les paramètres sont inaccessibles, alors qu'une nouvelle version
    /// est peut-être la cause du souci.
    fn proposer_de_revenir(&mut self, ui: &mut Ui) {
        if ui.button(REVENIR).clicked() {
            self.erreur = None;
            self.chercher_versions_precedentes();
        }
    }

    /// Bouton pour ouvrir ou créer la page d'un autre jour.
    fn choisir_un_jour(&self, ui: &mut Ui) -> Option<Action> {
        let (_, jour) = calendrier::bouton(ui, "Choisir un jour…", ChoixDuJour::Tous, &self.jours);
        jour.map(Action::OuvrirJour)
    }

    fn lecture(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Vue::Lecture(lecture) = &self.vue else { return };
        let Lecture { page, document, renvois } = &**lecture;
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
                        if ui
                            .button("Historique")
                            .on_hover_text("Revoir ou restaurer une ancienne version")
                            .clicked()
                        {
                            actions.push(Action::VoirHistorique(page.id));
                        }
                        supprimer = ui.button("Supprimer").clicked();
                    });
                });
                ui.add_space(12.0);
                ui.label(RichText::new(&page.titre).heading().strong());
                ui.horizontal_wrapped(|ui| {
                    if let Some(jour) = page.jour {
                        let texte = format!("Note journalière du {}", jour.format("%d/%m/%Y"));
                        if ui.link(texte).clicked() {
                            actions.push(Action::Lister(Filtre {
                                journal: Some(self.ordre),
                                ..Default::default()
                            }));
                        }
                        ui.label(RichText::new("·").weak());
                    }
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
                let choisie = document.afficher(ui, &self.images, &self.titres);
                actions.extend(choisie.map(Action::OuvrirTitre));
                if !renvois.is_empty() {
                    ui.add_space(28.0);
                    ui.separator();
                    titre_de_section(ui, "Pages qui renvoient ici");
                    for (id, titre) in renvois {
                        if ui.link(titre).clicked() {
                            actions.push(Action::Ouvrir(*id));
                        }
                    }
                }
                ui.add_space(40.0);
            });
        });
        if supprimer {
            self.dialogue = Some(Dialogue::Supprimer { id: page.id, titre: page.titre.clone() });
        }
    }

    fn historique(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Vue::Historique(historique) = &mut self.vue else { return };
        let Historique { page, versions, choisie, document } = &mut **historique;

        ui.horizontal(|ui| {
            if ui.button("Retour à la page").clicked() {
                actions.push(Action::Ouvrir(page.id));
            }
            if !versions.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let bouton = ui
                        .add(bouton_principal(ui, "Restaurer cette version"))
                        .on_hover_text("La version actuelle restera dans l'historique");
                    if bouton.clicked() {
                        actions.push(Action::Restaurer);
                    }
                });
            }
        });
        ui.add_space(6.0);
        let titre = format!("Historique de « {} »", page.titre);
        ui.add(Label::new(RichText::new(titre).family(gras()).size(18.0).strong()).truncate());
        ui.label(
            RichText::new(format!("Version actuelle : {}", date_locale(page.modifie_le))).weak(),
        );
        ui.add_space(6.0);

        let Some(version) = versions.get(*choisie) else {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.heading("Aucune ancienne version");
                ui.label("Chaque modification de cette page gardera ici sa version précédente.");
            });
            return;
        };

        let mut clic = None;
        Panel::left("versions")
            .resizable(false)
            .exact_size(190.0)
            .frame(Frame::new().inner_margin(Margin { right: 12, ..Margin::ZERO }))
            .show(ui, |ui| {
                titre_de_section(ui, "Anciennes versions");
                ScrollArea::vertical().id_salt(("versions", page.id)).auto_shrink(false).show(
                    ui,
                    |ui| {
                        for (n, version) in versions.iter().enumerate() {
                            let date = date_locale(version.modifie_le);
                            let bouton = Button::selectable(n == *choisie, date)
                                .min_size(egui::vec2(ui.available_width(), 0.0));
                            if ui.add(bouton).clicked() {
                                clic = Some(n);
                            }
                        }
                    },
                );
            });
        CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin { left: 16, ..Margin::ZERO }))
            .show(ui, |ui| {
                ScrollArea::vertical().id_salt(("version", version.id)).auto_shrink(false).show(
                    ui,
                    |ui| {
                        colonne(ui, |ui| {
                            let saisie = &version.saisie;
                            ui.label(RichText::new(&saisie.titre).heading().strong());
                            let mut details = Vec::new();
                            if let Some(jour) = saisie.jour {
                                details.push(format!(
                                    "Note journalière du {}",
                                    jour.format("%d/%m/%Y")
                                ));
                            }
                            if !saisie.categorie.is_empty() {
                                details.push(saisie.categorie.clone());
                            }
                            if !saisie.tags.is_empty() {
                                details.push(saisie.tags.join(", "));
                            }
                            if !details.is_empty() {
                                ui.label(RichText::new(details.join("  ·  ")).weak());
                            }
                            ui.separator();
                            ui.add_space(8.0);
                            if document.est_vide() {
                                let vide = "Cette version est vide.";
                                ui.label(RichText::new(vide).weak().italics());
                            }
                            let lien = document.afficher(ui, &self.images, &self.titres);
                            actions.extend(lien.map(Action::OuvrirTitre));
                            ui.add_space(40.0);
                        });
                    },
                );
            });
        if let Some(n) = clic {
            *choisie = n;
            *document = Document::analyser(&versions[n].saisie.contenu);
            self.images_a_verifier = Some(versions[n].saisie.contenu.clone());
        }
    }

    fn edition(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Vue::Edition(editeur) = &mut self.vue else { return };
        let mut enregistrer = ui.input_mut(|i| i.consume_shortcut(&ENREGISTRER));

        ui.horizontal(|ui| {
            let titre = match (editeur.id, editeur.jour) {
                (Some(_), _) => "Modifier la page",
                (None, Some(_)) => "Nouvelle note journalière",
                (None, None) => "Nouvelle page",
            };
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
        if let Some(jour) = editeur.jour {
            champ(ui, "Date", |ui| {
                let texte = calendrier::en_lettres(jour);
                let (bouton, choisi) =
                    calendrier::bouton(ui, &texte, ChoixDuJour::Libres(jour), &self.jours);
                if let Some(jour) = choisi {
                    editeur.changer_jour(jour);
                }
                bouton.on_hover_text("Changer la date")
            });
        }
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
        let champ = Id::unique(CONTENU);
        let (outil, image_demandee) = outils::barre(ui);
        editeur.image_demandee = image_demandee;
        let outil = outil.or(editeur.outil_choisi.take());
        let nouveau_curseur = {
            let Editeur { contenu, curseur, images_choisies, .. } = &mut **editeur;
            if let Some(images) = images_choisies.take() {
                Some(outils::inserer_images(ui.ctx(), champ, contenu, *curseur, &images))
            } else {
                outil.map(|outil| {
                    outils::appliquer_au_champ(ui.ctx(), champ, contenu, *curseur, outil)
                })
            }
        };
        if nouveau_curseur.is_some() {
            editeur.document = Document::analyser(&editeur.contenu);
        }
        ui.add_space(4.0);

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
                        let choisie = editeur.document.afficher(ui, &self.images, &self.titres);
                        actions.extend(choisie.map(Action::OuvrirTitre));
                    });
                });
        }
        CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin { left: 0, right: 10, top: 0, bottom: 0 }))
            .show(ui, |ui| {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let sortie = TextEdit::multiline(&mut editeur.contenu)
                        .id(champ)
                        .code_editor()
                        .hint_text("Contenu de la page, en Markdown")
                        .margin(Margin::same(10))
                        .desired_width(f32::INFINITY)
                        .min_size(ui.available_size())
                        .show(ui);
                    if sortie.response.changed() {
                        editeur.document = Document::analyser(&editeur.contenu);
                    }
                    // Tient compte du clic en cours, contrairement à
                    // `sortie.cursor_range`.
                    let actif = sortie.response.has_focus();
                    let affiche = sortie.state.cursor.char_range().filter(|_| actif);
                    let place = |curseur: CCursorRange| {
                        let place = sortie.galley.pos_from_cursor(curseur.primary);
                        place.translate(sortie.galley_pos.to_vec2())
                    };
                    if let Some(curseur) = nouveau_curseur {
                        // Seulement ici : egui désactive un champ, et oublie sa
                        // sélection, quand on clique ailleurs.
                        outils::selectionner(ui.ctx(), champ, curseur);
                        ui.scroll_to_rect(place(curseur).expand(10.0), None);
                    }

                    let avant = editeur.curseur;
                    editeur.curseur = nouveau_curseur.or(affiche).or(avant);
                    let Some(curseur) = editeur.curseur else { return };
                    match outil {
                        // Il reste à écrire l'adresse, le titre ou le tableau.
                        Some(Outil::Lien | Outil::LienPage | Outil::Tableau) => {
                            editeur.barre_flottante = None
                        }
                        Some(_) => {}
                        None if sortie.response.drag_stopped() || sortie.response.clicked() => {
                            editeur.barre_flottante = Some(place(curseur).center().x);
                        }
                        None if editeur.curseur != avant => editeur.barre_flottante = None,
                        None => {}
                    }
                    if curseur.is_empty() || !ui.is_enabled() {
                        editeur.barre_flottante = None;
                    }
                    if let Some(centre) = editeur.barre_flottante {
                        let ligne = place(curseur).y_range();
                        let (choisi, survolee) =
                            outils::barre_flottante(ui.ctx(), centre, ligne, ui.clip_rect());
                        editeur.outil_choisi = choisi;
                        if choisi.is_some() {
                            ui.ctx().request_repaint();
                        } else if !sortie.response.has_focus() {
                            if survolee {
                                // Clic à côté d'un bouton.
                                outils::selectionner(ui.ctx(), champ, curseur);
                            } else {
                                editeur.barre_flottante = None;
                            }
                        }
                    }
                });
            });

        if enregistrer {
            // Avant les autres actions : elle n'a rien à faire confirmer.
            self.suivante = Some(Action::Enregistrer);
        }
    }

    fn afficher_dialogue(&mut self, ctx: &Context, fenetre: &eframe::Frame) {
        enum Choix {
            Rester,
            /// Exécuter, après confirmation si une page modifiée serait perdue.
            Demander(Action),
            ReglerCouleurs,
            ChercherMiseAJour,
            ChercherVersionsPrecedentes,
            Executer(Action),
            EnregistrerPuis(Action),
            /// Enregistrer malgré une modification faite ailleurs.
            Remplacer(Option<Action>),
            Importer(Mode),
            Connecter,
            Copier,
            ChangerDossier(Remplissage),
        }

        if let Some(tache) = self.tache.as_ref().filter(|_| self.doit_attendre()) {
            let cadre = Frame::popup(&ctx.global_style()).inner_margin(20);
            Modal::new(Id::unique("tache")).frame(cadre).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.add(Label::new(&tache.texte).wrap());
                });
            });
            return;
        }
        let Some(dialogue) = &mut self.dialogue else { return };
        let mut choix = None;
        let mut style = (*ctx.global_style()).clone();
        let mut fenetre_modale = Modal::new(Id::unique("dialogue"));
        if matches!(dialogue, Dialogue::Couleurs(_)) {
            // Dans un coin et sans voile, pour voir l'effet sur l'interface. Avec
            // les couleurs d'origine, pour rester lisible quoi que l'on choisisse.
            style.visuals = visuels_d_origine(ctx.theme());
            let id = Id::unique("couleurs");
            fenetre_modale = Modal::new(id)
                .area(Modal::default_area(id).anchor(Align2::RIGHT_BOTTOM, [-16.0, -16.0]))
                .backdrop_color(Color32::TRANSPARENT);
        }
        let cadre = Frame::popup(&style).inner_margin(20);
        let modal = fenetre_modale.frame(cadre).show(ctx, |ui| {
            ui.set_style(style);
            ui.set_width(440.0);
            match dialogue {
                Dialogue::Couleurs(selecteur) => {
                    let avant = self.couleurs.clone();
                    if selecteur.afficher(ui, &mut self.couleurs) {
                        choix = Some(Choix::Rester);
                    }
                    if self.couleurs != avant {
                        self.couleurs.appliquer(ctx);
                        ctx.request_repaint();
                    }
                }
                Dialogue::Parametres => {
                    ui.label(RichText::new("Paramètres").family(gras()).size(18.0));
                    ui.add_space(8.0);
                    let en_ligne = self.en_ligne;
                    ui.horizontal(|ui| {
                        ui.label("Emplacement du wiki");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let voulu = interrupteur(ui, ["Local", "MySQL"], en_ligne);
                            if voulu != en_ligne {
                                choix = Some(Choix::Demander(if voulu {
                                    Action::UtiliserBaseEnLigne
                                } else {
                                    Action::UtiliserBaseLocale
                                }));
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(if en_ligne { "Serveur" } else { "Dossier" });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if en_ligne {
                                if ui.button("Modifier…").clicked() {
                                    choix = Some(Choix::Demander(Action::ReglerConnexion));
                                }
                                let Reglages { serveur, base, .. } = &self.choix.reglages;
                                ui.add(Label::new(format!("{base} sur {serveur}")).truncate());
                                return;
                            }
                            if ui.button("Changer…").clicked() {
                                choix = Some(Choix::Demander(Action::ChoisirDossier));
                            }
                            let dossier = self.emplacement.dossier();
                            let lien = RichText::new(dossier.display().to_string())
                                .color(ui.visuals().hyperlink_color);
                            let lien = ui
                                .add(
                                    Label::new(lien)
                                        .truncate()
                                        .selectable(false)
                                        .sense(Sense::click()),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Ouvrir ce dossier");
                            if lien.clicked() {
                                emplacement::montrer(dossier);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Base de données");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let fenetre_parametres = ui.layer_id();
                            ComboBox::from_id_salt("base")
                                .selected_text("Importer ou exporter")
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    // Sinon, un clic très bref peut ouvrir le
                                    // menu derrière la fenêtre.
                                    ui.ctx().set_sublayer(fenetre_parametres, ui.layer_id());
                                    if ui.selectable_label(false, "Importer…").clicked() {
                                        choix = Some(Choix::Demander(Action::Importer));
                                    }
                                    if ui.selectable_label(false, "Exporter…").clicked() {
                                        choix = Some(Choix::Demander(Action::Exporter));
                                    }
                                });
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Couleurs");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Personnaliser…").clicked() {
                                choix = Some(Choix::ReglerCouleurs);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("En cas de souci");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button(REVENIR).clicked() {
                                choix = Some(Choix::ChercherVersionsPrecedentes);
                            }
                        });
                    });
                    ui.add_space(12.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        let version = concat!("Version ", env!("CARGO_PKG_VERSION"));
                        ui.label(RichText::new(version).weak());
                        if ui.button("Rechercher une mise à jour").clicked() {
                            choix = Some(Choix::ChercherMiseAJour);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Fermer").clicked() {
                                choix = Some(Choix::Rester);
                            }
                        });
                    });
                }
                Dialogue::Connexion(formulaire) => {
                    let mut valider = false;
                    formulaire_de_connexion(ui, formulaire, &mut valider);
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        valider |= ui.add(bouton_principal(ui, "Se connecter")).clicked();
                        if ui.button("Annuler").clicked() {
                            choix = Some(Choix::Rester);
                        }
                    });
                    if valider {
                        choix = Some(Choix::Connecter);
                    }
                }
                Dialogue::CopierVersEnLigne { pages } => {
                    let titre = "Copier vos pages en ligne ?";
                    ui.label(RichText::new(titre).family(gras()).size(18.0));
                    ui.label(format!(
                        "La base en ligne est vide, et ce PC contient {}. Voulez-vous y copier vos \
                         pages, leur historique et leurs images ?",
                        accorder(*pages as usize, "page", "pages")
                    ));
                    ui.label("Rien ne sera supprimé de ce PC.");
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(bouton_principal(ui, "Copier")).clicked() {
                            choix = Some(Choix::Copier);
                        }
                        if ui.button("Commencer avec une base vide").clicked() {
                            choix = Some(Choix::Rester);
                        }
                    });
                }
                Dialogue::ChangerDossier { dossier, pages } => {
                    let source = !matches!(self.vue, Vue::Introuvable);
                    let titre = "Utiliser ce dossier ?";
                    ui.label(RichText::new(titre).family(gras()).size(18.0));
                    ui.add(Label::new(dossier.display().to_string()).wrap());
                    ui.add_space(8.0);
                    match pages {
                        Some(n) => {
                            let pages = accorder(*n as usize, "page", "pages");
                            ui.label(format!("Ce dossier contient déjà un wiki de {pages}."));
                            if source {
                                ui.label(
                                    "Vous pouvez l'ouvrir tel quel, ou le remplacer par une copie \
                                     de votre wiki actuel. Il sera alors d'abord sauvegardé dans \
                                     son dossier « sauvegardes ».",
                                );
                            }
                        }
                        None if source => {
                            ui.label(
                                "Vos pages, vos images et vos sauvegardes y seront copiées. Rien \
                                 ne sera supprimé du dossier actuel.",
                            );
                        }
                        None => {
                            ui.label("Il ne contient pas de wiki : un nouveau, vide, y sera créé.");
                        }
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let (principal, remplissage) = match pages {
                            Some(_) => ("Ouvrir ce wiki", Remplissage::Garder),
                            None if source => ("Copier et utiliser", Remplissage::Copier),
                            None => ("Créer un wiki vide", Remplissage::Garder),
                        };
                        if ui.add(bouton_principal(ui, principal)).clicked() {
                            choix = Some(Choix::ChangerDossier(remplissage));
                        }
                        let rouge = ui.visuals().error_fg_color;
                        if pages.is_some()
                            && source
                            && ui.button(RichText::new("Remplacer").color(rouge)).clicked()
                        {
                            choix = Some(Choix::ChangerDossier(Remplissage::Copier));
                        }
                        if ui.button("Annuler").clicked() {
                            choix = Some(Choix::Rester);
                        }
                    });
                }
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
                Dialogue::Conflit { page, puis } => {
                    let titre = "Cette page a été modifiée ailleurs";
                    ui.label(RichText::new(titre).family(gras()).size(18.0));
                    ui.label(
                        "Une autre fenêtre ou un autre PC l'a enregistrée depuis que vous l'avez \
                         ouverte. Si vous la remplacez, l'autre version restera dans l'historique \
                         de la page.",
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(bouton_principal(ui, "Remplacer par la mienne")).clicked() {
                            choix = Some(Choix::Remplacer(puis.take()));
                        }
                        let rouge = ui.visuals().error_fg_color;
                        let abandonner = RichText::new("Abandonner la mienne").color(rouge);
                        if ui.button(abandonner).clicked() {
                            choix =
                                Some(Choix::Executer(puis.take().unwrap_or(Action::Ouvrir(*page))));
                        }
                        if ui.button("Annuler").clicked() {
                            choix = Some(Choix::Rester);
                        }
                    });
                }
                Dialogue::Supprimer { id, titre } => {
                    ui.label(RichText::new("Supprimer cette page ?").family(gras()).size(18.0));
                    ui.label(format!(
                        "« {titre} » sera définitivement supprimée, avec son historique."
                    ));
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
                Dialogue::Importer(import) => {
                    let titre = format!("Importer « {} » ?", import.nom);
                    ui.label(RichText::new(titre).family(gras()).size(18.0));
                    let contenu = contenu_du_fichier(import.pages() as u32, import.images);
                    ui.label(format!("Le fichier contient {contenu}."));
                    ui.add_space(8.0);
                    // Dans un wiki vide, il n'y a rien à remplacer.
                    let vide = self.nombres.total == 0;
                    if !vide {
                        ui.label(RichText::new("Ajouter à mon wiki").family(gras()));
                    }
                    for ligne in decrire(&import.ajout, Temps::Futur) {
                        ui.label(ligne);
                    }
                    if !vide {
                        ui.add_space(8.0);
                        ui.label(RichText::new("Tout remplacer").family(gras()));
                        ui.label(match self.nombres.total {
                            1 => "Votre page sera supprimée, puis remplacée par celles du \
                                  fichier."
                                .to_owned(),
                            n => format!(
                                "Vos {n} pages seront supprimées, puis remplacées par celles \
                                 du fichier."
                            ),
                        });
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(
                                "Dans les deux cas, votre wiki actuel est d'abord sauvegardé \
                                 dans le dossier « sauvegardes ».",
                            )
                            .weak(),
                        );
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let ajouter = if vide { "Importer" } else { "Ajouter à mon wiki" };
                        if ui.add(bouton_principal(ui, ajouter)).clicked() {
                            choix = Some(Choix::Importer(Mode::Ajouter));
                        }
                        let rouge = ui.visuals().error_fg_color;
                        if !vide
                            && ui.button(RichText::new("Tout remplacer").color(rouge)).clicked()
                        {
                            choix = Some(Choix::Importer(Mode::Remplacer));
                        }
                        if ui.button("Annuler").clicked() {
                            choix = Some(Choix::Rester);
                        }
                    });
                }
                Dialogue::MettreAJour(mise_a_jour) => {
                    let titre = format!("La version {} est disponible", mise_a_jour.version);
                    ui.label(RichText::new(titre).family(gras()).size(18.0));
                    ui.label(format!(
                        "Vous avez la version {}. L'application va télécharger la nouvelle, puis \
                         redémarrer. Vos pages et vos réglages ne changent pas.",
                        Numero::actuel()
                    ));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(bouton_principal(ui, "Mettre à jour")).clicked() {
                            choix = Some(Choix::Demander(Action::Installer(mise_a_jour.clone())));
                        }
                        if ui.button("Plus tard").clicked() {
                            choix = Some(Choix::Rester);
                        }
                    });
                }
                Dialogue::Revenir { versions, choisie } => {
                    let titre = "Revenir à une version précédente";
                    ui.label(RichText::new(titre).family(gras()).size(18.0));
                    ui.label(format!(
                        "Vous avez la version {}. L'application va télécharger la version choisie, \
                         puis redémarrer. Vos pages et vos réglages ne changent pas.",
                        Numero::actuel()
                    ));
                    ui.add_space(8.0);
                    for (n, version) in versions.iter().enumerate() {
                        let mut texte = format!("Version {}", version.version);
                        if let Some(date) = version.publiee_le {
                            texte += &format!(", publiée le {}", date_locale(date));
                        }
                        ui.radio_value(choisie, n, texte);
                    }
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "« Rechercher une mise à jour » ramène ensuite à la dernière version.",
                        )
                        .weak(),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(bouton_principal(ui, "Revenir à cette version")).clicked() {
                            let version = versions[*choisie].clone();
                            choix = Some(Choix::Demander(Action::Installer(version)));
                        }
                        if ui.button("Annuler").clicked() {
                            choix = Some(Choix::Rester);
                        }
                    });
                }
                Dialogue::Information { titre, lignes } => {
                    ui.label(RichText::new(*titre).family(gras()).size(18.0));
                    for ligne in lignes {
                        ui.add(Label::new(&*ligne).wrap());
                    }
                    ui.add_space(12.0);
                    if ui.add(bouton_principal(ui, "OK")).clicked() {
                        choix = Some(Choix::Rester);
                    }
                }
            }
        });
        if modal.should_close() && choix.is_none() {
            choix = Some(Choix::Rester);
        }

        let Some(choix) = choix else { return };
        let dialogue = self.dialogue.take();
        match choix {
            Choix::Rester => {}
            Choix::Demander(action) => {
                // Annuler le choix du fichier ramène aux paramètres. Une erreur
                // s'affiche dans la fenêtre principale, donc sans eux.
                self.dialogue = dialogue;
                self.erreur = None;
                self.demander(action, ctx, fenetre);
                if self.erreur.is_some() {
                    self.dialogue = None;
                }
            }
            Choix::ReglerCouleurs => {
                let selecteur = Selecteur::nouveau(ctx.theme(), &self.couleurs);
                self.dialogue = Some(Dialogue::Couleurs(selecteur));
            }
            Choix::ChercherMiseAJour => {
                self.erreur = None;
                self.chercher_mise_a_jour();
            }
            Choix::ChercherVersionsPrecedentes => {
                self.erreur = None;
                self.chercher_versions_precedentes();
            }
            Choix::Executer(action) => self.executer(action, ctx, fenetre),
            Choix::EnregistrerPuis(action) => self.enregistrer(false, Some(action)),
            Choix::Remplacer(puis) => self.enregistrer(true, puis),
            Choix::Connecter => {
                if let Some(Dialogue::Connexion(formulaire)) = dialogue {
                    self.valider_connexion(formulaire);
                }
            }
            Choix::Copier => self.copier_vers_en_ligne(),
            Choix::ChangerDossier(remplissage) => {
                if let Some(Dialogue::ChangerDossier { dossier, .. }) = dialogue {
                    self.changer_dossier(dossier, remplissage);
                }
            }
            Choix::Importer(mode) => {
                if let Some(Dialogue::Importer(import)) = dialogue {
                    self.importer(import, mode);
                }
            }
        }
    }
}

impl eframe::App for Application {
    fn ui(&mut self, ui: &mut Ui, fenetre: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut actions = Vec::new();
        self.suivre_tache();
        if self.tache.is_none() {
            if let Some(action) = self.suivante.take() {
                self.executer(action, &ctx, fenetre);
            } else if let Some(tout) = self.liste_a_relire.take() {
                self.relire_liste(tout);
            }
        }

        if ctx.input(|i| i.viewport().close_requested())
            && !self.fermeture_confirmee
            && self.modifications_en_cours()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.dialogue = Some(Dialogue::Abandonner(Action::Quitter));
        }

        // Un dialogue ouvert bloque la souris, mais pas les raccourcis clavier.
        let bloque = self.dialogue.is_some() || self.doit_attendre();
        let couleurs = matches!(self.dialogue, Some(Dialogue::Couleurs(_)));
        let contenu = |ui: &mut Ui| {
            if couleurs {
                // Montrer les couleurs telles qu'elles seront.
                ui.visuals_mut().disabled_alpha = 1.0;
            }
            if bloque {
                ui.disable();
            }
        };

        let fond = ui.visuals().panel_fill;
        // Sans base, il n'y a rien à chercher ni à créer.
        if !matches!(self.vue, Vue::Deconnectee | Vue::Introuvable) {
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
        }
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
                    Vue::Historique(_) => self.historique(ui, &mut actions),
                    Vue::Deconnectee => self.deconnectee(ui),
                    Vue::Introuvable => self.introuvable(ui, fenetre),
                }
            });

        if let Vue::Edition(editeur) = &mut self.vue
            && std::mem::take(&mut editeur.image_demandee)
        {
            self.suivante = Some(Action::ChoisirImages);
        }
        self.verifier_images();
        self.afficher_dialogue(&ctx, fenetre);
        self.suivre_couleurs(&ctx);
        if self.activer_contenu > 0 {
            self.activer_contenu -= 1;
            ctx.memory_mut(|m| m.request_focus(Id::unique(CONTENU)));
            ctx.request_repaint();
        }
        if self.suivante.is_some() {
            ctx.request_repaint();
        } else if !bloque && let Some(action) = actions.into_iter().next() {
            self.demander(action, &ctx, fenetre);
        }
    }
}

// ------------------------------------------------------- Export et import

/// Fenêtre de Windows pour choisir un fichier de base, bloquant l'application
/// tant qu'elle est ouverte.
fn choisir_fichier(fenetre: &eframe::Frame) -> rfd::FileDialog {
    rfd::FileDialog::new().set_parent(fenetre).add_filter("Base du wiki", &["db"])
}

fn est_le_meme_fichier(a: &Path, b: &Path) -> bool {
    let reel = |chemin: &Path| std::fs::canonicalize(chemin).ok();
    reel(a).is_some_and(|a| Some(a) == reel(b))
}

fn accorder(nombre: usize, un: &str, plusieurs: &str) -> String {
    if nombre < 2 { format!("{nombre} {un}") } else { format!("{nombre} {plusieurs}") }
}

fn contenu_du_fichier(pages: u32, images: u32) -> String {
    let pages = accorder(pages as usize, "page", "pages");
    match images {
        0 => pages,
        n => format!("{pages} et {}", accorder(n as usize, "image", "images")),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Temps {
    Futur,
    Passe,
}

/// Résume un import, avant ou après l'avoir fait.
fn decrire(bilan: &Bilan, temps: Temps) -> Vec<String> {
    let passe = temps == Temps::Passe;
    let mut lignes = Vec::new();
    if bilan.nouvelles > 0 || (bilan.identiques == 0 && bilan.renommees.is_empty()) {
        lignes.push(if passe {
            accorder(bilan.nouvelles, "page ajoutée.", "pages ajoutées.")
        } else {
            accorder(bilan.nouvelles, "page sera ajoutée.", "pages seront ajoutées.")
        });
    }
    if bilan.identiques > 0 {
        lignes.push(accorder(
            bilan.identiques,
            "page identique est déjà dans votre wiki.",
            "pages identiques sont déjà dans votre wiki.",
        ));
    }
    let noms = enumerer(&bilan.renommees);
    match (bilan.renommees.len(), passe) {
        (0, _) => {}
        (1, passe) => lignes.push(format!(
            "1 page a le même titre qu'une des vôtres, mais un contenu différent. Elle {} sous le \
             nom {noms}.",
            if passe { "a été ajoutée" } else { "sera ajoutée" }
        )),
        (n, passe) => lignes.push(format!(
            "{n} pages ont le même titre qu'une des vôtres, mais un contenu différent. Elles {} \
             sous les noms {noms}.",
            if passe { "ont été ajoutées" } else { "seront ajoutées" }
        )),
    }
    let noms = enumerer(&bilan.images_renommees);
    match bilan.images_renommees.len() {
        0 => {}
        1 => lignes.push(format!(
            "1 image a le même nom qu'une des vôtres. Elle a été ajoutée sous le nom {noms}."
        )),
        n => lignes.push(format!(
            "{n} images ont le même nom qu'une des vôtres. Elles ont été ajoutées sous les noms \
             {noms}."
        )),
    }
    if !bilan.pages_a_corriger.is_empty() {
        lignes.push(format!(
            "Corrigez vous-même le nom de l'image dans {} : l'application n'a pas pu le faire.",
            enumerer(&bilan.pages_a_corriger)
        ));
    }
    if bilan.images_ignorees > 0 {
        lignes.push(accorder(
            bilan.images_ignorees,
            "image ignorée, car son nom ou son format n'est pas accepté.",
            "images ignorées, car leur nom ou leur format n'est pas accepté.",
        ));
    }
    lignes
}

/// Les premiers noms, pour qu'une longue liste tienne dans un dialogue.
fn enumerer(noms: &[String]) -> String {
    const MAX: usize = 5;
    let debut: Vec<String> = noms.iter().take(MAX).map(|nom| format!("« {nom} »")).collect();
    let debut = debut.join(", ");
    match noms.len().saturating_sub(MAX) {
        0 => debut,
        reste => format!("{debut} et {}", accorder(reste, "autre", "autres")),
    }
}

// ------------------------------------------------------------- Composants

fn bouton_principal(ui: &Ui, texte: &str) -> Button<'static> {
    let selection = ui.visuals().selection;
    Button::new(RichText::new(texte).color(selection.stroke.color)).fill(selection.bg_fill)
}

/// Interrupteur entre deux choix, `droite` indiquant celui en place. Renvoie
/// celui que l'utilisateur veut.
fn interrupteur(ui: &mut Ui, noms: [&str; 2], droite: bool) -> bool {
    let (cadre, reponse) = ui.allocate_exact_size(egui::vec2(200.0, 30.0), Sense::click());
    reponse.widget_info(|| {
        let nom = noms[usize::from(droite)];
        egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), droite, nom)
    });
    let voulu = if !reponse.clicked() {
        droite
    } else if let Some(position) = reponse.interact_pointer_pos() {
        position.x > cadre.center().x
    } else {
        // Au clavier.
        !droite
    };

    let place = ui.ctx().animate_bool_responsive(reponse.id, droite);
    let visuels = ui.visuals();
    let contour = if reponse.hovered() || reponse.has_focus() {
        visuels.selection.bg_fill
    } else {
        visuels.widgets.noninteractive.bg_stroke.color
    };
    let rayon = cadre.height() / 2.0;
    ui.painter().rect(
        cadre,
        rayon,
        visuels.text_edit_bg_color(),
        egui::Stroke::new(1.0, contour),
        egui::StrokeKind::Inside,
    );
    let moitie = egui::vec2(cadre.width() / 2.0, cadre.height());
    let bouton = egui::Rect::from_min_size(cadre.min + egui::vec2(place * moitie.x, 0.0), moitie);
    ui.painter().rect_filled(bouton.shrink(3.0), rayon - 3.0, visuels.selection.bg_fill);
    for (rang, nom) in noms.into_iter().enumerate() {
        let centre = cadre.min + egui::vec2((rang as f32 + 0.5) * moitie.x, moitie.y / 2.0);
        let allume = if rang == 0 { 1.0 - place } else { place };
        let couleur =
            visuels.weak_text_color().lerp_to_gamma(visuels.selection.stroke.color, allume);
        let police = egui::TextStyle::Button.resolve(ui.style());
        ui.painter().text(centre, egui::Align2::CENTER_CENTER, nom, police, couleur);
    }
    reponse.on_hover_cursor(CursorIcon::PointingHand);
    voulu
}

fn titre_de_section(ui: &mut Ui, texte: &str) {
    ui.label(RichText::new(texte).family(gras()).strong());
    ui.add_space(2.0);
}

fn ligne_laterale(ui: &mut Ui, nom: &str, nombre: u32, choisie: bool) -> egui::Response {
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
                egui::vec2(LARGEUR_ETIQUETTE, 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(LARGEUR_ETIQUETTE);
                    ui.label(nom)
                },
            )
            .inner;
        contenu(ui).labelled_by(etiquette.id);
    });
}

/// `valider` passe à vrai quand l'utilisateur appuie sur Entrée.
fn formulaire_de_connexion(ui: &mut Ui, formulaire: &mut Formulaire, valider: &mut bool) {
    let nom = |securite| match securite {
        Securite::Verifiee => "Chiffrée, certificat vérifié",
        Securite::SansVerification => "Chiffrée, certificat non vérifié",
        Securite::Aucune => "Non chiffrée",
    };
    ui.label(RichText::new("Base en ligne (MySQL)").family(gras()).size(18.0));
    ui.label("Vos pages seront lues et enregistrées sur ce serveur MySQL ou MariaDB.");
    ui.add_space(8.0);

    let fenetre = ui.layer_id();
    let Formulaire { reglages, port, mot_de_passe, retenir, erreur } = formulaire;
    let mut ligne = |ui: &mut Ui, nom: &str, texte: &mut String, exemple: &str, secret| {
        champ(ui, nom, |ui| {
            let reponse = ui.add(
                saisie(texte).password(secret).hint_text(exemple).desired_width(f32::INFINITY),
            );
            *valider |= reponse.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            reponse
        });
    };
    ligne(ui, "Serveur", &mut reglages.serveur, "sql.exemple.fr ou 192.168.1.20", false);
    ligne(ui, "Port", port, "3306", false);
    ligne(ui, "Base", &mut reglages.base, "Nom d'une base déjà créée", false);
    ligne(ui, "Utilisateur", &mut reglages.utilisateur, "", false);
    ligne(ui, "Mot de passe", mot_de_passe, "", true);
    champ(ui, "Connexion", |ui| {
        ComboBox::from_id_salt("securite")
            .selected_text(nom(reglages.securite))
            .width(260.0)
            .show_ui(ui, |ui| {
                ui.ctx().set_sublayer(fenetre, ui.layer_id());
                for securite in [Securite::Verifiee, Securite::SansVerification, Securite::Aucune] {
                    ui.selectable_value(&mut reglages.securite, securite, nom(securite));
                }
            })
            .response
    });
    if reglages.securite == Securite::Aucune {
        ui.label(
            RichText::new(
                "Vos pages circuleront en clair. À réserver à un serveur de votre réseau local.",
            )
            .weak(),
        );
    }
    ui.checkbox(retenir, "Retenir le mot de passe sur ce PC");
    if let Some(erreur) = erreur {
        ui.add_space(4.0);
        ui.add(Label::new(RichText::new(&*erreur).color(ui.visuals().error_fg_color)).wrap());
    }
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

/// Menu pour trier les pages journalières. Renvoie l'ordre choisi s'il change.
fn choisir_ordre(ui: &mut Ui, actuel: Ordre) -> Option<Ordre> {
    let nom = |ordre| match ordre {
        Ordre::RecentesDAbord => "Plus récentes d'abord",
        Ordre::AnciennesDAbord => "Plus anciennes d'abord",
    };
    let mut ordre = actuel;
    ComboBox::from_id_salt("ordre").selected_text(nom(actuel)).width(200.0).show_ui(ui, |ui| {
        for choix in [Ordre::RecentesDAbord, Ordre::AnciennesDAbord] {
            ui.selectable_value(&mut ordre, choix, nom(choix));
        }
    });
    (ordre != actuel).then_some(ordre)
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
                    // Le titre donne déjà la date, sauf s'il a été changé.
                    details.extend(
                        apercu
                            .jour
                            .filter(|jour| calendrier::titre(*jour) != apercu.titre)
                            .map(calendrier::en_lettres),
                    );
                    details.extend(apercu.categorie.as_ref().map(|c| c.nom.clone()));
                    if !apercu.tags.is_empty() {
                        let noms: Vec<&str> = apercu.tags.iter().map(|t| t.nom.as_str()).collect();
                        details.push(noms.join(", "));
                    }
                    let modifiee = date_locale(apercu.modifie_le);
                    details.push(match apercu.jour {
                        // À ne pas confondre avec la date de la page.
                        Some(_) => format!("modifiée le {modifiee}"),
                        None => modifiee,
                    });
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

/// Explique ce qui n'a pas pu être restauré, car une autre page l'a pris.
fn ecarts_de_restauration(page: &Page, voulue: &Saisie) -> Vec<String> {
    let mut lignes = Vec::new();
    if page.titre != voulue.titre {
        lignes.push(format!(
            "Une autre page s'appelle maintenant « {} ». Celle-ci garde donc son titre actuel.",
            voulue.titre
        ));
    }
    if let Some(jour) = voulue.jour
        && page.jour != voulue.jour
    {
        lignes.push(format!(
            "Une autre note porte déjà la date du {}. Celle-ci garde donc sa date actuelle.",
            jour.format("%d/%m/%Y")
        ));
    }
    lignes
}

fn date_locale(date: DateTime<Utc>) -> String {
    date.with_timezone(&Local).format("%d/%m/%Y à %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_titre_suit_la_date() {
        let jour = |texte: &str| texte.parse::<NaiveDate>().unwrap();
        let mut editeur = Editeur::du_jour(jour("2026-12-28"));
        assert_eq!(editeur.titre, "Lundi 28 décembre 2026");
        assert!(!editeur.est_modifie());
        editeur.changer_jour(jour("2026-12-27"));
        assert_eq!(editeur.titre, "Dimanche 27 décembre 2026");
        assert!(editeur.est_modifie());

        editeur.titre = "Réveillon".into();
        editeur.changer_jour(jour("2026-12-24"));
        assert_eq!((editeur.titre.as_str(), editeur.jour), ("Réveillon", Some(jour("2026-12-24"))));
    }

    #[test]
    fn description_d_un_import() {
        assert_eq!(decrire(&Bilan::default(), Temps::Futur), ["0 page sera ajoutée."]);
        assert_eq!(
            decrire(&Bilan { identiques: 2, ..Default::default() }, Temps::Futur),
            ["2 pages identiques sont déjà dans votre wiki."]
        );
        let noms: Vec<String> = ('A'..='G').map(|c| c.to_string()).collect();
        let bilan = Bilan { nouvelles: 1, renommees: noms, ..Default::default() };
        let lignes = decrire(&bilan, Temps::Passe);
        assert_eq!(lignes[0], "1 page ajoutée.");
        assert!(lignes[1].ends_with(
            "Elles ont été ajoutées sous les noms « A », « B », « C », « D », « E » et 2 autres."
        ));
    }
}

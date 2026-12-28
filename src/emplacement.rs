//! Dossier de la base de ce PC.
//!
//! Le dossier par défaut est « Wiki Forum », dans le profil de l'utilisateur. Il
//! contient toujours les réglages, même quand la base se trouve ailleurs.

use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

use chrono::Local;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::base::{
    Base, Erreur, Resultat,
    echange::{ecrire, exporter, sur},
};

pub const NOM_DOSSIER: &str = "Wiki Forum";
const FICHIER: &str = "emplacement.json";
const CONNEXION: &str = "connexion.json";

/// Ce que contient `emplacement.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Reglage {
    /// `None` pour le dossier par défaut.
    dossier: Option<PathBuf>,
    /// L'ancien wiki a été copié, ou un dossier a été choisi : ne plus le copier.
    ancien_repris: bool,
}

#[derive(Clone, Debug)]
pub struct Emplacement {
    /// Dossier par défaut, qui contient aussi les réglages.
    reglages: PathBuf,
    /// Dossier `donnees` à côté de l'exécutable, utilisé jusqu'à la version 0.7.
    ancien: PathBuf,
    reglage: Reglage,
    /// `emplacement.json` existe, mais ne peut pas être lu : le wiki est
    /// peut-être ailleurs, et seul l'utilisateur peut le dire.
    illisible: bool,
}

/// Comment remplir le dossier choisi.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Remplissage {
    /// Utiliser le wiki qui s'y trouve, ou en créer un vide.
    Garder,
    /// Y copier le wiki actuel. S'il en contient un autre, il est sauvegardé.
    Copier,
}

impl Emplacement {
    pub fn lire(reglages: PathBuf, ancien: PathBuf) -> Resultat<Self> {
        let chemin = reglages.join(FICHIER);
        let lu = match fs::read_to_string(&chemin) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Reglage::default()),
            texte => texte.ok().and_then(|texte| serde_json::from_str(&texte).ok()),
        };
        let illisible = lu.is_none();
        // Ce fichier n'est écrit qu'une fois l'ancien wiki repris.
        let reglage = lu.unwrap_or(Reglage { dossier: None, ancien_repris: true });
        let emplacement = Self { reglages, ancien, reglage, illisible };
        emplacement.reprendre_connexion()?;
        Ok(emplacement)
    }

    /// Dossier des réglages, qui ne change jamais. C'est aussi le dossier par défaut
    /// de la base.
    pub fn reglages(&self) -> &Path {
        &self.reglages
    }

    /// Dossier de la base de ce PC, de ses images et de ses sauvegardes.
    pub fn dossier(&self) -> &Path {
        self.reglage.dossier.as_ref().unwrap_or(&self.reglages)
    }

    /// Vrai si le dossier choisi est inconnu, car son réglage est abîmé.
    pub fn est_illisible(&self) -> bool {
        self.illisible
    }

    pub fn base(&self) -> PathBuf {
        base_de(self.dossier())
    }

    pub fn images(&self) -> PathBuf {
        self.dossier().join("images")
    }

    /// Ouvre la base. Si la version précédente en a laissé une à côté de
    /// l'exécutable, elle est d'abord copiée : son dossier est alors renvoyé.
    pub fn ouvrir(&mut self) -> Resultat<(Base, Option<PathBuf>)> {
        if self.illisible {
            return Err(Erreur::EmplacementIllisible(self.reglages.join(FICHIER)));
        }
        let repris = self.reprendre_ancien()?;
        // Un dossier choisi peut être absent, par exemple sur une clé USB
        // débranchée : un wiki vide à sa place ferait croire à une perte.
        if self.reglage.dossier.is_some() && !self.base().is_file() {
            return Err(Erreur::WikiIntrouvable(self.dossier().to_owned()));
        }
        Ok((ouvrir(self.dossier())?, repris.then(|| self.ancien.clone())))
    }

    /// Utilise un autre dossier, retenu seulement si tout a réussi. L'ancien
    /// dossier n'est pas modifié.
    pub fn changer(&mut self, dossier: &Path, remplissage: Remplissage) -> Resultat<Base> {
        if remplissage == Remplissage::Copier {
            if base_de(dossier).is_file() {
                sauvegarder(dossier)?;
            }
            copier(self.dossier(), dossier)?;
        }
        let base = ouvrir(dossier)?;
        let dossier = (!meme_dossier(dossier, &self.reglages)).then(|| dossier.to_owned());
        self.retenir(Reglage { dossier, ancien_repris: true })?;
        Ok(base)
    }

    /// Dossier où irait le wiki si l'utilisateur choisit `choisi`. Un dossier
    /// qui contient déjà autre chose reçoit un sous-dossier, pour ne pas y
    /// mélanger les fichiers du wiki. `None` si c'est le dossier actuel.
    pub fn destination(&self, choisi: &Path) -> Resultat<Option<PathBuf>> {
        let vide = || fs::read_dir(choisi).map(|mut d| d.next().is_none()).map_err(sur(choisi));
        let destination = if base_de(choisi).is_file()
            || choisi.file_name() == Some(OsStr::new(NOM_DOSSIER))
            || vide()?
        {
            choisi.to_owned()
        } else {
            choisi.join(NOM_DOSSIER)
        };
        if !self.illisible && meme_dossier(&destination, self.dossier()) {
            return Ok(None);
        }
        // Le wiki se copierait dans lui-même.
        let dans = |parent: &Path| {
            let reel = |chemin: &Path| fs::canonicalize(chemin).ok();
            reel(choisi).zip(reel(parent)).is_some_and(|(a, b)| a.starts_with(b))
        };
        if ["images", "sauvegardes"].iter().any(|nom| dans(&self.dossier().join(nom))) {
            return Err(Erreur::DossierDuWiki);
        }
        Ok(Some(destination))
    }

    fn retenir(&mut self, reglage: Reglage) -> Resultat<()> {
        let chemin = self.reglages.join(FICHIER);
        let texte = serde_json::to_string_pretty(&reglage)
            .map_err(|e| Erreur::Fichier(chemin.clone(), e.into()))?;
        ecrire(&chemin, texte.as_bytes())?;
        self.reglage = reglage;
        self.illisible = false;
        Ok(())
    }

    /// Reprend les réglages de la base en ligne, sans remplacer les nouveaux.
    fn reprendre_connexion(&self) -> Resultat<()> {
        let (ancien, nouveau) = (self.ancien.join(CONNEXION), self.reglages.join(CONNEXION));
        if self.reglage.ancien_repris || nouveau.exists() || !ancien.is_file() {
            return Ok(());
        }
        ecrire(&nouveau, &fs::read(&ancien).map_err(sur(&ancien))?)
    }

    /// Copie le wiki de la version précédente, si le nouveau est encore vide.
    /// Renvoie vrai si c'est fait.
    fn reprendre_ancien(&mut self) -> Resultat<bool> {
        if self.reglage.ancien_repris
            || self.reglage.dossier.is_some()
            || compter(&self.ancien)?.unwrap_or(0) == 0
            || compter(&self.reglages)?.unwrap_or(0) > 0
        {
            return Ok(false);
        }
        copier(&self.ancien, &self.reglages)?;
        self.retenir(Reglage { dossier: None, ancien_repris: true })?;
        Ok(true)
    }
}

fn base_de(dossier: &Path) -> PathBuf {
    dossier.join("wiki.db")
}

fn meme_dossier(a: &Path, b: &Path) -> bool {
    let reel = |chemin: &Path| fs::canonicalize(chemin).ok();
    a == b || reel(a).is_some_and(|a| Some(a) == reel(b))
}

fn ouvrir(dossier: &Path) -> Resultat<Base> {
    let images = dossier.join("images");
    fs::create_dir_all(&images).map_err(sur(&images))?;
    Base::ouvrir(&base_de(dossier))
}

/// Ouvre une base existante sans mettre à jour son schéma.
fn ouvrir_telle_quelle(chemin: &Path) -> Resultat<Connection> {
    let options = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connexion = Connection::open_with_flags(chemin, options)?;
    connexion.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(connexion)
}

/// Nombre de pages du wiki de ce dossier, ou `None` s'il n'en contient pas.
pub fn compter(dossier: &Path) -> Resultat<Option<u32>> {
    let chemin = base_de(dossier);
    if !chemin.is_file() {
        return Ok(None);
    }
    let connexion = ouvrir_telle_quelle(&chemin)?;
    let version: i64 = connexion.pragma_query_value(None, "user_version", |l| l.get(0))?;
    // Un premier lancement interrompu peut laisser une base sans aucune table.
    if version == 0 {
        return Ok(Some(0));
    }
    Ok(Some(connexion.query_row("SELECT COUNT(*) FROM pages", [], |l| l.get(0))?))
}

/// Enregistre dans un seul fichier le wiki que ce dossier contient.
fn sauvegarder(dossier: &Path) -> Resultat<()> {
    let sauvegardes = dossier.join("sauvegardes");
    fs::create_dir_all(&sauvegardes).map_err(sur(&sauvegardes))?;
    let nom = Local::now().format("avant-remplacement %Y-%m-%d %Hh%Mm%S.db").to_string();
    exporter(&ouvrir(dossier)?, &dossier.join("images"), &sauvegardes.join(nom))?;
    Ok(())
}

/// Copie un wiki, avec ses images et ses sauvegardes. La base vient en dernier :
/// sa présence montre que la copie est complète.
fn copier(source: &Path, destination: &Path) -> Resultat<()> {
    fs::create_dir_all(destination).map_err(sur(destination))?;
    for nom in ["images", "sauvegardes"] {
        if source.join(nom).is_dir() {
            copier_dossier(&source.join(nom), &destination.join(nom))?;
        }
    }
    let base = base_de(destination);
    let provisoire = NamedTempFile::new_in(destination).map_err(sur(destination))?.into_temp_path();
    let chemin = provisoire.to_str().ok_or_else(|| {
        Erreur::Fichier(base.clone(), io::Error::from(io::ErrorKind::InvalidFilename))
    })?;
    // Contrairement à une copie du fichier, reste juste si une autre fenêtre
    // enregistre une page au même moment.
    ouvrir_telle_quelle(&base_de(source))?.execute("VACUUM INTO ?1", [chemin])?;
    provisoire.persist(&base).map_err(|e| Erreur::Fichier(base, e.error))
}

fn copier_dossier(source: &Path, destination: &Path) -> Resultat<()> {
    fs::create_dir_all(destination).map_err(sur(destination))?;
    for entree in fs::read_dir(source).map_err(sur(source))? {
        let entree = entree.map_err(sur(source))?;
        let (chemin, copie) = (entree.path(), destination.join(entree.file_name()));
        if chemin.is_dir() {
            copier_dossier(&chemin, &copie)?;
        } else {
            fs::copy(&chemin, &copie).map_err(sur(&chemin))?;
        }
    }
    Ok(())
}

/// Affiche le dossier dans l'Explorateur de fichiers.
#[cfg(windows)]
pub fn montrer(dossier: &Path) {
    use std::{os::windows::ffi::OsStrExt, ptr::null};

    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let chemin: Vec<u16> = dossier.as_os_str().encode_wide().chain([0]).collect();
    let explorer: Vec<u16> = "explore".encode_utf16().chain([0]).collect();
    // SAFETY : les deux chaînes finissent par un zéro et vivent pendant l'appel.
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            explorer.as_ptr(),
            chemin.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(not(windows))]
pub fn montrer(dossier: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(dossier).spawn();
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::base::Saisie;

    struct Pc(TempDir);

    impl Pc {
        fn nouveau() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn chemin(&self, nom: &str) -> PathBuf {
            self.0.path().join(nom)
        }

        fn lancer(&self) -> Emplacement {
            Emplacement::lire(self.chemin(NOM_DOSSIER), self.chemin("donnees")).unwrap()
        }

        /// Un wiki d'une page et d'une image.
        fn wiki(&self, nom: &str, titre: &str) {
            let dossier = self.chemin(nom);
            ajouter(&mut ouvrir(&dossier).unwrap(), titre);
            fs::write(dossier.join("images/a.png"), titre).unwrap();
        }
    }

    fn ajouter(base: &mut Base, titre: &str) {
        base.enregistrer(None, &Saisie { titre: titre.into(), ..Default::default() }).unwrap();
    }

    fn contient(base: &Base, titre: &str) -> bool {
        base.page_titree(titre).unwrap().is_some()
    }

    #[test]
    fn premier_lancement() {
        let pc = Pc::nouveau();
        let (base, repris) = pc.lancer().ouvrir().unwrap();
        assert_eq!((base.compter().unwrap().total, repris), (0, None));
        assert!(pc.chemin("Wiki Forum/wiki.db").is_file());
    }

    #[test]
    fn ancien_wiki_repris_une_seule_fois() {
        let pc = Pc::nouveau();
        // L'application a déjà été lancée depuis un autre dossier.
        pc.lancer().ouvrir().unwrap();
        pc.wiki("donnees", "Ancienne");
        fs::create_dir(pc.chemin("donnees/sauvegardes")).unwrap();
        fs::write(pc.chemin("donnees/sauvegardes/s.db"), "s").unwrap();
        fs::write(pc.chemin("donnees/connexion.json"), "{}").unwrap();
        let avant = fs::read(pc.chemin("donnees/wiki.db")).unwrap();

        let (mut base, repris) = pc.lancer().ouvrir().unwrap();
        assert_eq!(repris, Some(pc.chemin("donnees")));
        assert!(contient(&base, "Ancienne"));
        for nom in ["images/a.png", "sauvegardes/s.db", "connexion.json"] {
            assert!(pc.chemin(NOM_DOSSIER).join(nom).is_file(), "{nom}");
        }
        assert_eq!(fs::read(pc.chemin("donnees/wiki.db")).unwrap(), avant);

        // Un wiki vidé exprès le reste.
        let id = base.page_titree("Ancienne").unwrap().unwrap();
        base.supprimer(id).unwrap();
        let (base, repris) = pc.lancer().ouvrir().unwrap();
        assert_eq!((base.compter().unwrap().total, repris), (0, None));
    }

    #[test]
    fn ancien_wiki_ignore_si_le_nouveau_a_des_pages() {
        let pc = Pc::nouveau();
        pc.wiki(NOM_DOSSIER, "Nouvelle");
        pc.wiki("donnees", "Ancienne");
        let (base, repris) = pc.lancer().ouvrir().unwrap();
        assert_eq!(repris, None);
        assert!(contient(&base, "Nouvelle") && !contient(&base, "Ancienne"));
    }

    #[test]
    fn changer_puis_revenir() {
        let pc = Pc::nouveau();
        pc.wiki(NOM_DOSSIER, "Une");
        let ailleurs = pc.chemin("ailleurs");
        let mut emplacement = pc.lancer();
        let mut base = emplacement.changer(&ailleurs, Remplissage::Copier).unwrap();
        ajouter(&mut base, "Deux");
        assert_eq!(fs::read(ailleurs.join("images/a.png")).unwrap(), b"Une");
        // Le choix est retenu, et l'original n'a pas changé.
        assert_eq!(pc.lancer().dossier(), ailleurs);
        assert!(contient(&pc.lancer().ouvrir().unwrap().0, "Deux"));
        let defaut = pc.chemin(NOM_DOSSIER);
        assert_eq!((compter(&defaut).unwrap(), compter(&ailleurs).unwrap()), (Some(1), Some(2)));

        let base = emplacement.changer(&defaut, Remplissage::Garder).unwrap();
        assert!(!contient(&base, "Deux"));
        assert_eq!(emplacement.reglage.dossier, None);
        drop(base);

        emplacement.changer(&ailleurs, Remplissage::Garder).unwrap();
        let base = emplacement.changer(&defaut, Remplissage::Copier).unwrap();
        assert!(contient(&base, "Deux"));
        // Le wiki remplacé a été sauvegardé.
        let sauvegarde = fs::read_dir(defaut.join("sauvegardes")).unwrap().next().unwrap();
        let sauvegarde = Base::ouvrir(&sauvegarde.unwrap().path()).unwrap();
        assert!(contient(&sauvegarde, "Une") && !contient(&sauvegarde, "Deux"));
    }

    #[test]
    fn dossier_choisi_absent() {
        let pc = Pc::nouveau();
        pc.wiki(NOM_DOSSIER, "Une");
        let cle = pc.chemin("cle");
        pc.lancer().changer(&cle, Remplissage::Copier).unwrap();
        fs::rename(&cle, pc.chemin("debranchee")).unwrap();
        assert!(matches!(pc.lancer().ouvrir(), Err(Erreur::WikiIntrouvable(d)) if d == cle));
        assert!(!cle.exists());
    }

    #[test]
    fn echec_sans_changement() {
        let pc = Pc::nouveau();
        pc.wiki(NOM_DOSSIER, "Une");
        fs::write(pc.chemin("fichier"), "").unwrap();
        let mut emplacement = pc.lancer();
        assert!(emplacement.changer(&pc.chemin("fichier"), Remplissage::Copier).is_err());
        assert_eq!(emplacement.dossier(), pc.chemin(NOM_DOSSIER));
        assert_eq!(pc.lancer().dossier(), pc.chemin(NOM_DOSSIER));
    }

    #[test]
    fn reglage_abime() {
        let pc = Pc::nouveau();
        pc.wiki(NOM_DOSSIER, "Une");
        pc.wiki("ailleurs", "Deux");
        pc.wiki("donnees", "Ancienne");
        let defaut = pc.chemin(NOM_DOSSIER);
        for (contenu, dossier, titre) in [
            (&b"{"[..], "ailleurs", "Deux"),
            (b"\0\0", NOM_DOSSIER, "Une"),
            (b"\xff", "ailleurs", "Deux"),
        ] {
            fs::write(defaut.join(FICHIER), contenu).unwrap();
            let mut emplacement = pc.lancer();
            // Ne ramène pas de lui-même au dossier par défaut.
            assert!(matches!(emplacement.ouvrir(), Err(Erreur::EmplacementIllisible(_))));
            assert_eq!(fs::read(defaut.join(FICHIER)).unwrap(), contenu);

            let choisi = emplacement.destination(&pc.chemin(dossier)).unwrap().unwrap();
            assert!(contient(&emplacement.changer(&choisi, Remplissage::Garder).unwrap(), titre));
            assert!(contient(&pc.lancer().ouvrir().unwrap().0, titre));
        }
    }

    #[test]
    fn destinations() {
        let pc = Pc::nouveau();
        pc.wiki(NOM_DOSSIER, "Une");
        pc.wiki("autre wiki", "Deux");
        fs::create_dir(pc.chemin("vide")).unwrap();
        fs::create_dir(pc.chemin("occupé")).unwrap();
        fs::write(pc.chemin("occupé/lettre.txt"), "").unwrap();
        let emplacement = pc.lancer();
        let destination = |nom: &str| emplacement.destination(&pc.chemin(nom)).unwrap();
        assert_eq!(destination("vide"), Some(pc.chemin("vide")));
        assert_eq!(destination("occupé"), Some(pc.chemin("occupé/Wiki Forum")));
        assert_eq!(destination("autre wiki"), Some(pc.chemin("autre wiki")));
        assert_eq!(destination(NOM_DOSSIER), None);
        // Le dossier parent mène au dossier actuel.
        assert_eq!(destination(""), None);
        let images = pc.chemin("Wiki Forum/images");
        assert!(matches!(emplacement.destination(&images), Err(Erreur::DossierDuWiki)));
    }
}

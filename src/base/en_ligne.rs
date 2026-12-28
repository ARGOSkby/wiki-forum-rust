//! Base MySQL ou MariaDB sur un serveur distant.
//!
//! Elle contient les mêmes tables que la base locale, et les images en plus :
//! chaque PC en garde une copie dans un dossier, pour les afficher.

use std::{path::Path, time::Duration};

use mysql::{DriverError, OptsBuilder, SslOpts, error::tls::TlsError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    Base, Erreur, Resultat,
    echange::{ecrire, nom_accepte},
    moteur::{Moteur, valeurs},
};
use crate::mise_a_jour::Numero;

pub const PORT: u16 = 3306;
const LONGUEUR_MAX_NOM_IMAGE: usize = 255;

/// Comme pour SQLite, ne jamais modifier une étape déjà publiée. MySQL valide
/// chaque instruction aussitôt : une étape interrompue est refaite en entier,
/// et chacune de ses instructions doit pouvoir l'être.
const MIGRATIONS: [&[&str]; 1] = [&[
    "CREATE TABLE IF NOT EXISTS categories (
        id   BIGINT PRIMARY KEY AUTO_INCREMENT,
        nom  VARCHAR(200) NOT NULL,
        cle  VARCHAR(700) NOT NULL UNIQUE
     )",
    "CREATE TABLE IF NOT EXISTS tags (
        id   BIGINT PRIMARY KEY AUTO_INCREMENT,
        nom  VARCHAR(200) NOT NULL,
        cle  VARCHAR(700) NOT NULL UNIQUE
     )",
    "CREATE TABLE IF NOT EXISTS pages (
        id           BIGINT PRIMARY KEY AUTO_INCREMENT,
        titre        VARCHAR(200) NOT NULL,
        cle          VARCHAR(700) NOT NULL UNIQUE,
        contenu      LONGTEXT NOT NULL,
        contenu_cle  LONGTEXT NOT NULL,
        categorie_id BIGINT,
        jour         DATE,
        cree_le      BIGINT NOT NULL,
        modifie_le   BIGINT NOT NULL,
        INDEX pages_modifie (modifie_le),
        INDEX pages_jour (jour),
        FOREIGN KEY (categorie_id) REFERENCES categories(id)
     )",
    "CREATE TABLE IF NOT EXISTS page_tags (
        page_id BIGINT NOT NULL,
        tag_id  BIGINT NOT NULL,
        PRIMARY KEY (page_id, tag_id),
        FOREIGN KEY (page_id) REFERENCES pages(id) ON DELETE CASCADE,
        FOREIGN KEY (tag_id) REFERENCES tags(id) ON DELETE CASCADE
     )",
    "CREATE TABLE IF NOT EXISTS versions (
        id         BIGINT PRIMARY KEY AUTO_INCREMENT,
        page_id    BIGINT NOT NULL,
        titre      VARCHAR(200) NOT NULL,
        contenu    LONGTEXT NOT NULL,
        categorie  VARCHAR(200) NOT NULL,
        tags       LONGTEXT NOT NULL,
        jour       DATE,
        modifie_le BIGINT NOT NULL,
        FOREIGN KEY (page_id) REFERENCES pages(id) ON DELETE CASCADE
     )",
    // `cle` est le nom en minuscules, car Windows ignore la casse des fichiers.
    "CREATE TABLE IF NOT EXISTS images (
        cle       VARCHAR(255) PRIMARY KEY,
        nom       VARCHAR(255) NOT NULL,
        empreinte CHAR(64) NOT NULL,
        contenu   LONGBLOB NOT NULL
     )",
]];
const VERSION_SCHEMA: i64 = MIGRATIONS.len() as i64;
/// Première version de l'application qui sait ouvrir chaque schéma.
const OUVERT_DEPUIS: [Numero; MIGRATIONS.len()] = [Numero([0, 7, 0])];

pub fn premiere_version_compatible() -> Numero {
    OUVERT_DEPUIS[MIGRATIONS.len() - 1]
}

/// `utf8mb4_bin` compare comme SQLite : les colonnes `cle` et `contenu_cle`
/// s'occupent déjà de la casse et des accents.
const OPTIONS_TABLE: &str =
    "ENGINE=InnoDB ROW_FORMAT=DYNAMIC DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_bin";

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Securite {
    #[default]
    Verifiee,
    /// Chiffrée, sans vérifier que le serveur est le bon.
    SansVerification,
    Aucune,
}

/// Où se trouve la base, sans le mot de passe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reglages {
    pub serveur: String,
    pub port: u16,
    pub base: String,
    pub utilisateur: String,
    pub securite: Securite,
}

impl Default for Reglages {
    fn default() -> Self {
        Self {
            serveur: String::new(),
            port: PORT,
            base: String::new(),
            utilisateur: String::new(),
            securite: Securite::default(),
        }
    }
}

impl Reglages {
    /// Nom de dossier propre à cette base, pour ses images.
    pub fn nom_de_dossier(&self) -> String {
        let simple = |texte: &str| -> String {
            texte.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect()
        };
        format!("{}-{}-{}", simple(&self.serveur), self.port, simple(&self.base)).to_lowercase()
    }

    fn options(&self, mot_de_passe: &str) -> OptsBuilder {
        let chiffrement = match self.securite {
            Securite::Verifiee => Some(SslOpts::default()),
            Securite::SansVerification => Some(
                SslOpts::default()
                    .with_danger_accept_invalid_certs(true)
                    .with_danger_skip_domain_validation(true),
            ),
            Securite::Aucune => None,
        };
        OptsBuilder::new()
            .ip_or_hostname(Some(&self.serveur))
            .tcp_port(self.port)
            // Sinon, un serveur sur ce PC serait joint autrement que demandé.
            .prefer_socket(false)
            .db_name(Some(&self.base))
            .user(Some(&self.utilisateur))
            .pass(Some(mot_de_passe))
            .ssl_opts(chiffrement)
            .tcp_connect_timeout(Some(Duration::from_secs(10)))
            .read_timeout(Some(Duration::from_secs(20)))
            .write_timeout(Some(Duration::from_secs(20)))
            // Une valeur trop longue doit être refusée, et non coupée.
            .init(vec![
                "SET SESSION sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION', \
                 innodb_lock_wait_timeout = 10",
            ])
    }
}

impl Base {
    /// Se connecte à la base et y crée les tables au besoin. Peut attendre
    /// longtemps le serveur.
    pub fn ouvrir_en_ligne(reglages: &Reglages, mot_de_passe: &str) -> Resultat<Self> {
        let moteur = Moteur::mysql(reglages.options(mot_de_passe).into())?;
        preparer(&moteur)?;
        Ok(Self { moteur })
    }

    pub fn est_en_ligne(&self) -> bool {
        matches!(self.moteur, Moteur::Mysql(_))
    }

    /// Parmi ces images, celles dont la copie sur ce PC manque ou a changé.
    pub fn images_a_telecharger(&self, dossier: &Path, noms: &[String]) -> Resultat<Vec<String>> {
        if noms.is_empty() || !self.est_en_ligne() {
            return Ok(Vec::new());
        }
        let cles = noms.iter().map(|nom| nom.to_lowercase().into()).collect();
        let places = vec!["?"; noms.len()].join(", ");
        let mut manquantes = Vec::new();
        let sql = format!("SELECT nom, empreinte FROM images WHERE cle IN ({places})");
        for mut ligne in self.moteur.lignes(&sql, cles)? {
            let (nom, voulue): (String, String) = (ligne.lire(0)?, ligne.lire(1)?);
            // Le nom vient du serveur : il ne doit pas sortir du dossier.
            if nom_accepte(&nom)
                && !std::fs::read(dossier.join(&nom)).is_ok_and(|c| empreinte(&c) == voulue)
            {
                manquantes.push(nom);
            }
        }
        Ok(manquantes)
    }

    pub fn telecharger_images(&self, dossier: &Path, noms: &[String]) -> Resultat<()> {
        for nom in noms {
            if let Some(contenu) = lire_image(&self.moteur, nom)? {
                ecrire(&dossier.join(nom), &contenu)?;
            }
        }
        Ok(())
    }
}

/// Crée les tables, ou les met à jour.
fn preparer(moteur: &Moteur) -> Resultat<()> {
    // Une seule requête, pour ne pas confondre une base que l'application
    // prépare depuis un autre PC avec celle d'un autre logiciel.
    let tables: Vec<String> = moteur.colonne(
        "SELECT table_name FROM information_schema.tables
         WHERE table_schema = DATABASE() AND table_name IN
             ('wiki_schema', 'pages', 'categories', 'tags', 'page_tags', 'versions', 'images')",
    )?;
    if !tables.iter().any(|table| table == "wiki_schema") {
        if let Some(table) = tables.into_iter().next() {
            return Err(Erreur::BaseOccupee(table));
        }
        moteur.executer(
            &format!(
                "CREATE TABLE IF NOT EXISTS wiki_schema (
                    id      INT PRIMARY KEY,
                    version BIGINT NOT NULL
                 ) {OPTIONS_TABLE}"
            ),
            vec![],
        )?;
    }
    let lire = || moteur.valeur("SELECT version FROM wiki_schema WHERE id = 1", vec![]);
    let mut version: Option<i64> = lire()?;
    if version.is_none() {
        // Un autre PC peut aussi être en train de créer la table.
        moteur.executer("INSERT IGNORE INTO wiki_schema (id, version) VALUES (1, 0)", vec![])?;
        version = lire()?;
    }
    let version = version.ok_or(Erreur::ValeurInattendue)?;
    let faites = usize::try_from(version).map_err(|_| Erreur::ValeurInattendue)?;
    let etapes = MIGRATIONS.get(faites..).ok_or(Erreur::VersionTropRecente)?;
    for (etape, numero) in etapes.iter().zip(version + 1..) {
        for instruction in *etape {
            let options = if instruction.starts_with("CREATE TABLE") { OPTIONS_TABLE } else { "" };
            moteur.executer(&format!("{instruction} {options}"), vec![])?;
        }
        moteur.executer(
            "UPDATE wiki_schema SET version = GREATEST(version, ?) WHERE id = 1",
            valeurs![numero],
        )?;
    }
    Ok(())
}

/// Au début d'une transaction, attend que les autres PC aient fini d'écrire.
/// Vérifie aussi qu'une version plus récente n'a pas changé les tables.
pub(super) fn verrouiller(moteur: &Moteur) -> Resultat<()> {
    let version: Option<i64> =
        moteur.valeur("SELECT version FROM wiki_schema WHERE id = 1 FOR UPDATE", vec![])?;
    match version {
        Some(VERSION_SCHEMA) => Ok(()),
        Some(_) => Err(Erreur::VersionTropRecente),
        None => Err(Erreur::ValeurInattendue),
    }
}

// ---------------------------------------------------------------- Images

fn empreinte(contenu: &[u8]) -> String {
    format!("{:x}", Sha256::digest(contenu))
}

pub(super) fn noms_des_images(moteur: &Moteur) -> Resultat<Vec<String>> {
    let noms: Vec<String> = moteur.colonne("SELECT nom FROM images ORDER BY nom")?;
    Ok(noms.into_iter().filter(|nom| nom_accepte(nom)).collect())
}

pub(super) fn lire_image(moteur: &Moteur, nom: &str) -> Resultat<Option<Vec<u8>>> {
    moteur.valeur("SELECT contenu FROM images WHERE cle = ?", valeurs![nom.to_lowercase()])
}

/// `None` si aucune image n'a ce nom, sinon si c'est la même.
pub(super) fn meme_image(moteur: &Moteur, nom: &str, contenu: &[u8]) -> Resultat<Option<bool>> {
    let existante: Option<String> = moteur
        .valeur("SELECT empreinte FROM images WHERE cle = ?", valeurs![nom.to_lowercase()])?;
    Ok(existante.map(|existante| existante == empreinte(contenu)))
}

pub(super) fn ecrire_image(moteur: &Moteur, nom: &str, contenu: &[u8]) -> Resultat<()> {
    moteur.executer(
        "REPLACE INTO images (cle, nom, empreinte, contenu) VALUES (?, ?, ?, ?)",
        valeurs![nom.to_lowercase(), nom, empreinte(contenu), contenu],
    )
}

pub(super) fn nom_d_image_trop_long(nom: &str) -> bool {
    nom.to_lowercase().chars().count().max(nom.chars().count()) > LONGUEUR_MAX_NOM_IMAGE
}

// --------------------------------------------------------------- Erreurs

/// Explique une erreur de MySQL et ce qu'on peut y faire.
pub(super) fn expliquer(erreur: &mysql::Error) -> String {
    use mysql::Error;
    let certificat = "Le certificat du serveur n'a pas pu être vérifié. Si c'est normal pour ce \
                      serveur, choisissez « Chiffrée, certificat non vérifié ».";
    let injoignable = "Impossible de joindre le serveur de la base en ligne.";
    match erreur {
        Error::MySqlError(e) => {
            let conseil = match e.code {
                1044 | 1142 | 1227 => "Cet utilisateur n'a pas les droits nécessaires sur la base.",
                1045 | 1698 => {
                    "Le serveur refuse la connexion. Vérifiez l'utilisateur et le mot de passe, \
                     et que cet utilisateur peut se connecter depuis ce PC."
                }
                1049 => "Cette base n'existe pas sur le serveur. Créez-la d'abord.",
                1130 => "Le serveur n'accepte pas les connexions depuis ce PC.",
                1040 | 1203 => "Le serveur a trop de connexions ouvertes. Réessayez plus tard.",
                1153 => "C'est trop gros pour le serveur (réglage « max_allowed_packet »).",
                1205 | 1213 => "La base est occupée par un autre PC. Réessayez.",
                3159 => "Ce serveur exige une connexion chiffrée.",
                _ => "Le serveur a renvoyé une erreur.",
            };
            format!("{conseil}\n({} : {})", e.code, e.message)
        }
        Error::DriverError(DriverError::TlsNotSupported) => {
            "Ce serveur ne propose pas de connexion chiffrée.".to_owned()
        }
        Error::DriverError(DriverError::PacketTooLarge) => {
            "C'est trop gros pour le serveur (réglage « max_allowed_packet »).".to_owned()
        }
        Error::TlsError(TlsError::InvalidDnsName(_)) => certificat.to_owned(),
        // Selon le moment où il est refusé, l'erreur n'a pas la même forme.
        _ if erreur.to_string().contains("certificate") => certificat.to_owned(),
        Error::IoError(e) => format!("{injoignable}\n({e})"),
        Error::CodecError(e) => format!("{injoignable}\n({e})"),
        Error::DriverError(e) => format!("{injoignable}\n({e})"),
        Error::TlsError(e) => format!("La connexion n'a pas pu être chiffrée.\n({e})"),
        _ => format!("Erreur de la base en ligne : {erreur}"),
    }
}

/// Ces tests ont besoin d'un serveur jetable, où ils créent des bases sans les
/// supprimer : `WIKI_TEST_MYSQL=utilisateur:mot_de_passe@serveur:port`. Sans
/// lui, ils ne vérifient rien.
#[cfg(test)]
pub(super) mod tests {
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicU32, Ordering},
    };

    use mysql::{Conn, prelude::Queryable};
    use tempfile::TempDir;

    use super::*;
    use crate::base::{
        Filtre, Saisie,
        echange::{Bilan, Import, Mode, exporter},
    };

    /// Réglages d'une base qui vient d'être créée, et son mot de passe.
    fn nouvelle_base() -> Option<(Reglages, String)> {
        static NUMERO: AtomicU32 = AtomicU32::new(0);
        let acces = std::env::var("WIKI_TEST_MYSQL").ok()?;
        let (compte, serveur) = acces.rsplit_once('@').unwrap();
        let (utilisateur, mot_de_passe) = compte.split_once(':').unwrap();
        let (serveur, port) = serveur.split_once(':').unwrap();
        let numero = NUMERO.fetch_add(1, Ordering::Relaxed);
        let instant = chrono::Utc::now().timestamp_micros();
        let mut reglages = Reglages {
            serveur: serveur.into(),
            port: port.parse().unwrap(),
            base: String::new(),
            utilisateur: utilisateur.into(),
            securite: Securite::SansVerification,
        };
        let base = format!("wiki_test_{instant}_{numero}");
        let mut connexion =
            Conn::new(reglages.options(mot_de_passe).db_name(None::<&str>)).unwrap();
        connexion.query_drop(format!("CREATE DATABASE {base}")).unwrap();
        reglages.base = base;
        Some((reglages, mot_de_passe.into()))
    }

    pub fn base() -> Option<Base> {
        let (reglages, mot_de_passe) = nouvelle_base()?;
        Some(Base::ouvrir_en_ligne(&reglages, &mot_de_passe).unwrap())
    }

    fn saisie(titre: &str, contenu: &str) -> Saisie {
        Saisie {
            titre: titre.into(),
            contenu: contenu.into(),
            categorie: "Été".into(),
            tags: vec!["x".into(), "Œuf".into()],
            jour: "2026-12-28".parse().ok(),
        }
    }

    /// Tout ce que contient un wiki, hormis les ids.
    fn contenu(base: &Base) -> BTreeMap<String, String> {
        let apercus = base.rechercher(&Filtre::default()).unwrap();
        apercus
            .iter()
            .map(|a| {
                let page = base.lire(a.id).unwrap();
                let versions = base.versions(a.id).unwrap();
                let versions: Vec<_> =
                    versions.into_iter().map(|v| (v.saisie, v.modifie_le)).collect();
                let dates = (page.cree_le, page.modifie_le);
                (a.titre.clone(), format!("{:?} {dates:?} {versions:?}", page.saisie()))
            })
            .collect()
    }

    #[test]
    fn du_pc_vers_le_serveur_et_retour() {
        let Some(en_ligne) = base() else { return };
        let dossier = TempDir::new().unwrap();
        let chemin = |nom: &str| dossier.path().join(nom);
        let mut locale = Base::ouvrir(&chemin("wiki.db")).unwrap();
        // Plusieurs lots, un contenu de plus de 64 Ko et un titre dont la clé
        // est bien plus longue que lui.
        for n in 0..250 {
            locale.enregistrer(None, &saisie(&format!("Page {n}"), "[[Page 1]] 🦀")).unwrap();
        }
        let longue = saisie(&"ﬃ".repeat(200), &"é".repeat(400_000));
        let id = locale.enregistrer(None, &longue).unwrap();
        locale.enregistrer(Some(id), &Saisie { contenu: "court".into(), ..longue }).unwrap();
        ecrire(&chemin("images/sous/Chat.png"), b"chat").unwrap();
        let export = chemin("export.db");
        assert_eq!(exporter(&locale, &chemin("images"), &export).unwrap(), (251, 1));

        let import = Import::preparer(&en_ligne, &export).unwrap();
        assert_eq!(import.ajout, Bilan { nouvelles: 251, ..Default::default() });
        for mode in [Mode::Ajouter, Mode::Remplacer] {
            import.fusionner(&en_ligne, &chemin("copie"), mode).unwrap();
            assert_eq!(en_ligne.compter().unwrap().total, 251);
            assert_eq!(contenu(&en_ligne), contenu(&locale));
        }
        let import = Import::preparer(&en_ligne, &export).unwrap();
        assert_eq!(import.ajout, Bilan { identiques: 251, ..Default::default() });

        let retour = chemin("retour.db");
        assert_eq!(exporter(&en_ligne, &chemin("copie"), &retour).unwrap(), (251, 1));
        let revenue = Base::ouvrir(&chemin("revenue.db")).unwrap();
        let import = Import::preparer(&revenue, &retour).unwrap();
        import.fusionner(&revenue, &chemin("images 2"), Mode::Ajouter).unwrap();
        assert_eq!(contenu(&revenue), contenu(&locale));
        assert_eq!(std::fs::read(chemin("images 2/sous/Chat.png")).unwrap(), b"chat");
    }

    #[test]
    fn images_partagees() {
        let Some(base) = base() else { return };
        let (pc1, pc2) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let (pc1, pc2) = (pc1.path(), pc2.path());
        base.ecrire_image(pc1, "Chat.png", b"un").unwrap();
        assert_eq!(base.meme_image(pc2, "chat.PNG", b"un").unwrap(), Some(true));
        assert_eq!(base.meme_image(pc2, "chat.png", b"deux").unwrap(), Some(false));
        assert_eq!(base.meme_image(pc2, "chat-2.png", b"un").unwrap(), None);

        let demande = ["chat.png".to_owned(), "absente.png".to_owned()];
        assert_eq!(base.images_a_telecharger(pc1, &demande).unwrap(), [""; 0]);
        let manquantes = base.images_a_telecharger(pc2, &demande).unwrap();
        assert_eq!(manquantes, ["Chat.png"]);
        base.telecharger_images(pc2, &manquantes).unwrap();
        assert_eq!(std::fs::read(pc2.join("Chat.png")).unwrap(), b"un");
        // Une image remplacée depuis un autre PC est téléchargée à nouveau.
        base.ecrire_image(pc1, "Chat.png", b"deux").unwrap();
        assert_eq!(base.images_a_telecharger(pc2, &demande).unwrap(), ["Chat.png"]);

        // Un nom piégé ne sort pas du dossier.
        ecrire_image(&base.moteur, "../piege.png", b"non").unwrap();
        let piege = ["../piege.png".to_owned()];
        assert_eq!(base.images_a_telecharger(pc2, &piege).unwrap(), [""; 0]);
    }

    #[test]
    fn deux_pc_en_meme_temps() {
        let Some((reglages, mot_de_passe)) = nouvelle_base() else { return };
        // Les tables sont créées par tous à la fois.
        let ouvrir = || Base::ouvrir_en_ligne(&reglages, &mot_de_passe).unwrap();
        std::thread::scope(|s| {
            for pc in 0..4 {
                s.spawn(move || {
                    let mut base = ouvrir();
                    for n in 0..10 {
                        base.enregistrer(None, &saisie(&format!("{pc} {n}"), "")).unwrap();
                    }
                });
            }
        });
        let mut base = ouvrir();
        assert_eq!(base.compter().unwrap().total, 40);
        assert_eq!(base.categories().unwrap().len(), 1);

        // Aucune des versions écrites en même temps n'est perdue.
        let id = base.enregistrer(None, &saisie("Commune", "")).unwrap();
        std::thread::scope(|s| {
            for pc in 0..4 {
                s.spawn(move || {
                    let mut base = ouvrir();
                    for n in 0..10 {
                        base.enregistrer(Some(id), &saisie("Commune", &format!("{pc} {n}")))
                            .unwrap();
                    }
                });
            }
        });
        let versions = base.versions(id).unwrap();
        let contenus: std::collections::HashSet<_> =
            versions.iter().map(|v| &v.saisie.contenu).collect();
        assert_eq!((versions.len(), contenus.len()), (40, 40));
    }

    #[test]
    fn connexion_coupee() {
        let Some(mut base) = base() else { return };
        let id = base.enregistrer(None, &saisie("Une", "avant")).unwrap();
        base.moteur.couper();
        assert!(matches!(base.lire(id), Err(Erreur::Mysql(_))));
        // L'opération suivante se reconnecte.
        assert_eq!(base.lire(id).unwrap().contenu, "avant");

        // Rien n'est enregistré à moitié.
        let resultat = base.moteur.transaction(|| {
            base.moteur.executer("UPDATE pages SET titre = 'Deux'", vec![])?;
            base.moteur.couper();
            let _ = base.lire(id);
            base.moteur.executer("UPDATE pages SET contenu = 'non'", vec![])
        });
        assert!(matches!(resultat, Err(Erreur::ConnexionPerdue)));
        let page = base.lire(id).unwrap();
        assert_eq!((page.titre.as_str(), page.contenu.as_str()), ("Une", "avant"));
    }

    #[test]
    fn connexions_refusees() {
        let Some((reglages, mot_de_passe)) = nouvelle_base() else { return };
        let essayer = |reglages: &Reglages, mot_de_passe: &str| {
            Base::ouvrir_en_ligne(reglages, mot_de_passe).err().unwrap().to_string()
        };
        assert!(essayer(&reglages, "faux").contains("mot de passe"));
        let ailleurs = Reglages { base: "wiki_absente".into(), ..reglages.clone() };
        assert!(essayer(&ailleurs, &mot_de_passe).contains("n'existe pas"));
        let ferme = Reglages { port: 1, ..reglages.clone() };
        assert!(essayer(&ferme, &mot_de_passe).contains("Impossible de joindre"));
        // Les serveurs de test ont un certificat fait par eux-mêmes.
        let verifiee = Reglages { securite: Securite::Verifiee, ..reglages.clone() };
        let message = essayer(&verifiee, &mot_de_passe);
        assert!(message.contains("certificat non vérifié"), "{message}");
        let claire = Reglages { securite: Securite::Aucune, ..reglages.clone() };
        Base::ouvrir_en_ligne(&claire, &mot_de_passe).unwrap();

        // Une base plus récente, puis celle d'un autre logiciel.
        let base = Base::ouvrir_en_ligne(&reglages, &mot_de_passe).unwrap();
        base.moteur.executer("UPDATE wiki_schema SET version = 99", vec![]).unwrap();
        assert!(matches!(base.en_une_fois(|| Ok(())), Err(Erreur::VersionTropRecente)));
        assert!(essayer(&reglages, &mot_de_passe).contains("plus récente"));
        base.moteur.executer("DROP TABLE wiki_schema", vec![]).unwrap();
        assert!(essayer(&reglages, &mot_de_passe).contains("autre logiciel"));
    }

    #[test]
    fn nom_de_dossier() {
        let reglages = Reglages {
            serveur: "SQL.exemple.fr".into(),
            base: "../wiki".into(),
            ..Default::default()
        };
        assert_eq!(reglages.nom_de_dossier(), "sql-exemple-fr-3306----wiki");
    }
}

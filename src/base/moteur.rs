//! Accès commun à SQLite et à MySQL : exécuter une requête et lire ses lignes.
//!
//! Les requêtes du wiki sont écrites une seule fois, avec ce que les deux
//! bases comprennent. Les paramètres y sont notés `?`.

use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

use chrono::NaiveDate;
use mysql::{Conn, Opts, prelude::Queryable};
use rusqlite::{
    Connection, ToSql, params_from_iter,
    types::{Assign, ValueRef},
};

use super::{Erreur, Resultat, en_ligne};

/// Au-delà, le serveur ou le réseau a pu fermer la connexion : on vérifie.
const REPOS_MAX: Duration = Duration::from_secs(30);

/// Limites d'une insertion de plusieurs lignes à la fois.
const LIGNES_PAR_LOT: usize = 100;
const OCTETS_PAR_LOT: usize = 512 * 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Valeur {
    #[default]
    Nul,
    Entier(i64),
    Texte(String),
    Octets(Vec<u8>),
    /// Un type que le wiki n'utilise pas, dans une base modifiée ailleurs.
    Autre,
}

impl Valeur {
    fn poids(&self) -> usize {
        match self {
            Self::Texte(texte) => texte.len(),
            Self::Octets(octets) => octets.len(),
            _ => 8,
        }
    }
}

macro_rules! depuis {
    ($($type:ty => |$v:ident| $valeur:expr;)*) => {
        $(impl From<$type> for Valeur {
            fn from($v: $type) -> Self {
                $valeur
            }
        })*
    };
}
depuis! {
    i64 => |v| Self::Entier(v);
    &str => |v| Self::Texte(v.to_owned());
    &String => |v| Self::Texte(v.clone());
    String => |v| Self::Texte(v);
    &[u8] => |v| Self::Octets(v.to_owned());
    NaiveDate => |v| Self::Texte(v.to_string());
}

impl<T: Into<Valeur>> From<Option<T>> for Valeur {
    fn from(valeur: Option<T>) -> Self {
        valeur.map_or(Self::Nul, Into::into)
    }
}

/// Paramètres d'une requête, de types différents.
macro_rules! valeurs {
    ($($v:expr),* $(,)?) => { vec![$($crate::base::moteur::Valeur::from($v)),*] };
}
pub(super) use valeurs;

impl ToSql for Valeur {
    fn to_sql(&self, place: Assign) -> rusqlite::Result<()> {
        match self {
            Self::Nul | Self::Autre => ValueRef::Null,
            Self::Entier(entier) => ValueRef::Integer(*entier),
            Self::Texte(texte) => ValueRef::Text(texte.as_bytes()),
            Self::Octets(octets) => ValueRef::Blob(octets),
        }
        .to_sql(place)
    }
}

fn depuis_sqlite(valeur: ValueRef) -> Valeur {
    match valeur {
        ValueRef::Null => Valeur::Nul,
        ValueRef::Integer(entier) => Valeur::Entier(entier),
        ValueRef::Text(texte) => {
            String::from_utf8(texte.to_vec()).map_or(Valeur::Autre, Valeur::Texte)
        }
        ValueRef::Blob(octets) => Valeur::Octets(octets.to_vec()),
        ValueRef::Real(_) => Valeur::Autre,
    }
}

fn vers_mysql(valeur: Valeur) -> mysql::Value {
    match valeur {
        Valeur::Nul | Valeur::Autre => mysql::Value::NULL,
        Valeur::Entier(entier) => mysql::Value::Int(entier),
        Valeur::Texte(texte) => mysql::Value::Bytes(texte.into_bytes()),
        Valeur::Octets(octets) => mysql::Value::Bytes(octets),
    }
}

fn depuis_mysql(valeur: mysql::Value) -> Valeur {
    match valeur {
        mysql::Value::NULL => Valeur::Nul,
        mysql::Value::Int(entier) => Valeur::Entier(entier),
        mysql::Value::UInt(entier) => i64::try_from(entier).map_or(Valeur::Autre, Valeur::Entier),
        mysql::Value::Bytes(octets) => Valeur::Octets(octets),
        mysql::Value::Date(annee, mois, jour, ..) => {
            NaiveDate::from_ymd_opt(annee.into(), mois.into(), jour.into())
                .map_or(Valeur::Autre, Valeur::from)
        }
        _ => Valeur::Autre,
    }
}

/// Une ligne de résultat. Lire une colonne la vide.
#[derive(Debug)]
pub struct Ligne(Vec<Valeur>);

impl Ligne {
    pub fn lire<T: Colonne>(&mut self, colonne: usize) -> Resultat<T> {
        let valeur = self.0.get_mut(colonne).map(std::mem::take);
        valeur.and_then(T::depuis).ok_or(Erreur::ValeurInattendue)
    }
}

/// Un type qu'une colonne peut contenir.
pub trait Colonne: Sized {
    fn depuis(valeur: Valeur) -> Option<Self>;
}

impl Colonne for i64 {
    fn depuis(valeur: Valeur) -> Option<Self> {
        if let Valeur::Entier(entier) = valeur { Some(entier) } else { None }
    }
}

impl Colonne for u32 {
    fn depuis(valeur: Valeur) -> Option<Self> {
        i64::depuis(valeur)?.try_into().ok()
    }
}

impl Colonne for bool {
    fn depuis(valeur: Valeur) -> Option<Self> {
        Some(i64::depuis(valeur)? != 0)
    }
}

impl Colonne for String {
    fn depuis(valeur: Valeur) -> Option<Self> {
        match valeur {
            Valeur::Texte(texte) => Some(texte),
            // MySQL ne distingue pas le texte des octets.
            Valeur::Octets(octets) => String::from_utf8(octets).ok(),
            _ => None,
        }
    }
}

impl Colonne for Vec<u8> {
    fn depuis(valeur: Valeur) -> Option<Self> {
        if let Valeur::Octets(octets) = valeur { Some(octets) } else { None }
    }
}

impl Colonne for NaiveDate {
    fn depuis(valeur: Valeur) -> Option<Self> {
        String::depuis(valeur)?.parse().ok()
    }
}

impl<T: Colonne> Colonne for Option<T> {
    fn depuis(valeur: Valeur) -> Option<Self> {
        match valeur {
            Valeur::Nul => Some(None),
            valeur => T::depuis(valeur).map(Some),
        }
    }
}

pub enum Moteur {
    Sqlite(Connection),
    Mysql(RefCell<Distant>),
}

/// Une connexion à un serveur MySQL, rétablie au besoin.
pub struct Distant {
    options: Opts,
    /// `None` quand elle a été perdue.
    connexion: Option<Conn>,
    dernier_usage: Instant,
    /// Une transaction interrompue ne doit pas continuer sur une nouvelle
    /// connexion.
    en_transaction: bool,
}

impl Distant {
    fn utiliser<T>(&mut self, f: impl FnOnce(&mut Conn) -> mysql::Result<T>) -> Resultat<T> {
        if !self.en_transaction {
            let au_repos = self.dernier_usage.elapsed() > REPOS_MAX;
            if au_repos && self.connexion.as_mut().is_some_and(|c| c.ping().is_err()) {
                self.connexion = None;
            }
            if self.connexion.is_none() {
                self.connexion = Some(Conn::new(self.options.clone())?);
            }
        }
        let connexion = self.connexion.as_mut().ok_or(Erreur::ConnexionPerdue)?;
        let resultat = f(connexion);
        self.dernier_usage = Instant::now();
        // Hormis un refus du serveur, l'état de la connexion est inconnu.
        if matches!(&resultat, Err(e) if !matches!(e, mysql::Error::MySqlError(_))) {
            self.connexion = None;
        }
        Ok(resultat?)
    }
}

impl Moteur {
    pub fn mysql(options: Opts) -> Resultat<Self> {
        let connexion = Some(Conn::new(options.clone())?);
        let dernier_usage = Instant::now();
        let distant = Distant { options, connexion, dernier_usage, en_transaction: false };
        Ok(Self::Mysql(RefCell::new(distant)))
    }

    pub fn executer(&self, sql: &str, valeurs: Vec<Valeur>) -> Resultat<()> {
        self.inserer(sql, valeurs).map(drop)
    }

    /// Exécute une insertion et renvoie l'id de la nouvelle ligne.
    pub fn inserer(&self, sql: &str, valeurs: Vec<Valeur>) -> Resultat<i64> {
        match self {
            Self::Sqlite(connexion) => {
                connexion.prepare_cached(sql)?.execute(params_from_iter(&valeurs))?;
                Ok(connexion.last_insert_rowid())
            }
            Self::Mysql(distant) => distant.borrow_mut().utiliser(|connexion| {
                connexion.exec_drop(sql, parametres(valeurs))?;
                Ok(connexion.last_insert_id() as i64)
            }),
        }
    }

    /// Insère plusieurs lignes en peu de requêtes, car chacune fait un
    /// aller-retour jusqu'au serveur. `debut` va jusqu'aux noms des colonnes.
    pub fn inserer_lot(&self, debut: &str, lignes: Vec<Vec<Valeur>>) -> Resultat<()> {
        let mut lot: Vec<Valeur> = Vec::new();
        let (mut nombre, mut poids) = (0, 0);
        let mut colonnes = 0;
        let envoyer = |lot: Vec<Valeur>, nombre: usize, colonnes: usize| {
            let ligne = format!("({})", vec!["?"; colonnes].join(", "));
            self.executer(&format!("{debut} VALUES {}", vec![ligne; nombre].join(", ")), lot)
        };
        for ligne in lignes {
            let ajout: usize = ligne.iter().map(Valeur::poids).sum();
            if nombre > 0 && (nombre == LIGNES_PAR_LOT || poids + ajout > OCTETS_PAR_LOT) {
                envoyer(std::mem::take(&mut lot), nombre, colonnes)?;
                (nombre, poids) = (0, 0);
            }
            colonnes = ligne.len();
            lot.extend(ligne);
            nombre += 1;
            poids += ajout;
        }
        if nombre > 0 { envoyer(lot, nombre, colonnes) } else { Ok(()) }
    }

    pub fn lignes(&self, sql: &str, valeurs: Vec<Valeur>) -> Resultat<Vec<Ligne>> {
        match self {
            Self::Sqlite(connexion) => {
                let mut requete = connexion.prepare_cached(sql)?;
                let colonnes = requete.column_count();
                let lignes = requete.query_map(params_from_iter(&valeurs), |l| {
                    (0..colonnes)
                        .map(|c| l.get_ref(c).map(depuis_sqlite))
                        .collect::<Result<_, _>>()
                        .map(Ligne)
                })?;
                Ok(lignes.collect::<Result<_, _>>()?)
            }
            Self::Mysql(distant) => distant.borrow_mut().utiliser(|connexion| {
                connexion.exec_map(sql, parametres(valeurs), |ligne: mysql::Row| {
                    Ligne(ligne.unwrap().into_iter().map(depuis_mysql).collect())
                })
            }),
        }
    }

    /// Première ligne du résultat.
    pub fn ligne(&self, sql: &str, valeurs: Vec<Valeur>) -> Resultat<Option<Ligne>> {
        Ok(self.lignes(sql, valeurs)?.into_iter().next())
    }

    /// Première colonne de la première ligne du résultat.
    pub fn valeur<T: Colonne>(&self, sql: &str, valeurs: Vec<Valeur>) -> Resultat<Option<T>> {
        self.ligne(sql, valeurs)?.map(|mut l| l.lire(0)).transpose()
    }

    /// Première colonne de toutes les lignes du résultat.
    pub fn colonne<T: Colonne, C: FromIterator<T>>(&self, sql: &str) -> Resultat<C> {
        self.lignes(sql, Vec::new())?.iter_mut().map(|l| l.lire(0)).collect()
    }

    /// Exécute `f` en entier ou pas du tout. Une seule écriture a lieu à la
    /// fois, même depuis plusieurs PC.
    pub fn transaction<T>(&self, f: impl FnOnce() -> Resultat<T>) -> Resultat<T> {
        self.transaction_si(|| f().map(|valeur| (valeur, true)))
    }

    /// Comme [`Self::transaction`], mais `f` indique aussi s'il faut garder
    /// ses modifications.
    pub fn transaction_si<T>(&self, f: impl FnOnce() -> Resultat<(T, bool)>) -> Resultat<T> {
        self.commencer()?;
        let resultat = f();
        let garder = matches!(resultat, Ok((_, true)));
        let fin = self.terminer(garder);
        let (valeur, _) = resultat?;
        fin?;
        Ok(valeur)
    }

    fn commencer(&self) -> Resultat<()> {
        match self {
            // Prend tout de suite le verrou d'écriture.
            Self::Sqlite(connexion) => connexion.execute_batch("BEGIN IMMEDIATE")?,
            Self::Mysql(distant) => {
                {
                    let mut distant = distant.borrow_mut();
                    distant.utiliser(|c| c.query_drop("START TRANSACTION"))?;
                    distant.en_transaction = true;
                }
                if let Err(erreur) = en_ligne::verrouiller(self) {
                    let _ = self.terminer(false);
                    return Err(erreur);
                }
            }
        }
        Ok(())
    }

    fn terminer(&self, garder: bool) -> Resultat<()> {
        let fin = if garder { "COMMIT" } else { "ROLLBACK" };
        match self {
            Self::Sqlite(connexion) => {
                let resultat = connexion.execute_batch(fin);
                if resultat.is_err() && !connexion.is_autocommit() {
                    let _ = connexion.execute_batch("ROLLBACK");
                }
                Ok(resultat?)
            }
            Self::Mysql(distant) => {
                let mut distant = distant.borrow_mut();
                let resultat = distant.utiliser(|c| c.query_drop(fin));
                if resultat.is_err() {
                    // Le serveur annule ce qu'une connexion fermée n'a pas validé.
                    distant.connexion = None;
                }
                distant.en_transaction = false;
                resultat
            }
        }
    }
}

fn parametres(valeurs: Vec<Valeur>) -> mysql::Params {
    if valeurs.is_empty() {
        return mysql::Params::Empty;
    }
    mysql::Params::Positional(valeurs.into_iter().map(vers_mysql).collect())
}

#[cfg(test)]
impl Moteur {
    /// Ferme la connexion comme le ferait une coupure du réseau.
    pub fn couper(&self) {
        let Self::Mysql(distant) = self else { return };
        let mut distant = distant.borrow_mut();
        let id = distant.connexion.as_ref().unwrap().connection_id();
        let mut autre = Conn::new(distant.options.clone()).unwrap();
        autre.query_drop(format!("KILL {id}")).unwrap();
        distant.dernier_usage = Instant::now();
    }
}

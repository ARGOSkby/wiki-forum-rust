//! Normalisation du texte pour comparer et chercher sans tenir compte de la
//! casse ni des accents.

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

fn plier_caractere(c: char, sortie: &mut String) {
    for d in std::iter::once(c).nfkd().filter(|d| !is_combining_mark(*d)) {
        for m in d.to_lowercase() {
            match m {
                'œ' => sortie.push_str("oe"),
                'æ' => sortie.push_str("ae"),
                'ß' => sortie.push_str("ss"),
                '’' => sortie.push('\''),
                m if is_combining_mark(m) => {}
                m => sortie.push(m),
            }
        }
    }
}

/// « Éléphant » devient « elephant », « Cœur » devient « coeur ».
pub fn plier(texte: &str) -> String {
    let mut sortie = String::with_capacity(texte.len());
    for c in texte.chars() {
        plier_caractere(c, &mut sortie);
    }
    sortie
}

/// Supprime les espaces superflus au début, à la fin et entre les mots.
pub fn nettoyer(texte: &str) -> String {
    texte.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Ce qui identifie une page, une catégorie ou un tag d'après son nom.
pub fn cle(nom: &str) -> String {
    plier(&nettoyer(nom))
}

/// Extrait d'environ `longueur` caractères, autour du premier des `mots`
/// (déjà pliés) trouvé dans le texte, ou à défaut le début du texte.
pub fn extrait(texte: &str, mots: &[String], longueur: usize) -> String {
    let caracteres: Vec<char> = texte.chars().collect();
    let mut plie = String::with_capacity(texte.len());
    // Position, dans le texte plié, de chaque caractère d'origine.
    let mut positions = Vec::with_capacity(caracteres.len());
    for &c in &caracteres {
        positions.push(plie.len());
        plier_caractere(c, &mut plie);
    }

    let trouve = mots.iter().filter_map(|mot| plie.find(mot.as_str())).min();
    let mut debut = match trouve {
        Some(octet) => positions
            .partition_point(|&p| p <= octet)
            .saturating_sub(1)
            .saturating_sub(longueur / 3),
        None => 0,
    };
    // Ne pas commencer au milieu d'un mot.
    if debut > 0 {
        while debut > 0 && !caracteres[debut - 1].is_whitespace() {
            debut -= 1;
        }
    }
    let fin = (debut + longueur).min(caracteres.len());

    let mut resultat = String::new();
    if debut > 0 {
        resultat.push_str("… ");
    }
    resultat.push_str(caracteres[debut..fin].iter().collect::<String>().trim());
    if fin < caracteres.len() {
        resultat.push('…');
    }
    resultat
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plie_accents_casse_et_ligatures() {
        assert_eq!(plier("ÉLÉPHANT Cœur ça"), "elephant coeur ca");
        // Même résultat que l'accent soit composé ou décomposé.
        assert_eq!(plier("e\u{301}te\u{301}"), plier("été"));
        assert_eq!(plier("l’été"), "l'ete");
    }

    #[test]
    fn extrait_centre_sur_le_mot_trouve() {
        let texte = format!("{} Éléphant {}", "avant ".repeat(50), "après ".repeat(50));
        let e = extrait(&texte, &["elephant".into()], 60);
        assert!(e.contains("Éléphant"), "{e}");
        assert!(e.starts_with('…') && e.ends_with('…'), "{e}");
    }

    #[test]
    fn extrait_sans_mot_trouve_commence_au_debut() {
        assert_eq!(extrait("Bonjour à tous", &["zzz".into()], 100), "Bonjour à tous");
        assert_eq!(extrait("", &["zzz".into()], 100), "");
    }
}

// Pas de console derrière la fenêtre dans la version finale.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apparence;
mod application;
mod base;
mod calendrier;
mod connexion;
mod images;
mod markdown;
mod outils;
mod texte;

use std::{error::Error, path::PathBuf};

use eframe::egui;

const NOM: &str = "Wiki";

fn main() {
    if let Err(erreur) = lancer() {
        signaler(&erreur.to_string());
        std::process::exit(1);
    }
}

fn lancer() -> Result<(), Box<dyn Error>> {
    let donnees = dossier_donnees()?;
    let images = donnees.join("images");
    std::fs::create_dir_all(&images).map_err(|e| {
        format!(
            "Impossible d'écrire dans le dossier :\n{}\n\n{e}\n\n\
             Placez l'application dans un dossier où vous pouvez écrire, \
             par exemple Documents ou une clé USB.",
            donnees.display()
        )
    })?;
    let chemin = donnees.join("wiki.db");
    let base = base::Base::ouvrir(&chemin)
        .map_err(|e| format!("Impossible d'ouvrir {} :\n\n{e}", chemin.display()))?;

    let icone = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icone.png"))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(NOM)
            .with_app_id("wiki-forum")
            .with_icon(icone)
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([760.0, 480.0]),
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        NOM,
        options,
        Box::new(|cc| {
            apparence::installer(&cc.egui_ctx);
            egui_extras::install_image_loaders(&cc.egui_ctx);
            Ok(Box::new(application::Application::new(base, donnees, &cc.egui_ctx)))
        }),
    )
    .map_err(|e| format!("Impossible d'ouvrir la fenêtre :\n\n{e}").into())
}

/// Tout est rangé à côté de l'exécutable, rien ailleurs sur le PC.
fn dossier_donnees() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(exe.with_file_name("donnees"))
}

#[cfg(windows)]
fn signaler(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let large = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (message, titre) = (large(message), large(NOM));
    // SAFETY : les deux chaînes finissent par un zéro et vivent pendant l'appel.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), message.as_ptr(), titre.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

#[cfg(not(windows))]
fn signaler(message: &str) {
    eprintln!("{message}");
}

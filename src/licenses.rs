//! Build-time notices. Only the selected document is inflated in the normal UI.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    io::{Cursor, Read},
    sync::OnceLock,
};

const BUNDLE: &[u8] = include_bytes!("../assets/third-party-notices.zip");
#[derive(Deserialize, Debug)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub license: String,
    pub docs: Vec<Document>,
}
#[derive(Deserialize, Debug)]
pub struct Document {
    pub name: String,
    pub path: String,
}

pub fn read(path: &str) -> Result<String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(BUNDLE))?;
    let mut text = String::new();
    zip.by_name(path)?.read_to_string(&mut text)?;
    Ok(text)
}
pub fn catalog() -> Result<&'static [Package]> {
    static CATALOG: OnceLock<Result<Vec<Package>, String>> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            (|| -> Result<Vec<Package>> {
                let entries: Vec<Package> = serde_json::from_str(&read("index.json")?)?;
                ensure!(!entries.is_empty(), "No third-party notices");
                Ok(entries)
            })()
            .map_err(|e| e.to_string())
        })
        .as_deref()
        .map_err(|e| anyhow::anyhow!("{e}"))
}
pub fn verify() -> Result<usize> {
    let packages = catalog()?;
    let mut zip = zip::ZipArchive::new(Cursor::new(BUNDLE))?;
    for p in packages {
        ensure!(!p.docs.is_empty(), "No documents: {}", p.name);
        for d in &p.docs {
            let mut text = String::new();
            zip.by_name(&d.path)?.read_to_string(&mut text)?;
            ensure!(!text.trim().is_empty(), "Empty notice: {}", d.path);
        }
    }
    let fonts = packages
        .iter()
        .find(|p| p.name == "epaint_default_fonts")
        .context("Missing font package")?;
    for name in [
        "UFL.txt",
        "OFL.txt",
        "Hack-Regular.txt",
        "egui-icons.txt",
        "emoji-icon-font-mit-license.txt",
    ] {
        ensure!(
            fonts.docs.iter().any(|d| d.name.ends_with(name)),
            "Missing font notice: {name}"
        );
    }
    ensure!(
        packages
            .iter()
            .any(|p| p.name.to_lowercase().contains("rust")
                && p.docs.iter().any(|d| d.name.contains("COPYRIGHT-library"))),
        "Missing standard library notice"
    );
    Ok(packages.len())
}

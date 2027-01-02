//! Portable access to the DAWproject interchange container.
//!
//! DAWproject is a ZIP archive containing `Project.xml`, optional
//! `MetaData.xml`, and referenced media. Keep this layer independent of the
//! window and audio engine so import and export can use it off the audio
//! thread. [`import`] maps a document onto a Bloom session and [`export`]
//! a session onto a document.

pub mod export;
pub mod import;
mod xml;

use std::io::{Read, Write};
use std::path::Path;

/// The interchange files understood by the container layer. XML remains
/// byte-for-byte intact here; session mapping belongs in [`import`].
/// `media` is every other file in the archive (audio, plugin states), by
/// its path inside it, which is what `Project.xml`'s `File path`s name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
    pub project_xml: Vec<u8>,
    pub metadata_xml: Option<Vec<u8>>,
    pub media: Vec<(String, Vec<u8>)>,
}

/// The entry names the reference library (and so Bitwig) reads and
/// writes. Other writers capitalise them, so reading ignores case.
const PROJECT: &str = "project.xml";
const METADATA: &str = "metadata.xml";

/// Read a DAWproject archive, rejecting unsafe paths and malformed XML.
pub fn read(path: &Path) -> Result<Document, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut document = Document::default();
    let mut project = false;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let name = entry.name().to_owned();
        if entry.is_dir() {
            continue;
        }
        if !safe_entry(&name) {
            return Err(format!("unsafe DAWproject entry {name:?}"));
        }
        let mut bytes = Vec::new();
        entry
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{name}: {e}"))?;
        if name.eq_ignore_ascii_case(PROJECT) {
            document.project_xml = bytes;
            project = true;
        } else if name.eq_ignore_ascii_case(METADATA) {
            document.metadata_xml = Some(bytes);
        } else {
            document.media.push((name, bytes));
        }
    }
    if !project {
        return Err(format!(
            "{}: not a DAWproject (it has no {PROJECT})",
            path.display()
        ));
    }
    validate_project_xml(&document.project_xml)?;
    if let Some(metadata) = &document.metadata_xml {
        validate_xml(metadata, "MetaData.xml")?;
    }
    Ok(document)
}

/// Write a DAWproject archive with deflate compression.
pub fn write(path: &Path, document: &Document) -> Result<(), String> {
    validate_project_xml(&document.project_xml)?;
    if let Some(metadata) = &document.metadata_xml {
        validate_xml(metadata, "MetaData.xml")?;
    }
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut archive = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    archive
        .start_file(PROJECT, options)
        .map_err(|e| e.to_string())?;
    archive
        .write_all(&document.project_xml)
        .map_err(|e| e.to_string())?;
    if let Some(metadata) = &document.metadata_xml {
        archive
            .start_file(METADATA, options)
            .map_err(|e| e.to_string())?;
        archive.write_all(metadata).map_err(|e| e.to_string())?;
    }
    for (name, bytes) in &document.media {
        if !safe_entry(name)
            || name.eq_ignore_ascii_case(PROJECT)
            || name.eq_ignore_ascii_case(METADATA)
        {
            return Err(format!("unsafe DAWproject entry {name:?}"));
        }
        archive
            .start_file(name, options)
            .map_err(|e| e.to_string())?;
        archive.write_all(bytes).map_err(|e| e.to_string())?;
    }
    archive.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// A relative path that stays inside the archive.
fn safe_entry(name: &str) -> bool {
    !(name.is_empty()
        || Path::new(name).is_absolute()
        || name.starts_with('/')
        || name.split('/').any(|part| part == ".." || part == ".")
        || name.contains('\\'))
}

/// What the window says after an import or export: `done`, and how many
/// items did not map and where they are listed (`listed`).
pub fn summary(
    done: &str,
    report: &crate::projects::import_report::ImportReport,
    listed: &str,
) -> String {
    match report.items.len() {
        0 => format!("{done}; everything mapped"),
        1 => format!("{done}; 1 item did not map exactly (see {listed})"),
        n => format!("{done}; {n} items did not map exactly (see {listed})"),
    }
}

impl Document {
    /// The archive entry at `path` (as a `File path` names it).
    pub fn media(&self, path: &str) -> Option<&[u8]> {
        let path = path.trim_start_matches("./");
        self.media
            .iter()
            .find(|(name, _)| name == path)
            .map(|(_, bytes)| bytes.as_slice())
    }
}

/// Validate XML structure without requiring an external XSD tool.
pub fn validate_project_xml(xml: &[u8]) -> Result<(), String> {
    validate_xml(xml, "Project.xml")?;
    let mut reader = quick_xml::Reader::from_reader(xml);
    reader.config_mut().trim_text(true);
    let mut root = None;
    let mut structure = false;
    let mut arrangement = false;
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(event))
            | Ok(quick_xml::events::Event::Empty(event)) => {
                let tag = String::from_utf8_lossy(event.name().as_ref()).to_string();
                if root.is_none() {
                    root = Some(tag.clone());
                    if tag != "Project" {
                        return Err("Project.xml: root element must be Project".into());
                    }
                }
                structure |= tag == "Structure";
                arrangement |= tag == "Arrangement";
            }
            Ok(quick_xml::events::Event::Eof) => break,
            Err(error) => return Err(format!("Project.xml: malformed XML: {error}")),
            _ => {}
        }
    }
    if !structure || !arrangement {
        return Err("Project.xml: expected Structure and Arrangement elements".into());
    }
    Ok(())
}

fn validate_xml(xml: &[u8], name: &str) -> Result<(), String> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Eof) => return Ok(()),
            Err(error) => return Err(format!("{name}: malformed XML: {error}")),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_counts_what_did_not_map_and_says_where_it_is_listed() {
        let mut report = crate::projects::import_report::ImportReport::default();
        assert_eq!(
            summary("Exported a.dawproject", &report, "x"),
            "Exported a.dawproject; everything mapped"
        );
        report.add("one");
        assert_eq!(
            summary("Imported ‘A’", &report, "the report"),
            "Imported ‘A’; 1 item did not map exactly (see the report)"
        );
        report.add("two");
        assert!(summary("Imported ‘A’", &report, "r").contains("2 items"));
    }

    #[test]
    fn structural_check_requires_dawproject_sections() {
        assert!(validate_project_xml(b"<Project><Structure/><Arrangement/></Project>").is_ok());
        assert!(validate_project_xml(b"<Project><Structure/></Project>").is_err());
        assert!(validate_project_xml(b"<Other><Structure/><Arrangement/></Other>").is_err());
        assert!(validate_project_xml(b"<Project>").is_err());
    }

    #[test]
    fn archive_round_trips_metadata_and_media() {
        let path =
            std::env::temp_dir().join(format!("dawproject-{}.dawproject", std::process::id()));
        let doc = Document {
            project_xml: b"<Project><Structure/><Arrangement/></Project>".to_vec(),
            metadata_xml: Some(b"<MetaData/>".to_vec()),
            media: vec![("audio/tone.wav".into(), vec![0, 1, 2, 3])],
        };
        write(&path, &doc).unwrap();
        assert_eq!(read(&path).unwrap(), doc);
        std::fs::remove_file(path).unwrap();
    }

    /// The reference library reads `project.xml` by that exact name.
    #[test]
    fn entries_are_written_as_the_reference_library_names_them() {
        let path = std::env::temp_dir().join(format!(
            "dawproject-names-{}.dawproject",
            std::process::id()
        ));
        let doc = Document {
            project_xml: b"<Project><Structure/><Arrangement/></Project>".to_vec(),
            metadata_xml: Some(b"<MetaData/>".to_vec()),
            media: Vec::new(),
        };
        write(&path, &doc).unwrap();
        let archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut names: Vec<&str> = archive.file_names().collect();
        names.sort_unstable();
        assert_eq!(names, ["metadata.xml", "project.xml"]);
        std::fs::remove_file(path).unwrap();
    }
}

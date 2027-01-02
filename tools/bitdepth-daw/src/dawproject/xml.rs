//! `Project.xml` (and `MetaData.xml`) as a tree of elements: names,
//! attributes, text and children, in document order. Unknown elements
//! stay in the tree for the importer to report.

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

#[derive(Debug, Clone, Default)]
pub struct Element {
    pub name: String,
    attrs: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// A finite number attribute.
    pub fn num(&self, name: &str) -> Option<f64> {
        parse_num(self.attr(name)?)
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        match self.attr(name)? {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        }
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.name == name)
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |child| child.name == name)
    }

    /// This element and everything below it, depth first.
    pub fn walk<'a>(&'a self, visit: &mut impl FnMut(&'a Element)) {
        visit(self);
        for child in &self.children {
            child.walk(visit);
        }
    }
}

/// DAWproject writes `inf` and `-inf` for unbounded values (the
/// reference library's `DoubleAdapter`); neither is a usable time or level.
fn parse_num(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parse a whole document, naming the byte offset of the first error.
pub fn parse(xml: &[u8], what: &str) -> Result<Element, String> {
    let mut reader = Reader::from_reader(xml);
    let mut buffer = Vec::new();
    let mut stack: Vec<Element> = Vec::new();
    let mut root = None;
    let open = |start: &BytesStart, reader: &Reader<&[u8]>| -> Result<Element, String> {
        let mut element = Element {
            name: String::from_utf8_lossy(start.local_name().as_ref()).into_owned(),
            ..Element::default()
        };
        for attr in start.attributes() {
            let attr = attr.map_err(|e| format!("{what}: bad attribute: {e}"))?;
            let key = String::from_utf8_lossy(attr.key.local_name().as_ref()).into_owned();
            let value = attr
                .decode_and_unescape_value(reader.decoder())
                .map_err(|e| format!("{what}: bad attribute value: {e}"))?
                .into_owned();
            element.attrs.push((key, value));
        }
        Ok(element)
    };
    loop {
        let event = reader.read_event_into(&mut buffer).map_err(|e| {
            format!(
                "{what}: malformed XML at byte {}: {e}",
                reader.buffer_position()
            )
        })?;
        let closed = match event {
            Event::Start(start) => {
                stack.push(open(&start, &reader)?);
                None
            }
            Event::Empty(empty) => Some(open(&empty, &reader)?),
            Event::End(_) => Some(
                stack
                    .pop()
                    .ok_or_else(|| format!("{what}: unexpected closing tag"))?,
            ),
            Event::Text(text) => {
                if let Some(element) = stack.last_mut() {
                    let text = text
                        .xml_content()
                        .map_err(|e| format!("{what}: bad text: {e}"))?;
                    element.text.push_str(&text);
                }
                None
            }
            Event::GeneralRef(reference) => {
                if let Some(element) = stack.last_mut() {
                    let bad = |e: &dyn std::fmt::Display| format!("{what}: bad reference: {e}");
                    match reference.resolve_char_ref().map_err(|e| bad(&e))? {
                        Some(c) => element.text.push(c),
                        None => {
                            let name = reference.decode().map_err(|e| bad(&e))?;
                            let text = quick_xml::escape::resolve_predefined_entity(&name)
                                .ok_or_else(|| bad(&format!("unknown entity &{name};")))?;
                            element.text.push_str(text);
                        }
                    }
                }
                None
            }
            Event::Eof => break,
            _ => None,
        };
        if let Some(element) = closed {
            match stack.last_mut() {
                Some(parent) => parent.children.push(element),
                None if root.is_none() => root = Some(element),
                None => return Err(format!("{what}: more than one root element")),
            }
        }
        buffer.clear();
    }
    if !stack.is_empty() {
        return Err(format!(
            "{what}: ends inside <{}>",
            stack[stack.len() - 1].name
        ));
    }
    root.ok_or_else(|| format!("{what}: no root element"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_reads_as_its_tree_with_attributes_unescaped() {
        let root = parse(
            br#"<?xml version="1.0"?><Project version="1.0"><Track name="Bass &amp; Keys"><Channel volume="inf"/></Track><Arrangement/></Project>"#,
            "Project.xml",
        )
        .unwrap();
        assert_eq!(root.name, "Project");
        assert_eq!(root.attr("version"), Some("1.0"));
        let track = root.child("Track").unwrap();
        assert_eq!(track.attr("name"), Some("Bass & Keys"));
        assert_eq!(track.child("Channel").unwrap().num("volume"), None);
        assert_eq!(root.children.len(), 2);
    }

    #[test]
    fn a_broken_document_names_where() {
        assert!(parse(b"<Project><Track></Project>", "Project.xml")
            .unwrap_err()
            .starts_with("Project.xml: malformed XML at byte"));
        assert_eq!(
            parse(b"<Project><Track>", "Project.xml").unwrap_err(),
            "Project.xml: ends inside <Track>"
        );
    }
}

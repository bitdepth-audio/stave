//! The `Info` chunk of a `.vstpreset`: Steinberg's `MetaInfo` XML, one
//! `<Attr id=… value=… type="string"/>` per attribute (attribute ids
//! from `ivstattributes.h`, `PresetAttributes`).
//!
//! The reader scans `<Attr>` elements and ignores everything else, so
//! the XML of any host reads; the writer emits Cubase's layout.

use crate::Error;

/// Real files carry a handful of attributes.
const MAX_ATTRS: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetaInfo {
    /// `Name` (some hosts write `MediaName`). Hosts fall back to the
    /// file name when it is absent.
    pub name: Option<String>,
    /// `PlugInName`.
    pub plugin_name: Option<String>,
    /// `PlugInCategory`, the VST3 subcategories (`"Fx|EQ"`).
    pub plugin_category: Option<String>,
    /// Every other attribute except `MediaType`, in file order.
    pub other: Vec<(String, String)>,
}

impl MetaInfo {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let text = std::str::from_utf8(bytes).map_err(|_| Error::BadInfo)?;
        let mut info = MetaInfo::default();
        let mut rest = text;
        let mut seen = 0;
        while let Some(at) = rest.find("<Attr") {
            rest = &rest[at + 5..];
            let end = rest.find('>').ok_or(Error::BadInfo)?;
            let (mut id, mut value) = (None, None);
            for (key, v) in attributes(&rest[..end])? {
                match key {
                    "id" => id = Some(v),
                    "value" => value = Some(v),
                    _ => {}
                }
            }
            rest = &rest[end..];
            let (Some(id), Some(value)) = (id, value) else {
                continue;
            };
            seen += 1;
            if seen > MAX_ATTRS {
                return Err(Error::TooMany(seen as u64, MAX_ATTRS));
            }
            match id.as_str() {
                "Name" | "MediaName" if info.name.is_none() => info.name = Some(value),
                "PlugInName" => info.plugin_name = Some(value),
                "PlugInCategory" => info.plugin_category = Some(value),
                "MediaType" => {}
                _ => info.other.push((id, value)),
            }
        }
        Ok(info)
    }

    pub fn to_xml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<MetaInfo>\n");
        let mut attr = |id: &str, value: &str, flags: bool| {
            out.push_str("\t<Attr id=\"");
            escape(&mut out, id);
            out.push_str("\" value=\"");
            escape(&mut out, value);
            out.push_str("\" type=\"string\"");
            if flags {
                out.push_str(" flags=\"writeProtected\"");
            }
            out.push_str("></Attr>\n");
        };
        attr("MediaType", "VstPreset", true);
        if let Some(v) = &self.plugin_category {
            attr("PlugInCategory", v, true);
        }
        if let Some(v) = &self.plugin_name {
            attr("PlugInName", v, true);
        }
        if let Some(v) = &self.name {
            attr("Name", v, false);
        }
        for (id, v) in &self.other {
            attr(id, v, false);
        }
        out.push_str("</MetaInfo>\n");
        out
    }
}

/// `key="value"` pairs of one tag body, values unescaped.
fn attributes(mut tag: &str) -> Result<Vec<(&str, String)>, Error> {
    let mut out = Vec::new();
    loop {
        tag = tag.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        let Some(eq) = tag.find('=') else {
            return Ok(out);
        };
        let key = tag[..eq].trim();
        let after = tag[eq + 1..].trim_start();
        let quote = after.chars().next().ok_or(Error::BadInfo)?;
        if quote != '"' && quote != '\'' {
            return Err(Error::BadInfo);
        }
        let close = after[1..].find(quote).ok_or(Error::BadInfo)?;
        out.push((key, unescape(&after[1..1 + close])?));
        tag = &after[close + 2..];
    }
}

fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
}

fn unescape(s: &str) -> Result<String, Error> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let semi = rest.find(';').ok_or(Error::BadInfo)?;
        let c = match &rest[..semi] {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            e => {
                let code = if let Some(hex) = e.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok()
                } else if let Some(dec) = e.strip_prefix('#') {
                    dec.parse().ok()
                } else {
                    None
                };
                code.and_then(char::from_u32).ok_or(Error::BadInfo)?
            }
        };
        out.push(c);
        rest = &rest[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An Info chunk in Cubase's layout, with a self-closing tag mixed in.
    const CUBASE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<MetaInfo>
	<Attr id="MediaType" value="VstPreset" type="string" flags="writeProtected"></Attr>
	<Attr id="PlugInCategory" value="Fx|EQ" type="string" flags="writeProtected"></Attr>
	<Attr id="PlugInName" value="Pro-Q 3" type="string" flags="writeProtected"></Attr>
	<Attr id="MusicalCharacter" value="Bright|Clean" type="string"/>
</MetaInfo>
"#;

    #[test]
    fn reads_host_xml() {
        let info = MetaInfo::parse(CUBASE.as_bytes()).unwrap();
        assert_eq!(info.name, None);
        assert_eq!(info.plugin_name.as_deref(), Some("Pro-Q 3"));
        assert_eq!(info.plugin_category.as_deref(), Some("Fx|EQ"));
        assert_eq!(
            info.other,
            [("MusicalCharacter".to_string(), "Bright|Clean".to_string())]
        );
    }

    #[test]
    fn writes_and_reads_back_escaped_values() {
        let info = MetaInfo {
            name: Some("Tom's \"<loud>\" & é".into()),
            plugin_name: Some("Tilt".into()),
            plugin_category: None,
            other: vec![("MusicalStyle".into(), "Pop".into())],
        };
        let xml = info.to_xml();
        assert!(xml.contains("Tom&apos;s &quot;&lt;loud&gt;&quot; &amp; é"));
        assert_eq!(MetaInfo::parse(xml.as_bytes()).unwrap(), info);
        assert_eq!(
            MetaInfo::parse(b"<Attr id='Name' value='&#x41;&#66;'/>")
                .unwrap()
                .name
                .as_deref(),
            Some("AB")
        );
    }

    #[test]
    fn refuses_broken_xml() {
        assert_eq!(MetaInfo::parse(b"\xff"), Err(Error::BadInfo));
        assert_eq!(MetaInfo::parse(b"<Attr id=\"Name"), Err(Error::BadInfo));
        assert_eq!(
            MetaInfo::parse(b"<Attr id=\"Name\" value=\"&bogus;\">"),
            Err(Error::BadInfo)
        );
    }
}

//! Helpers shared by the XML readers (EPUB package documents, XMP packets).
//!
//! Book files are untrusted and often sloppy, so the readers are lenient: a lone `&` is kept as
//! text and an unknown entity is dropped instead of failing the document. DTDs are never read
//! and only the five predefined entities and character references are resolved.

use std::borrow::Cow;

use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;
use quick_xml::events::attributes::Attribute;
use quick_xml::{NsReader, Reader, XmlVersion};

pub fn reader(xml: &str) -> Reader<&[u8]> {
    let mut r = Reader::from_str(xml);
    r.config_mut().allow_dangling_amp = true;
    r
}

pub fn ns_reader(xml: &str) -> NsReader<&[u8]> {
    let mut r = NsReader::from_str(xml);
    r.config_mut().allow_dangling_amp = true;
    r
}

/// The character data an event stands for: text, CDATA, or a reference (`&amp;`, `&#233;`).
/// `None` for every other event and for references that are not predefined.
pub fn char_data<'i>(ev: &Event<'i>) -> Option<Cow<'i, str>> {
    match ev {
        Event::Text(t) => Some(t.xml10_content()),
        Event::CData(t) => Some(t.xml10_content()),
        Event::GeneralRef(r) => match r.resolve_char_ref() {
            Ok(Some(c)) => Some(Cow::Owned(c.to_string())),
            Ok(None) => resolve_predefined_entity(r).map(Cow::Borrowed),
            Err(_) => None,
        },
        _ => None,
    }
}

/// An attribute's value with references resolved (`None` when it is not well-formed).
pub fn attr_value(a: &Attribute) -> Option<String> {
    a.normalized_value(XmlVersion::Implicit1_0).ok().map(Cow::into_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(xml: &str) -> String {
        let mut r = reader(xml);
        let mut out = String::new();
        loop {
            match r.read_event().unwrap() {
                Event::Eof => break,
                ev => out.extend(char_data(&ev)),
            }
        }
        out
    }

    #[test]
    fn references_and_sloppy_text() {
        assert_eq!(text("<a>Tom &amp; Jerry &#233;&#x41; <![CDATA[<b>]]></a>"), "Tom & Jerry éA <b>");
        assert_eq!(text("<a>Tom & Jerry</a>"), "Tom & Jerry", "a lone ampersand is text");
        assert_eq!(text("<a>a&nbsp;b&#0;c</a>"), "abc", "unknown entities are dropped");
    }
}

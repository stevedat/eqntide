use super::*;

#[test]
fn parses_namespace_scopes_and_retains_entity_derived_newlines() {
    let root = parse(
        br#"<w:root xmlns:w="urn:word" xmlns="urn:default" w:role="editor"><child>one&#13;&#10;two</child></w:root>"#,
    )
    .expect("test XML is valid");

    assert!(root.is("urn:word", "root"));
    assert_eq!(root.attr(Some("urn:word"), "role"), Some("editor"));
    let child = root
        .find("urn:default", "child")
        .expect("default namespace child");
    assert_eq!(child.text(), "one\r\ntwo");
}

#[test]
fn serializes_namespace_hints_and_escaped_content() {
    let mut root =
        Element::new(Some("urn:word"), Some("w"), "root").with_nsdecl(Some("w"), "urn:word");
    root.set_attr(None, None, "plain", "<&\"\n\t\r");

    let mut math = Element::new(Some("urn:math"), Some("m"), "math");
    math.children.push(Node::Text("x<y & z".into()));
    root.push(math);

    assert_eq!(
        to_string(&root),
        "<w:root xmlns:w=\"urn:word\" plain=\"&lt;&amp;&quot;&#10;&#9;&#13;\"><m:math xmlns:m=\"urn:math\">x&lt;y &amp; z</m:math></w:root>"
    );
    assert_eq!(
        to_bytes(&root),
        b"<?xml version='1.0' encoding='UTF-8' standalone='yes'?>\n<w:root xmlns:w=\"urn:word\" plain=\"&lt;&amp;&quot;&#10;&#9;&#13;\"><m:math xmlns:m=\"urn:math\">x&lt;y &amp; z</m:math></w:root>"
    );
}

#[test]
fn serializer_emits_xmlns_for_undeclared_known_prefix_and_uses_ns_only_on_collision() {
    let mut root = Element::new(None, None, "root");
    let omml = Element::new(
        Some("http://schemas.openxmlformats.org/officeDocument/2006/math"),
        Some("m"),
        "oMath",
    );
    root.push(omml);
    assert_eq!(
        to_string(&root),
        "<root><m:oMath xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\"/></root>"
    );

    let mut colliding_root =
        Element::new(Some("urn:custom"), Some("m"), "root").with_nsdecl(Some("m"), "urn:custom");
    colliding_root.push(Element::new(Some("urn:other"), Some("m"), "child"));
    assert_eq!(
        to_string(&colliding_root),
        "<m:root xmlns:m=\"urn:custom\"><ns1:child xmlns:ns1=\"urn:other\"/></m:root>"
    );
}

#[test]
fn preserves_comments_and_processing_instructions_in_elements() {
    let root =
        parse(b"<root><!--note--><?target value?><child/></root>").expect("test XML is valid");

    assert_eq!(
        root.children,
        vec![
            Node::Comment("note".into()),
            Node::Pi("target value".into()),
            Node::Element(Element::new(None, None, "child")),
        ]
    );
    assert_eq!(
        to_string(&root),
        "<root><!--note--><?target value?><child/></root>"
    );
}

#[test]
fn neutralizes_comment_and_processing_instruction_terminators_during_serialization() {
    let mut root = Element::new(None, None, "root");
    root.children
        .push(Node::Comment("break--><injected/>--".into()));
    root.children.push(Node::Comment("trailing-".into()));
    root.children.push(Node::Pi("target ?><injected/>".into()));

    let serialized = to_string(&root);
    let reparsed = parse(serialized.as_bytes()).expect("sanitized XML must remain well-formed");
    assert_eq!(reparsed.elements().count(), 0);
    assert_eq!(reparsed.children.len(), 3);
    assert!(matches!(reparsed.children[0], Node::Comment(_)));
    assert!(matches!(reparsed.children[1], Node::Comment(_)));
    assert!(matches!(reparsed.children[2], Node::Pi(_)));
    if let Node::Comment(first) = &reparsed.children[0] {
        assert!(!first.contains("--"));
        assert!(!first.ends_with('-'));
    }
    if let Node::Comment(second) = &reparsed.children[1] {
        assert!(!second.ends_with('-'));
    }
    if let Node::Pi(pi) = &reparsed.children[2] {
        assert!(!pi.contains("?>"));
    }
}

#[test]
fn interns_standard_ooxml_namespaces_and_prefixes_without_heap_alloc() {
    let doc = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"
        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
        xmlns:v="urn:schemas-microsoft-com:vml"
        xmlns:o="urn:schemas-microsoft-com:office:office"
        xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
        <mc:AlternateContent><w:r><m:oMath><m:r><m:t w:space="preserve">x</m:t></m:r></m:oMath><v:shape o:ole=""><v:imagedata r:id="rId1"/></v:shape></w:r></mc:AlternateContent>
    </w:document>"#;
    let root = parse(doc).expect("valid OOXML");
    for (prefix, uri) in &root.nsdecls {
        assert!(matches!(prefix.as_ref(), Some(Cow::Borrowed(_))));
        assert!(matches!(uri, Cow::Borrowed(_)));
    }
    for el in root.iter() {
        assert!(matches!(el.prefix.as_ref(), Some(Cow::Borrowed(_))));
        assert!(matches!(el.ns.as_ref(), Some(Cow::Borrowed(_))));
        for attr in &el.attrs {
            if attr.prefix.is_some() {
                assert!(matches!(attr.prefix.as_ref(), Some(Cow::Borrowed(_))));
                assert!(matches!(attr.ns.as_ref(), Some(Cow::Borrowed(_))));
            }
        }
    }
}

#[test]
fn serializer_bounds_constructed_trees_and_keeps_shallow_siblings() {
    let mut branch = Element::new(None, None, "beyond");
    for _ in 1..MAX_DEPTH {
        let mut parent = Element::new(None, None, "level");
        parent.push(branch);
        branch = parent;
    }
    let mut root = Element::new(None, None, "root");
    root.push(branch);
    root.push(Element::new(None, None, "sibling"));
    for bytes in [to_string(&root).into_bytes(), to_bytes(&root)] {
        parse(&bytes).expect("bounded XML round trips");
        let output = String::from_utf8(bytes).unwrap();
        assert_eq!(output.matches("<level").count(), MAX_DEPTH - 1);
        assert!(!output.contains("beyond"));
        assert!(output.ends_with("<sibling/></root>"));
    }
}

#[test]
fn serializer_strips_illegal_xml_1_0_control_characters() {
    let mut root = Element::new(None, None, "root");
    root.set_attr(None, None, "attr", "a\u{0000}b\u{000B}c\t\n\rd\u{FFFE}");
    root.children.push(Node::Text(
        "x\u{0001}\u{0008}\u{000C}\u{001F}y\t\nz\u{FFFF}".into(),
    ));
    root.children
        .push(Node::Comment("c\u{0000}\u{0007}d".into()));
    root.children.push(Node::Pi("pi p\u{000B}q".into()));

    let xml_str = to_string(&root);
    let parsed = parse(xml_str.as_bytes()).expect("serialized XML must be well-formed XML 1.0");
    assert_eq!(parsed.attr(None, "attr"), Some("abc\t\n\rd"));
    assert_eq!(parsed.text(), "xy\t\nz");
    assert!(!xml_str.contains('\u{0000}'));
    assert!(!xml_str.contains('\u{000B}'));
    assert!(!xml_str.contains('\u{FFFE}'));
}

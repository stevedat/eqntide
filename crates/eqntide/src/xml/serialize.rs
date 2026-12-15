//! Serialize conversion stages.

use super::parse::lookup_in_scope;
use super::*;

/// Serialise `root` without an XML declaration.
pub fn to_string(root: &Element) -> String {
    let mut serializer = XmlSerializer::new();
    serializer.write_element(root, 1);
    serializer.into_string()
}

/// Serialise `root` as a standalone UTF-8 document, with an XML declaration
/// (`<?xml version='1.0' encoding='UTF-8' standalone='yes'?>`), exactly like
/// `lxml.etree.tostring(root, xml_declaration=True, encoding="UTF-8",
/// standalone=True)`.
pub fn to_bytes(root: &Element) -> Vec<u8> {
    let mut serializer = XmlSerializer::new();
    serializer
        .out
        .push_str("<?xml version='1.0' encoding='UTF-8' standalone='yes'?>\n");
    serializer.write_element(root, 1);
    serializer.into_string().into_bytes()
}

/// Find (or create, by pushing a declaration) the prefix to use for `uri`.
///
/// `hint` is the prefix the element/attribute would like to have. Returns the
/// prefix to write (`None` = default namespace).
struct XmlSerializer {
    scope: Vec<NsDecl>,
    prefix_counter: usize,
    out: String,
}

impl XmlSerializer {
    fn new() -> Self {
        Self {
            scope: Vec::new(),
            prefix_counter: 0,
            out: String::new(),
        }
    }

    fn into_string(self) -> String {
        self.out
    }

    fn pick_prefix(
        &mut self,
        decls: &mut Vec<NsDecl>,
        hint: Option<&str>,
        uri: &str,
        is_attr: bool,
    ) -> Option<Cow<'static, str>> {
        // 1. The hinted prefix already means `uri` here.
        match hint {
            Some(hint) if lookup_in_scope(&self.scope, Some(hint)).as_deref() == Some(uri) => {
                return Some(intern_prefix(hint));
            }
            None if !is_attr && lookup_in_scope(&self.scope, None).as_deref() == Some(uri) => {
                return None
            }
            _ => {}
        }
        // 2. Some other (visible) prefix already means `uri`.
        let candidate = self
            .scope
            .iter()
            .rev()
            .filter(|(prefix, u)| prefix.is_some() && u == uri)
            .map(|(prefix, _)| prefix.clone())
            .find(|prefix| lookup_in_scope(&self.scope, prefix.as_deref()).as_deref() == Some(uri));
        if let Some(Some(prefix)) = candidate {
            return Some(prefix);
        }
        // 3. Declare it here.
        let (prefix, decl): (Option<Cow<'static, str>>, NsDecl) = match hint {
            Some(hint) if lookup_in_scope(&self.scope, Some(hint)).is_none() => {
                let hp = intern_prefix(hint);
                (Some(hp.clone()), (Some(hp), intern_ns(uri)))
            }
            None if !is_attr => (None, (None, intern_ns(uri))),
            _ => {
                let mut prefix;
                loop {
                    self.prefix_counter += 1;
                    prefix = format!("ns{}", self.prefix_counter);
                    if lookup_in_scope(&self.scope, Some(&prefix)).is_none() {
                        break;
                    }
                }
                let cp: Cow<'static, str> = Cow::Owned(prefix);
                (Some(cp.clone()), (Some(cp), intern_ns(uri)))
            }
        };
        self.scope.push(decl.clone());
        decls.push(decl);
        prefix
    }

    fn qualified_name(&mut self, elem: &Element, decls: &mut Vec<NsDecl>) -> String {
        // Element name.
        let eprefix = match elem.ns.as_deref() {
            Some(uri) => self.pick_prefix(decls, elem.prefix.as_deref(), uri, false),
            None => {
                // No namespace: make sure no default namespace leaks in.
                if lookup_in_scope(&self.scope, None).is_some() {
                    let declaration: NsDecl = (None, Cow::Borrowed(""));
                    self.scope.push(declaration.clone());
                    decls.push(declaration);
                }
                None
            }
        };

        match eprefix {
            Some(prefix) => format!("{prefix}:{}", elem.local),
            None => elem.local.clone(),
        }
    }

    fn attribute_names(&mut self, elem: &Element, decls: &mut Vec<NsDecl>) -> Vec<String> {
        let mut attr_names: Vec<String> = Vec::with_capacity(elem.attrs.len());
        for attr in &elem.attrs {
            let name = match attr.ns.as_deref() {
                Some(uri) => {
                    match self.pick_prefix(decls, attr.prefix.as_deref(), uri, true) {
                        Some(prefix) => format!("{prefix}:{}", attr.local),
                        None => attr.local.clone(), // unreachable for attributes, kept defensive
                    }
                }
                None => attr.local.clone(),
            };
            attr_names.push(name);
        }

        attr_names
    }

    fn write_declarations(&mut self, decls: &[NsDecl]) {
        for (prefix, uri) in decls {
            match prefix {
                Some(prefix) => write!(self.out, " xmlns:{prefix}=\"").unwrap(),
                None => self.out.push_str(" xmlns=\""),
            }
            escape_attr(uri, &mut self.out);
            self.out.push('"');
        }
    }

    fn write_attributes(&mut self, attrs: &[Attr], names: &[String]) {
        for (attr, name) in attrs.iter().zip(names) {
            write!(self.out, " {name}=\"").unwrap();
            escape_attr(&attr.value, &mut self.out);
            self.out.push('"');
        }
    }

    fn write_children(&mut self, children: &[Node], depth: usize) {
        for node in children {
            match node {
                Node::Element(child) => self.write_element(child, depth + 1),
                Node::Text(text) => escape_text(text, &mut self.out),
                Node::Comment(comment) => {
                    self.out.push_str("<!--");
                    write_sanitized_comment(comment, &mut self.out);
                    self.out.push_str("-->");
                }
                Node::Pi(pi) => {
                    self.out.push_str("<?");
                    write_sanitized_pi(pi, &mut self.out);
                    self.out.push_str("?>");
                }
            }
        }
    }

    fn write_element(&mut self, elem: &Element, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let mark = self.scope.len();
        let mut decls = elem.nsdecls.clone();
        self.scope.extend(elem.nsdecls.iter().cloned());
        let qname = self.qualified_name(elem, &mut decls);
        let attr_names = self.attribute_names(elem, &mut decls);

        self.out.push('<');
        self.out.push_str(&qname);
        self.write_declarations(&decls);
        self.write_attributes(&elem.attrs, &attr_names);

        if elem.children.is_empty() {
            self.out.push_str("/>");
        } else {
            self.out.push('>');
            self.write_children(&elem.children, depth);
            self.out.push_str("</");
            self.out.push_str(&qname);
            self.out.push('>');
        }
        self.scope.truncate(mark);
    }
}

/// Return whether `ch` is a valid XML 1.0 `Char` (section 2.2).
fn is_valid_xml_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000D}'
            | '\u{0020}'..='\u{D7FF}'
            | '\u{E000}'..='\u{FFFD}'
            | '\u{10000}'..='\u{10FFFF}'
    )
}

fn escape_text(source: &str, out: &mut String) {
    for ch in source.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            ch => out.push(ch),
        }
    }
}

fn escape_attr(source: &str, out: &mut String) {
    for ch in source.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            ch => out.push(ch),
        }
    }
}

fn write_sanitized_comment(comment: &str, out: &mut String) {
    let mut prev_dash = false;
    for ch in comment.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        if ch == '-' && prev_dash {
            out.push(' ');
        }
        out.push(ch);
        prev_dash = ch == '-';
    }
    if prev_dash {
        out.push(' ');
    }
}

fn write_sanitized_pi(pi: &str, out: &mut String) {
    let mut prev_question = false;
    for ch in pi.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        if ch == '>' && prev_question {
            out.push(' ');
        }
        out.push(ch);
        prev_question = ch == '?';
    }
}

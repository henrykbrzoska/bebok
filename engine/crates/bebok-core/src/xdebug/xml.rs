//! Minimal XML reader for DBGp packets.
//!
//! Xdebug answers every command with a small, well-formed XML document
//! (`<response>`, `<init>`, `<stream>`, `<notify>`). This parser covers what
//! those documents use - elements, attributes, text, CDATA, comments,
//! processing instructions and the predefined / numeric entities - and
//! nothing else (no DTDs, no namespaces resolution: names keep their prefix,
//! lookups compare the local part).

/// One parsed element.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
    /// Concatenated text + CDATA content (entities already decoded).
    pub text: String,
}

/// Local part of a possibly prefixed name (`xdebug:message` -> `message`).
pub fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

impl Element {
    /// Local element name (prefix stripped).
    pub fn local(&self) -> &str {
        local_name(&self.name)
    }

    /// Attribute by exact name, falling back to the local part.
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .or_else(|| self.attrs.iter().find(|(k, _)| local_name(k) == key))
            .map(|(_, v)| v.as_str())
    }

    /// First child with the given local name.
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.local() == name)
    }

    /// All children with the given local name.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.local() == name)
    }
}

/// Parse one XML document into its root element.
pub fn parse(input: &str) -> Result<Element, String> {
    let mut p = Parser { s: input, i: 0 };
    p.skip_misc();
    let root = p.element()?;
    Ok(root)
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }

    fn skip_ws(&mut self) {
        let r = self.rest();
        let trimmed = r.trim_start();
        self.i += r.len() - trimmed.len();
    }

    /// Skip whitespace, `<?...?>`, comments and `<!DOCTYPE ...>` before the root.
    fn skip_misc(&mut self) {
        loop {
            self.skip_ws();
            let r = self.rest();
            let skip = if r.starts_with("<?") {
                r.find("?>").map(|e| e + 2)
            } else if r.starts_with("<!--") {
                r.find("-->").map(|e| e + 3)
            } else if r.starts_with("<!") {
                r.find('>').map(|e| e + 1)
            } else {
                return;
            };
            match skip {
                Some(n) => self.i += n,
                None => {
                    self.i = self.s.len();
                    return;
                }
            }
        }
    }

    fn name(&mut self) -> &'a str {
        let r = self.rest();
        let end = r
            .find(|c: char| c.is_whitespace() || matches!(c, '>' | '/' | '='))
            .unwrap_or(r.len());
        self.i += end;
        &r[..end]
    }

    fn element(&mut self) -> Result<Element, String> {
        if !self.rest().starts_with('<') {
            return Err("expected '<'".into());
        }
        self.i += 1;
        let name = self.name();
        if name.is_empty() {
            return Err("empty element name".into());
        }
        let mut el = Element {
            name: name.to_string(),
            ..Element::default()
        };
        // Attributes.
        loop {
            self.skip_ws();
            let r = self.rest();
            if r.starts_with("/>") {
                self.i += 2;
                return Ok(el);
            }
            if r.starts_with('>') {
                self.i += 1;
                break;
            }
            if r.is_empty() {
                return Err(format!("unexpected end of input in <{}>", el.name));
            }
            let key = self.name();
            if key.is_empty() {
                return Err(format!("malformed attribute in <{}>", el.name));
            }
            self.skip_ws();
            if !self.rest().starts_with('=') {
                el.attrs.push((key.to_string(), String::new()));
                continue;
            }
            self.i += 1;
            self.skip_ws();
            let quote = self
                .rest()
                .chars()
                .next()
                .ok_or_else(|| "unexpected end of input".to_string())?;
            if quote != '"' && quote != '\'' {
                return Err(format!("unquoted attribute {key}"));
            }
            self.i += 1;
            let r = self.rest();
            let end = r
                .find(quote)
                .ok_or_else(|| format!("unterminated attribute {key}"))?;
            el.attrs.push((key.to_string(), unescape(&r[..end])));
            self.i += end + 1;
        }
        // Content.
        loop {
            let r = self.rest();
            if r.is_empty() {
                return Err(format!("unexpected end of input inside <{}>", el.name));
            }
            if r.starts_with("</") {
                let end = r
                    .find('>')
                    .ok_or_else(|| "unterminated closing tag".to_string())?;
                self.i += end + 1;
                return Ok(el);
            }
            if let Some(cdata) = r.strip_prefix("<![CDATA[") {
                let end = cdata
                    .find("]]>")
                    .ok_or_else(|| "unterminated CDATA".to_string())?;
                el.text.push_str(&cdata[..end]);
                self.i += 9 + end + 3;
                continue;
            }
            if r.starts_with("<!--") {
                let end = r
                    .find("-->")
                    .ok_or_else(|| "unterminated comment".to_string())?;
                self.i += end + 3;
                continue;
            }
            if r.starts_with("<?") {
                let end = r.find("?>").ok_or_else(|| "unterminated PI".to_string())?;
                self.i += end + 2;
                continue;
            }
            if r.starts_with('<') {
                let child = self.element()?;
                el.children.push(child);
                continue;
            }
            let end = r.find('<').unwrap_or(r.len());
            el.text.push_str(&unescape(&r[..end]));
            self.i += end;
        }
    }
}

/// Decode the predefined and numeric character entities.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let Some(semi) = after.find(';').filter(|&n| n <= 10) else {
            out.push('&');
            rest = after;
            continue;
        };
        let entity = &after[..semi];
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
                if let Some(hex) = entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else if let Some(dec) = entity.strip_prefix('#') {
                    dec.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    None
                }
            }
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_init_packet() {
        let xml = r#"<?xml version="1.0" encoding="iso-8859-1"?>
<init xmlns="urn:debugger_protocol_v1" xmlns:xdebug="https://xdebug.org/dbgp/xdebug" fileuri="file:///var/www/html/index.php" language="PHP" xdebug:language_version="8.3.0" protocol_version="1.0" appid="12" idekey="PHPSTORM"><engine version="3.3.1"><![CDATA[Xdebug]]></engine><author><![CDATA[Derick Rethans]]></author></init>"#;
        let el = parse(xml).unwrap();
        assert_eq!(el.local(), "init");
        assert_eq!(el.attr("fileuri"), Some("file:///var/www/html/index.php"));
        assert_eq!(el.attr("language_version"), Some("8.3.0"));
        assert_eq!(el.child("engine").unwrap().text, "Xdebug");
    }

    #[test]
    fn parses_nested_properties_and_entities() {
        let xml = r#"<response command="context_get" transaction_id="5"><property name="$a" fullname="$a" type="string" size="3" encoding="base64"><![CDATA[YSZi]]></property><property name="$o" type="object" classname="Foo&amp;Bar" children="1" numchildren="1"><property name="x" type="int"><![CDATA[1]]></property></property><xdebug:message filename="file:///x.php" lineno="3"/></response>"#;
        let el = parse(xml).unwrap();
        let props: Vec<_> = el.children_named("property").collect();
        assert_eq!(props.len(), 2);
        assert_eq!(props[1].attr("classname"), Some("Foo&Bar"));
        assert_eq!(props[1].children[0].text, "1");
        assert_eq!(el.child("message").unwrap().attr("lineno"), Some("3"));
    }

    #[test]
    fn unescape_handles_numeric_and_stray_ampersands() {
        assert_eq!(unescape("a &#65;&#x42; & b &zz;"), "a AB & b &zz;");
    }

    #[test]
    fn rejects_truncated_input() {
        assert!(parse("<response><property>").is_err());
    }
}

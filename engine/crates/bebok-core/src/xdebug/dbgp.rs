//! DBGp wire format (https://xdebug.org/docs/dbgp).
//!
//! Engine -> IDE: `<length>\0<xml>\0`. IDE -> engine:
//! `command -i <transaction id> [args] [-- base64(data)]\0`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde::Serialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt};

use super::xml::{self, Element};

/// Upper bound for one packet (a huge `max_data` string still fits).
const MAX_PACKET: usize = 64 * 1024 * 1024;

/// Read one packet; `Ok(None)` on a clean EOF.
pub async fn read_packet<R: AsyncBufRead + Unpin>(r: &mut R) -> std::io::Result<Option<Element>> {
    let mut len_buf = Vec::new();
    let n = r.read_until(0, &mut len_buf).await?;
    if n == 0 {
        return Ok(None);
    }
    if len_buf.last() == Some(&0) {
        len_buf.pop();
    } else {
        return Ok(None); // EOF in the middle of the length
    }
    let len: usize = std::str::from_utf8(&len_buf)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .filter(|&l| l <= MAX_PACKET)
        .ok_or_else(|| std::io::Error::other("invalid DBGp packet length"))?;
    let mut body = vec![0u8; len + 1];
    r.read_exact(&mut body).await?;
    body.pop(); // trailing NUL
    // Xdebug declares iso-8859-1 but sends UTF-8 in practice (values are base64).
    let text = String::from_utf8_lossy(&body);
    xml::parse(&text)
        .map(Some)
        .map_err(|e| std::io::Error::other(format!("invalid DBGp XML: {e}")))
}

/// Quote an argument value for the command line (`"a \"b\""`).
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Build one command line (with trailing NUL).
pub fn encode_command(cmd: &str, tid: u32, args: &str, data: Option<&str>) -> Vec<u8> {
    let mut line = format!("{cmd} -i {tid}");
    if !args.is_empty() {
        line.push(' ');
        line.push_str(args);
    }
    if let Some(d) = data {
        line.push_str(" -- ");
        line.push_str(&B64.encode(d.as_bytes()));
    }
    let mut bytes = line.into_bytes();
    bytes.push(0);
    bytes
}

/// Decode element text honouring `encoding="base64"`.
pub fn decode_text(el: &Element) -> String {
    if el.attr("encoding") == Some("base64") {
        let cleaned: String = el.text.chars().filter(|c| !c.is_whitespace()).collect();
        match B64.decode(cleaned.as_bytes()) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => el.text.clone(),
        }
    } else {
        el.text.clone()
    }
}

/// `<error code="..."><message>...</message></error>` -> text.
pub fn error_of(el: &Element) -> Option<String> {
    let err = el.child("error")?;
    let code = err.attr("code").unwrap_or("?");
    let msg = err.child("message").map(decode_text).unwrap_or_default();
    Some(if msg.is_empty() {
        format!("DBGp error {code}")
    } else {
        format!("DBGp error {code}: {msg}")
    })
}

/// One variable (`<property>`), recursively.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Property {
    pub name: String,
    pub fullname: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facet: Option<String>,
    /// Scalar value (absent for arrays/objects).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Full byte size of a string (value may be truncated to `max_data`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    pub has_children: bool,
    pub numchildren: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pagesize: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Property>,
}

fn attr_or_child(el: &Element, key: &str) -> Option<String> {
    el.attr(key)
        .map(str::to_string)
        .or_else(|| el.child(key).map(decode_text))
}

/// Parse a `<property>` element (attribute or `extended_properties` form).
pub fn parse_property(el: &Element) -> Property {
    let children: Vec<Property> = el.children_named("property").map(parse_property).collect();
    let kind = el.attr("type").unwrap_or("").to_string();
    let has_children = el.attr("children") == Some("1") || !children.is_empty();
    let value = if matches!(kind.as_str(), "array" | "object") || has_children {
        None
    } else if let Some(v) = el.child("value") {
        Some(decode_text(v))
    } else if kind == "uninitialized" {
        None
    } else {
        Some(decode_text(el))
    };
    let num = |k: &str| el.attr(k).and_then(|v| v.parse::<u64>().ok());
    Property {
        name: attr_or_child(el, "name").unwrap_or_default(),
        fullname: attr_or_child(el, "fullname").unwrap_or_default(),
        kind,
        classname: attr_or_child(el, "classname"),
        facet: el
            .attr("facet")
            .map(str::to_string)
            .filter(|s| !s.is_empty()),
        value,
        size: num("size"),
        has_children,
        numchildren: num("numchildren").unwrap_or(children.len() as u64) as u32,
        page: num("page").map(|v| v as u32),
        pagesize: num("pagesize").map(|v| v as u32),
        children,
    }
}

/// Render a property tree as compact text for the agent tools.
pub fn render_property(p: &Property, indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent);
    let ty = match &p.classname {
        Some(c) => format!("{} {c}", p.kind),
        None => p.kind.clone(),
    };
    let name = if p.name.is_empty() {
        &p.fullname
    } else {
        &p.name
    };
    match &p.value {
        Some(v) => {
            let shown = if p.kind == "string" {
                format!("{v:?}")
            } else {
                v.clone()
            };
            let trunc = match p.size {
                Some(s) if (s as usize) > v.len() => format!(" (truncated, {s} bytes)"),
                _ => String::new(),
            };
            out.push_str(&format!("{pad}{name} ({ty}) = {shown}{trunc}\n"));
        }
        None => {
            out.push_str(&format!("{pad}{name} ({ty}[{}])\n", p.numchildren));
        }
    }
    for c in &p.children {
        render_property(c, indent + 1, out);
    }
    if p.has_children && p.children.is_empty() && p.numchildren > 0 {
        out.push_str(&format!(
            "{pad}  … (expand with fullname {:?})\n",
            p.fullname
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_length_prefixed_packets() {
        let xml =
            r#"<response command="status" transaction_id="1" status="starting" reason="ok"/>"#;
        let mut wire = format!("{}\0{}\0", xml.len(), xml).into_bytes();
        wire.extend_from_slice(format!("{}\0{}\0", xml.len(), xml).as_bytes());
        let mut r = tokio::io::BufReader::new(&wire[..]);
        let a = read_packet(&mut r).await.unwrap().unwrap();
        assert_eq!(a.attr("status"), Some("starting"));
        assert!(read_packet(&mut r).await.unwrap().is_some());
        assert!(read_packet(&mut r).await.unwrap().is_none());
    }

    #[test]
    fn encodes_commands_with_data() {
        let c = encode_command("eval", 7, "", Some("1+1"));
        assert_eq!(c, b"eval -i 7 -- MSsx\0".to_vec());
        let c = encode_command(
            "property_get",
            2,
            &format!("-n {}", quote(r#"$a["k"]"#)),
            None,
        );
        assert_eq!(c, b"property_get -i 2 -n \"$a[\\\"k\\\"]\"\0".to_vec());
    }

    #[test]
    fn parses_properties() {
        let el = xml::parse(r#"<response><property name="$s" fullname="$s" type="string" size="5" encoding="base64"><![CDATA[aGVsbG8=]]></property><property name="$arr" fullname="$arr" type="array" children="1" numchildren="2" page="0" pagesize="100"><property name="0" fullname="$arr[0]" type="int"><![CDATA[1]]></property></property><property name="$u" type="uninitialized"></property></response>"#).unwrap();
        let props: Vec<Property> = el.children_named("property").map(parse_property).collect();
        assert_eq!(props[0].value.as_deref(), Some("hello"));
        assert_eq!(props[1].value, None);
        assert_eq!(props[1].numchildren, 2);
        assert_eq!(props[1].children[0].value.as_deref(), Some("1"));
        assert_eq!(props[2].value, None);
        let mut s = String::new();
        render_property(&props[1], 0, &mut s);
        assert!(s.contains("$arr (array[2])"));
        assert!(s.contains("  0 (int) = 1"));
    }

    #[test]
    fn extracts_errors() {
        let el = xml::parse(r#"<response><error code="206"><message><![CDATA[eval failed]]></message></error></response>"#).unwrap();
        assert_eq!(
            error_of(&el).as_deref(),
            Some("DBGp error 206: eval failed")
        );
    }
}

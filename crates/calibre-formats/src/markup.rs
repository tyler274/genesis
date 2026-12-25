//! Tolerant pure-Rust HTML/XHTML/XML DOM parser, entity decoder, and canonical
//! block extractor mirroring `calibre-voicebox/integrations/calibre/document.py`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::ir::{Block, BlockKind, Chapter, CoverageStatus, SourceItem};

const MAX_INLINE: usize = 512;
const MAX_HTML_DEPTH: usize = 128;

static SCENE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[*#•⁂❦]\s*){3,}$|^[⁂❦]$").expect("scene regex"));

static TEX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\\\(|\\\[|\$\$|\$)").expect("tex regex"));

static OPERATOR_CLASS: &str =
    r"[=<>≤≥≠≈±∓∑∫√∞∇∂∏∝∈∉≡⊗∮∧∨∀∃∣∥∠∼≃≅≪≫⊂⊃⊆⊇∪∩⇒⇔→↔×÷−∗⋅^⁰¹²³⁴-⁹₀-₉]";

static NOTATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    let var = r"[a-zA-Zα-ωΑ-Ω]";
    let atom = format!(
        r"(?:\b(?:{var}{{1,2}})\b|\b\d+(?:\.\d+)?)"
    );
    let pat = format!(
        r"https?://\S+|(?:{atom}\s*)?{OPERATOR_CLASS}+(?:\s*{atom})?|{atom}\s*\+\s*{atom}|\b{var}(?:\s+[-/]\s+|_)(?:{var}|\d+)\b"
    );
    Regex::new(&pat).expect("notation regex")
});

static ATOM_END_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:\b[a-zA-Zα-ωΑ-Ω]{1,2}|\b\d+(?:\.\d+)?)$").expect("atom end regex")
});

static MARKER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"{OPERATOR_CLASS}|[\\$+_/-]")).expect("marker regex")
});

static PRICE_REJECT_WORDS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Za-z]{3,}\s+[A-Za-z]{3,}\b").expect("price words regex"));

static PRICE_REJECT_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[,;:–—]|\s+[A-Za-z]{2,}\b|[-/]$").expect("price num regex"));

static STOP_ATOMS: &[&str] = &[
    "is", "in", "of", "an", "to", "as", "at", "on", "by", "or", "it", "if", "we", "be",
];

/// Lightweight DOM element node parsed from HTML/XHTML/XML without panicking on malformed input.
#[derive(Debug, Clone)]
pub enum DomNode {
    Element(Element),
    Text(String),
}

/// Element node in [`DomNode`].
#[derive(Debug, Clone)]
pub struct Element {
    pub raw_tag: String,
    pub local_name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<DomNode>,
    pub line: usize,
    /// Original raw XML substring when captured for `<math>` elements.
    pub raw_xml: String,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn attr_local(&self, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| {
                let ln = k.rsplit(':').next().unwrap_or(k);
                ln.eq_ignore_ascii_case(local)
            })
            .map(|(_, v)| v.as_str())
    }

    pub fn has_attr(&self, name: &str) -> bool {
        self.attrs.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
    }

    pub fn attr_exact(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn epub_type(&self) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| {
                k.eq_ignore_ascii_case("epub:type")
                    || k.eq_ignore_ascii_case("{http://www.idpf.org/2007/ops}type")
            })
            .map(|(_, v)| v.as_str())
    }

    pub fn lang(&self) -> Option<&str> {
        self.attr_exact("xml:lang")
            .or_else(|| self.attr("lang"))
            .filter(|s| !s.is_empty())
    }

    pub fn iter_text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out, 0);
        out
    }

    fn collect_text(&self, out: &mut String, depth: usize) {
        if depth > MAX_HTML_DEPTH {
            return;
        }
        for child in &self.children {
            match child {
                DomNode::Text(t) => out.push_str(t),
                DomNode::Element(el) => el.collect_text(out, depth + 1),
            }
        }
    }

    pub fn child_elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            DomNode::Element(e) => Some(e),
            DomNode::Text(_) => None,
        })
    }

    pub fn find_all<'a>(&'a self, local: &str, out: &mut Vec<&'a Element>) {
        self.find_all_inner(local, out, 0);
    }

    fn find_all_inner<'a>(&'a self, local: &str, out: &mut Vec<&'a Element>, depth: usize) {
        if depth > MAX_HTML_DEPTH {
            return;
        }
        if self.local_name.eq_ignore_ascii_case(local) {
            out.push(self);
        }
        for child in self.child_elements() {
            child.find_all_inner(local, out, depth + 1);
        }
    }

    pub fn find_first<'a>(&'a self, local: &str) -> Option<&'a Element> {
        self.find_first_inner(local, 0)
    }

    fn find_first_inner<'a>(&'a self, local: &str, depth: usize) -> Option<&'a Element> {
        if depth > MAX_HTML_DEPTH {
            return None;
        }
        if self.local_name.eq_ignore_ascii_case(local) {
            return Some(self);
        }
        for child in self.child_elements() {
            if let Some(found) = child.find_first_inner(local, depth + 1) {
                return Some(found);
            }
        }
        None
    }

    pub fn has_descendant_matching(&self, pred: &dyn Fn(&Element) -> bool) -> bool {
        self.has_descendant_matching_inner(pred, 0)
    }

    fn has_descendant_matching_inner(&self, pred: &dyn Fn(&Element) -> bool, depth: usize) -> bool {
        if depth > MAX_HTML_DEPTH {
            return false;
        }
        for child in self.child_elements() {
            if pred(child) || child.has_descendant_matching_inner(pred, depth + 1) {
                return true;
            }
        }
        false
    }

    pub fn serialize_xml(&self) -> String {
        if !self.raw_xml.is_empty() {
            return self.raw_xml.clone();
        }
        let mut out = String::new();
        self.write_xml(&mut out, 0);
        out
    }

    fn write_xml(&self, out: &mut String, depth: usize) {
        if depth > MAX_HTML_DEPTH {
            return;
        }
        out.push('<');
        out.push_str(&self.raw_tag);
        for (k, v) in &self.attrs {
            out.push(' ');
            out.push_str(k);
            out.push_str("=\"");
            out.push_str(&escape_xml(v));
            out.push('"');
        }
        if self.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        for child in &self.children {
            match child {
                DomNode::Text(t) => out.push_str(&escape_xml(t)),
                DomNode::Element(el) => el.write_xml(out, depth + 1),
            }
        }
        out.push_str("</");
        out.push_str(&self.raw_tag);
        out.push('>');
    }
}

pub fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Decodes XML and common HTML5 named/numeric character references.
pub fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi > 0 && semi <= 32 {
                let entity = &after[..semi];
                if let Some(decoded) = resolve_entity(entity) {
                    out.push_str(decoded);
                    rest = &after[semi + 1..];
                    continue;
                } else if let Some(ch) = resolve_numeric_entity(entity) {
                    out.push(ch);
                    rest = &after[semi + 1..];
                    continue;
                }
            }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn resolve_numeric_entity(entity: &str) -> Option<char> {
    let digits = entity.strip_prefix('#')?;
    let val = if let Some(hex) = digits.strip_prefix(['x', 'X']) {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        digits.parse::<u32>().ok()?
    };
    char::from_u32(val)
}

fn resolve_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00A0}",
        "ensp" => "\u{2002}",
        "emsp" => "\u{2003}",
        "thinsp" => "\u{2009}",
        "ndash" => "–",
        "mdash" => "—",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "hellip" => "…",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "deg" => "°",
        "plusmn" => "±",
        "times" => "×",
        "divide" => "÷",
        "minus" => "−",
        "le" => "≤",
        "ge" => "≥",
        "ne" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "infin" => "∞",
        "part" => "∂",
        "nabla" => "∇",
        "int" => "∫",
        "sum" => "∑",
        "prod" => "∏",
        "radic" => "√",
        "rarr" => "→",
        "larr" => "←",
        "harr" => "↔",
        "rArr" => "⇒",
        "hArr" => "⇔",
        "middot" => "·",
        "sdot" => "⋅",
        "bull" => "•",
        "prime" => "′",
        "Prime" => "″",
        "lang" => "⟨",
        "rang" => "⟩",
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "omicron" => "ο",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Alpha" => "Α",
        "Beta" => "Β",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Epsilon" => "Ε",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Mu" => "Μ",
        "Nu" => "Ν",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Rho" => "Ρ",
        "Sigma" => "Σ",
        "Tau" => "Τ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "sup1" => "¹",
        "sup2" => "²",
        "sup3" => "³",
        "frac12" => "½",
        "frac14" => "¼",
        "frac34" => "¾",
        "sect" => "§",
        "para" => "¶",
        "dagger" => "†",
        "Dagger" => "‡",
        _ => return None,
    })
}

fn is_void_html_tag(local: &str) -> bool {
    matches!(
        local,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn local_name_of(raw: &str) -> String {
    raw.rsplit(':').next().unwrap_or(raw).to_ascii_lowercase()
}

/// Parses HTML/XHTML/XML into a synthetic root [`Element`] with zero panics on malformed inputs.
pub fn parse_markup(input: &str) -> Element {
    let input = input.replace('\0', "");
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut line = 1usize;

    let root = Element {
        raw_tag: "#document".to_string(),
        local_name: "#document".to_string(),
        attrs: Vec::new(),
        children: Vec::new(),
        line: 1,
        raw_xml: String::new(),
    };
    let mut stack: Vec<(Element, usize)> = vec![(root, 0)];
    let mut math_depth: usize = 0;

    while pos < len {
        if bytes[pos] != b'<' {
            let start = pos;
            while pos < len && bytes[pos] != b'<' {
                if bytes[pos] == b'\n' {
                    line += 1;
                }
                pos += 1;
            }
            let text = decode_entities(&input[start..pos]);
            if !text.is_empty()
                && let Some((top, _)) = stack.last_mut() {
                    top.children.push(DomNode::Text(text));
                }
            continue;
        }

        // Comment: <!-- ... -->
        if input[pos..].starts_with("<!--") {
            let end = input[pos + 4..]
                .find("-->")
                .map_or(len, |r| pos + 4 + r + 3);
            line += input[pos..end].bytes().filter(|&b| b == b'\n').count();
            pos = end;
            continue;
        }
        // CDATA: <![CDATA[ ... ]]>
        if input[pos..].starts_with("<![CDATA[") {
            let cstart = pos + 9;
            let (cend, next_pos) = match input[cstart..].find("]]>") {
                Some(r) => (cstart + r, cstart + r + 3),
                None => (len, len),
            };
            let text = input[cstart..cend].to_string();
            line += input[pos..next_pos].bytes().filter(|&b| b == b'\n').count();
            if let Some((top, _)) = stack.last_mut() {
                top.children.push(DomNode::Text(text));
            }
            pos = next_pos;
            continue;
        }
        // Processing instruction <?...?> or declaration <!DOCTYPE ...>
        if input[pos..].starts_with("<?") {
            let end = input[pos + 2..].find("?>").map_or(len, |r| pos + 2 + r + 2);
            line += input[pos..end].bytes().filter(|&b| b == b'\n').count();
            pos = end;
            continue;
        }
        if input[pos..].starts_with("<!") {
            let end = input[pos + 2..].find('>').map_or(len, |r| pos + 2 + r + 1);
            line += input[pos..end].bytes().filter(|&b| b == b'\n').count();
            pos = end;
            continue;
        }

        let tag_start = pos;
        let tag_line = line;

        // Closing tag: </name>
        if pos + 1 < len && bytes[pos + 1] == b'/' {
            pos += 2;
            let name_start = pos;
            while pos < len && bytes[pos] != b'>' && !bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            let close_local = local_name_of(&input[name_start..pos]);
            while pos < len && bytes[pos] != b'>' {
                if bytes[pos] == b'\n' {
                    line += 1;
                }
                pos += 1;
            }
            if pos < len {
                pos += 1;
            }
            if let Some(idx) = stack
                .iter()
                .rposition(|(el, _)| el.local_name == close_local)
                && idx > 0 {
                    while stack.len() > idx {
                        let (mut closed, opened_at) = stack.pop().unwrap();
                        if closed.local_name == "math" {
                            math_depth = math_depth.saturating_sub(1);
                            if math_depth == 0 {
                                closed.raw_xml = input[opened_at..pos].to_string();
                            }
                        }
                        if let Some((parent, _)) = stack.last_mut() {
                            parent.children.push(DomNode::Element(closed));
                        }
                    }
                }
            continue;
        }

        // Opening tag: <name attrs...>
        pos += 1;
        if pos >= len || !(bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'_') {
            // Literal '<' in malformed text.
            if let Some((top, _)) = stack.last_mut() {
                top.children.push(DomNode::Text("<".to_string()));
            }
            continue;
        }
        let name_start = pos;
        while pos < len
            && !bytes[pos].is_ascii_whitespace()
            && !matches!(bytes[pos], b'>' | b'/')
        {
            pos += 1;
        }
        let raw_tag = input[name_start..pos].to_string();
        let local = local_name_of(&raw_tag);

        let mut attrs = Vec::new();
        let mut self_closing = false;
        while pos < len {
            while pos < len && bytes[pos].is_ascii_whitespace() {
                if bytes[pos] == b'\n' {
                    line += 1;
                }
                pos += 1;
            }
            if pos >= len {
                break;
            }
            if bytes[pos] == b'>' {
                pos += 1;
                break;
            }
            if bytes[pos] == b'/' {
                pos += 1;
                if pos < len && bytes[pos] == b'>' {
                    self_closing = true;
                    pos += 1;
                    break;
                }
                continue;
            }
            let a_start = pos;
            while pos < len
                && !bytes[pos].is_ascii_whitespace()
                && !matches!(bytes[pos], b'=' | b'>' | b'/')
            {
                pos += 1;
            }
            let attr_name = input[a_start..pos].to_string();
            while pos < len && bytes[pos].is_ascii_whitespace() {
                if bytes[pos] == b'\n' {
                    line += 1;
                }
                pos += 1;
            }
            let attr_val = if pos < len && bytes[pos] == b'=' {
                pos += 1;
                while pos < len && bytes[pos].is_ascii_whitespace() {
                    if bytes[pos] == b'\n' {
                        line += 1;
                    }
                    pos += 1;
                }
                if pos < len && matches!(bytes[pos], b'"' | b'\'') {
                    let quote = bytes[pos];
                    pos += 1;
                    let v_start = pos;
                    while pos < len && bytes[pos] != quote {
                        if bytes[pos] == b'\n' {
                            line += 1;
                        }
                        pos += 1;
                    }
                    let val = decode_entities(&input[v_start..pos]);
                    if pos < len {
                        pos += 1;
                    }
                    val
                } else {
                    let v_start = pos;
                    while pos < len
                        && !bytes[pos].is_ascii_whitespace()
                        && bytes[pos] != b'>'
                    {
                        pos += 1;
                    }
                    decode_entities(&input[v_start..pos])
                }
            } else {
                String::new()
            };
            if !attr_name.is_empty() {
                attrs.push((attr_name, attr_val));
            }
        }

        let is_raw_text = matches!(local.as_str(), "script" | "style");
        let is_void = self_closing || (math_depth == 0 && is_void_html_tag(&local));

        let mut el = Element {
            raw_tag,
            local_name: local.clone(),
            attrs,
            children: Vec::new(),
            line: tag_line,
            raw_xml: String::new(),
        };

        if is_void {
            if local == "math" {
                el.raw_xml = input[tag_start..pos].to_string();
            }
            if let Some((parent, _)) = stack.last_mut() {
                parent.children.push(DomNode::Element(el));
            }
        } else if is_raw_text {
            // Read verbatim until matching closing tag.
            let close_pat = format!("</{local}");
            let body_start = pos;
            let mut scan = pos;
            let mut body_end = len;
            while scan < len {
                if bytes[scan] == b'<'
                    && scan + close_pat.len() <= len
                    && input[scan..scan + close_pat.len()].eq_ignore_ascii_case(&close_pat)
                {
                    let after = scan + close_pat.len();
                    if after < len
                        && (bytes[after] == b'>' || bytes[after].is_ascii_whitespace())
                    {
                        body_end = scan;
                        pos = after;
                        while pos < len && bytes[pos] != b'>' {
                            if bytes[pos] == b'\n' {
                                line += 1;
                            }
                            pos += 1;
                        }
                        if pos < len {
                            pos += 1;
                        }
                        break;
                    }
                }
                if bytes[scan] == b'\n' {
                    line += 1;
                }
                scan += 1;
            }
            if body_end == len {
                pos = len;
            }
            if body_end > body_start {
                el.children
                    .push(DomNode::Text(input[body_start..body_end].to_string()));
            }
            if let Some((parent, _)) = stack.last_mut() {
                parent.children.push(DomNode::Element(el));
            }
        } else {
            if stack.len() > MAX_HTML_DEPTH {
                continue;
            }
            if local == "math" {
                math_depth += 1;
            }
            stack.push((el, tag_start));
        }
    }

    while stack.len() > 1 {
        let (closed, _) = stack.pop().unwrap();
        if let Some((parent, _)) = stack.last_mut() {
            parent.children.push(DomNode::Element(closed));
        }
    }
    stack.pop().unwrap().0
}

fn is_paragraph_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "li"
            | "section"
            | "article"
            | "aside"
            | "br"
            | "tr"
            | "blockquote"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "caption"
            | "figcaption"
            | "pre"
            | "dt"
            | "dd"
    )
}

fn is_stop_atom(s: &str) -> bool {
    STOP_ATOMS.contains(&s)
}

fn emit_plain(text: &str, source: &Block, out: &mut Vec<Block>) {
    let mut start = 0usize;
    for m in NOTATION_RE.find_iter(text) {
        let matched = m.as_str();
        if matched.starts_with("https://") || matched.starts_with("http://") {
            continue;
        }
        // Reject stopword-only matches like "is+" edge cases
        let trimmed_alpha = matched.trim();
        if is_stop_atom(trimmed_alpha) {
            continue;
        }
        if m.start() > start {
            let mut b = source.clone();
            b.text = text[start..m.start()].to_string();
            out.push(b);
        }
        let mut b = source.clone();
        b.kind = BlockKind::Equation;
        b.text = matched.to_string();
        b.warning = "Unstructured notation".to_string();
        out.push(b);
        start = m.end();
    }
    if start < text.len() {
        let mut b = source.clone();
        b.text = text[start..].to_string();
        out.push(b);
    }
}

fn is_escaped_backslash(text: &str, pos: usize) -> bool {
    let mut count = 0usize;
    let mut i = pos;
    while i > 0 && text.as_bytes()[i - 1] == b'\\' {
        count += 1;
        i -= 1;
    }
    count % 2 == 1
}

fn tex_closer(opener: &str) -> &'static str {
    match opener {
        r"\(" => r"\)",
        r"\[" => r"\]",
        "$$" => "$$",
        _ => "$",
    }
}

fn emit_parts(text: &str, source: &Block, out: &mut Vec<Block>) {
    let mut start = 0usize;
    let mut search = 0usize;

    while let Some(m) = TEX_RE.find_at(text, search) {
        let opener = m.as_str();
        let m_start = m.start();
        let m_end = m.end();

        // Skip escaped delimiters like \$ or \\(
        if is_escaped_backslash(text, m_start) {
            search = m_end;
            continue;
        }
        // Single '$' must be followed by non-whitespace.
        if opener == "$" {
            let next_ch = text[m_end..].chars().next();
            if next_ch.is_none_or(char::is_whitespace) {
                search = m_end;
                continue;
            }
        }

        search = m_end;
        let closer = tex_closer(opener);
        let max_search_end = {
            let mut e = (search + MAX_INLINE + closer.len()).min(text.len());
            while e < text.len() && !text.is_char_boundary(e) {
                e += 1;
            }
            e
        };
        let end_rel = text[search..max_search_end].find(closer);
        let end = end_rel.map(|r| search + r);

        if opener == "$" {
            let Some(end_idx) = end else {
                // Unclosed '$': emit warning only if not followed by something valid later
                emit_plain(&text[start..m_start], source, out);
                let mut b = source.clone();
                b.kind = BlockKind::Equation;
                b.text = opener.to_string();
                b.warning = "Unclosed or oversized TeX expression".to_string();
                out.push(b);
                start = search;
                continue;
            };
            if end_idx <= search {
                continue;
            }
            let prev_char = text[..end_idx].chars().next_back();
            if prev_char.is_none_or(|c| c.is_whitespace() || c == '\\') {
                continue;
            }
            let candidate = &text[search..end_idx];
            let next_after = text[end_idx + closer.len()..].chars().next();
            let first_cand = candidate.chars().next();
            if next_after.is_some_and(|c| c.is_ascii_digit())
                || candidate.contains('\n')
                || (PRICE_REJECT_WORDS_RE.is_match(candidate) && !candidate.contains('\\'))
                || (first_cand.is_some_and(|c| c.is_ascii_digit())
                    && PRICE_REJECT_NUM_RE.is_match(candidate))
            {
                continue;
            }
        }

        emit_plain(&text[start..m_start], source, out);
        match end {
            None => {
                let mut b = source.clone();
                b.kind = BlockKind::Equation;
                b.text = opener.to_string();
                b.warning = "Unclosed or oversized TeX expression".to_string();
                out.push(b);
                start = search;
            }
            Some(end_idx) => {
                let full_end = end_idx + closer.len();
                let tex = text[m_end..end_idx].trim().to_string();
                let mut b = source.clone();
                b.kind = BlockKind::Equation;
                b.text = text[m_start..full_end].to_string();
                b.warning = if tex.is_empty() {
                    "Empty TeX expression".to_string()
                } else {
                    String::new()
                };
                b.tex = tex;
                out.push(b);
                start = full_end;
                search = full_end;
            }
        }
    }

    emit_plain(&text[start..], source, out);
}

fn is_allowed_mathml_tag(local: &str) -> bool {
    matches!(
        local,
        "math"
            | "mi"
            | "mn"
            | "mo"
            | "ms"
            | "mtext"
            | "mrow"
            | "mfrac"
            | "msup"
            | "msub"
            | "msubsup"
            | "msqrt"
            | "mroot"
            | "mtable"
            | "mtr"
            | "mtd"
            | "mstyle"
            | "mspace"
            | "mover"
            | "munder"
            | "munderover"
            | "mfenced"
            | "mpadded"
            | "mphantom"
            | "semantics"
            | "annotation"
            | "menclose"
            | "mmultiscripts"
            | "mprescripts"
            | "none"
            | "mlabeledtr"
            | "merror"
    )
}

fn is_allowed_mathml_attr(lower_name: &str) -> bool {
    if lower_name.starts_with("on") {
        return false;
    }
    matches!(
        lower_name,
        "xmlns"
            | "display"
            | "alttext"
            | "mathvariant"
            | "mathsize"
            | "mathcolor"
            | "mathbackground"
            | "stretchy"
            | "symmetric"
            | "maxsize"
            | "minsize"
            | "largeop"
            | "movablelimits"
            | "accent"
            | "accentunder"
            | "lspace"
            | "rspace"
            | "linethickness"
            | "numalign"
            | "denomalign"
            | "bevelled"
            | "open"
            | "close"
            | "separators"
            | "rowalign"
            | "columnalign"
            | "groupalign"
            | "alignmentscope"
            | "columnwidth"
            | "width"
            | "height"
            | "depth"
            | "rowspacing"
            | "columnspacing"
            | "rowlines"
            | "columnlines"
            | "frame"
            | "framespacing"
            | "equalrows"
            | "equalcolumns"
            | "displaystyle"
            | "scriptlevel"
            | "scriptsizemultiplier"
            | "scriptminsize"
            | "fence"
            | "separator"
            | "form"
            | "columnspan"
            | "rowspan"
            | "notation"
            | "subscriptshift"
            | "superscriptshift"
            | "dir"
            | "encoding"
            | "class"
            | "id"
            | "lang"
            | "xml:lang"
            | "href"
            | "xlink:href"
    )
}

fn is_safe_mathml_href(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_ascii_control()) {
        return false;
    }
    let normalized: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    !normalized.starts_with("javascript:")
        && !normalized.starts_with("data:")
        && !normalized.starts_with("vbscript:")
}

fn write_sanitized_mathml(el: &Element, out: &mut String, depth: usize) {
    if depth > MAX_HTML_DEPTH {
        return;
    }
    let local = el.local_name.as_str();
    if !is_allowed_mathml_tag(local) {
        return;
    }
    out.push('<');
    out.push_str(local);
    for (k, v) in &el.attrs {
        let lower_name = k.to_ascii_lowercase();
        if !is_allowed_mathml_attr(&lower_name) {
            continue;
        }
        if matches!(lower_name.as_str(), "href" | "xlink:href") && !is_safe_mathml_href(v) {
            continue;
        }
        out.push(' ');
        out.push_str(&lower_name);
        out.push_str("=\"");
        out.push_str(&escape_xml(v));
        out.push('"');
    }
    let mut inner = String::new();
    for child in &el.children {
        match child {
            DomNode::Text(t) => inner.push_str(&escape_xml(t)),
            DomNode::Element(c) => write_sanitized_mathml(c, &mut inner, depth + 1),
        }
    }
    if inner.is_empty() {
        out.push_str("/>");
    } else {
        out.push('>');
        out.push_str(&inner);
        out.push_str("</");
        out.push_str(local);
        out.push('>');
    }
}

/// Sanitizes raw MathML XML using a strict MathML element and attribute allowlist.
pub fn sanitize_mathml(raw: &str) -> String {
    let doc = parse_markup(raw);
    let mut out = String::new();
    for child in &doc.children {
        if let DomNode::Element(el) = child
            && el.local_name == "math"
        {
            write_sanitized_mathml(el, &mut out, 0);
        }
    }
    out
}

struct SectionBuilder<'a> {
    name: &'a str,
    anchors: &'a HashMap<(String, String), String>,
    counts: HashMap<String, usize>,
    blocks: Vec<Block>,
    title: Option<String>,
    separator: String,
    image: Option<Block>,
    out_sections: Vec<(Option<String>, Vec<Block>)>,
}

impl<'a> SectionBuilder<'a> {
    fn new(name: &'a str, anchors: &'a HashMap<(String, String), String>) -> Self {
        Self {
            name,
            anchors,
            counts: HashMap::new(),
            blocks: Vec::new(),
            title: None,
            separator: "\n\n".to_string(),
            image: None,
            out_sections: Vec::new(),
        }
    }

    fn emit(&mut self, mut block: Block, plain_text: Option<&str>) {
        let is_plain = plain_text.is_some();
        let raw_text = plain_text.unwrap_or(&block.text);
        let trailing_space = raw_text.chars().next_back().is_some_and(char::is_whitespace);
        let text = if !matches!(block.kind, BlockKind::Equation | BlockKind::SceneBreak) {
            if raw_text.trim().is_empty() {
                if self.separator.is_empty() && !raw_text.is_empty() {
                    self.separator = " ".to_string();
                }
                return;
            }
            if raw_text.chars().next().is_some_and(char::is_whitespace) && self.separator.is_empty() {
                self.separator = " ".to_string();
            }
            raw_text.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            raw_text.to_string()
        };

        if block.warning == "Unstructured notation"
            && !self.separator.contains('\n')
            && self.blocks.last().is_some_and(|prev| {
                matches!(
                    prev.warning.as_str(),
                    "Unstructured notation" | "Unclosed or oversized TeX expression"
                ) && prev.location == block.location
                    && prev.text.len() + text.len() < MAX_INLINE
            })
        {
            if let Some(prev) = self.blocks.last_mut() {
                prev.text.push_str(&self.separator);
                prev.text.push_str(&text);
            }
            self.separator.clear();
            return;
        }

        let count = self.counts.entry(block.location.clone()).or_insert(0);
        *count += 1;
        let key = format!("{}:{count}", block.location);

        if is_plain {
            let mut nb = Block::new(key, block.kind, block.location, text);
            nb.language = block.language;
            nb.emphasis = block.emphasis;
            nb.strong = block.strong;
            nb.href = block.href;
            nb.separator = std::mem::take(&mut self.separator);
            self.blocks.push(nb);
        } else {
            block.id = key;
            block.text = text;
            block.separator = std::mem::take(&mut self.separator);
            self.blocks.push(block);
        }

        self.separator = if trailing_space {
            " ".to_string()
        } else {
            String::new()
        };
        if self.blocks.last().is_some_and(|b| b.kind == BlockKind::SceneBreak) {
            self.separator = "\n\n\n".to_string();
        }
    }

    fn emit_text(&mut self, text: &str, source: &Block) {
        if !MARKER_RE.is_match(text) {
            self.emit(source.clone(), Some(text));
        } else {
            let mut parts = Vec::new();
            emit_parts(text, source, &mut parts);
            for part in parts {
                self.emit(part, None);
            }
        }
    }

    fn finish_section(&mut self) {
        if let Some(img) = self.image.take() {
            let has_content = self.blocks.iter().any(|b| {
                !matches!(
                    b.kind,
                    BlockKind::Caption | BlockKind::Heading | BlockKind::SceneBreak
                )
            });
            if !has_content {
                let mut warn = img;
                warn.kind = BlockKind::Figure;
                warn.text = "Warning. Check the image in the original book.".to_string();
                warn.warning =
                    "Image-only section. Check the original for scanned text.".to_string();
                self.emit(warn, None);
            }
        }
        let blocks = std::mem::take(&mut self.blocks);
        self.out_sections.push((self.title.clone(), blocks));
    }

    fn visit(&mut self, node: &Element, source: &Block) {
        self.visit_inner(node, source, 0);
    }

    fn visit_inner(&mut self, node: &Element, source: &Block, depth: usize) {
        if depth > MAX_HTML_DEPTH {
            return;
        }
        let tag = node.local_name.as_str();
        let classes: Vec<String> = node
            .attr("class")
            .unwrap_or("")
            .to_ascii_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let role = node.attr("role").unwrap_or("");
        let is_math_script = tag == "script"
            && node
                .attr("type")
                .is_some_and(|t| t.to_ascii_lowercase().starts_with("math/tex"));

        if matches!(tag, "nav" | "style" | "noscript")
            || (tag == "script" && !is_math_script)
            || node.has_attr("hidden")
            || role == "doc-backlink"
        {
            return;
        }

        let anchor = node.attr("id").or_else(|| node.attr("name")).unwrap_or("");
        if !anchor.is_empty()
            && let Some(label) = self.anchors.get(&(self.name.to_string(), anchor.to_string())) {
                self.finish_section();
                self.title = Some(label.clone());
                self.separator = "\n\n".to_string();
            }

        let mut location = source.location.clone();
        if !anchor.is_empty() {
            location = format!("{}#{anchor}", self.name);
        } else if !location.contains('#') && (is_paragraph_tag(tag) || location.is_empty()) {
            location = format!("{}:line {}", self.name, node.line.max(1));
        }

        let epub_types: Vec<&str> = node
            .epub_type()
            .unwrap_or("")
            .split_whitespace()
            .collect();

        let mut kind = source.kind;
        if matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
            kind = BlockKind::Heading;
        } else if matches!(role, "doc-footnote" | "doc-endnotes" | "doc-endnote" | "note")
            || classes.iter().any(|c| c == "footnotes")
            || epub_types
                .iter()
                .any(|t| matches!(*t, "footnote" | "endnote" | "rearnote" | "note"))
        {
            kind = BlockKind::Note;
        } else if matches!(tag, "caption" | "figcaption") || classes.iter().any(|c| c == "caption")
        {
            kind = BlockKind::Caption;
        } else if role == "doc-proof"
            || classes.iter().any(|c| c == "proof")
            || epub_types.contains(&"proof")
        {
            kind = BlockKind::Proof;
        } else if tag == "a" && node.attr("href").is_some() {
            kind = BlockKind::Reference;
        }

        let mut next_source = Block::new("", kind, location, "");
        next_source.href = node
            .attr("href")
            .unwrap_or(&source.href)
            .to_string();
        next_source.language = node
            .lang()
            .unwrap_or(&source.language)
            .to_string();
        next_source.emphasis = source.emphasis || matches!(tag, "em" | "i");
        next_source.strong = source.strong || matches!(tag, "strong" | "b");

        if tag == "hr" || classes.iter().any(|c| c == "scene-break") {
            let mut sb = next_source;
            sb.kind = BlockKind::SceneBreak;
            self.emit(sb, None);
            return;
        }

        if matches!(tag, "sub" | "sup")
            && kind != BlockKind::Reference
            && self.separator.is_empty()
            && !node.has_descendant_matching(&|e| matches!(e.local_name.as_str(), "a" | "math"))
            && let Some(prev) = self.blocks.last() {
                let value = node.iter_text().trim().to_string();
                let lower_val = value.to_ascii_lowercase();
                let is_ordinal = matches!(lower_val.as_str(), "st" | "nd" | "rd" | "th");
                let base_match = if prev.kind != BlockKind::Equation {
                    ATOM_END_RE.find(&prev.text).map(|m| (m.start(), m.as_str().to_string()))
                } else {
                    None
                };
                if !value.is_empty()
                    && !is_ordinal
                    && (base_match.is_some() || prev.warning == "Unstructured notation")
                {
                    let notation = format!("<{tag}>{value}</{tag}>");
                    if let Some((start, base_text)) = base_match
                        && start > 0 {
                            let prefix = prev.text[..start].to_string();
                            let trailing = prefix
                                .chars()
                                .next_back()
                                .is_some_and(char::is_whitespace);
                            if let Some(p_mut) = self.blocks.last_mut() {
                                p_mut.text = prefix.trim_end().to_string();
                            }
                            self.separator = if trailing {
                                " ".to_string()
                            } else {
                                String::new()
                            };
                            let mut eq = next_source;
                            eq.kind = BlockKind::Equation;
                            eq.text = format!("{base_text}{notation}");
                            eq.warning = "Unstructured notation".to_string();
                            self.emit(eq, None);
                            return;
                        }
                    if let Some(p_mut) = self.blocks.last_mut() {
                        p_mut.kind = BlockKind::Equation;
                        p_mut.text.push_str(&notation);
                        p_mut.warning = "Unstructured notation".to_string();
                    }
                    return;
                }
            }

        if tag == "math" {
            let xml = node.serialize_xml();
            let mut annotations = Vec::new();
            node.find_all("annotation", &mut annotations);
            let tex = annotations
                .into_iter()
                .find(|a| {
                    a.attr("encoding")
                        .is_some_and(|e| e.to_ascii_lowercase().ends_with("tex"))
                })
                .map(|a| a.iter_text().trim().to_string())
                .unwrap_or_default();
            let alt = node
                .attr("alttext")
                .map(str::to_string)
                .filter(|s| !s.is_empty())
                .or_else(|| if !tex.is_empty() { Some(tex.clone()) } else { None })
                .unwrap_or_else(|| node.iter_text().trim().to_string());
            let has_elem_children = node.child_elements().next().is_some();
            let mut eq = next_source;
            eq.kind = BlockKind::Equation;
            eq.warning = if has_elem_children && !alt.is_empty() {
                String::new()
            } else {
                "Incomplete MathML".to_string()
            };
            eq.text = alt;
            eq.mathml = sanitize_mathml(&xml);
            eq.tex = tex;
            self.emit(eq, None);
            return;
        }

        let explicit_tex = node
            .attr("data-tex")
            .or_else(|| node.attr("data-latex"))
            .map(str::to_string)
            .or_else(|| {
                if is_math_script {
                    Some(node.iter_text())
                } else {
                    None
                }
            });
        if is_math_script || explicit_tex.as_deref().is_some_and(|s| !s.is_empty()) {
            let raw = explicit_tex.unwrap_or_default();
            let trimmed = raw.trim().to_string();
            let mut eq = next_source;
            eq.kind = BlockKind::Equation;
            eq.warning = if trimmed.is_empty() {
                "Empty TeX expression".to_string()
            } else {
                String::new()
            };
            eq.text = raw;
            eq.tex = trimmed;
            self.emit(eq, None);
            return;
        }

        let marked_math = role == "math"
            || classes
                .iter()
                .any(|c| matches!(c.as_str(), "math" | "equation" | "formula"));

        if matches!(tag, "img" | "svg" | "object") {
            let alt = node
                .attr("alt")
                .or_else(|| node.attr("aria-label"))
                .unwrap_or("");
            if TEX_RE.find(alt).is_some_and(|m| m.start() == 0) {
                let mut parts = Vec::new();
                emit_parts(alt, &next_source, &mut parts);
                for p in parts {
                    self.emit(p, None);
                }
            } else {
                let hint = format!(
                    "{} {} {}",
                    classes.join(" "),
                    alt,
                    node.attr("src").unwrap_or("")
                )
                .to_ascii_lowercase();
                if marked_math
                    || hint.contains("math")
                    || hint.contains("equation")
                    || hint.contains("formula")
                {
                    let mut eq = next_source;
                    eq.kind = BlockKind::Equation;
                    eq.text = alt.to_string();
                    eq.warning = "Equation image without structured notation".to_string();
                    self.emit(eq, None);
                } else if !matches!(role, "presentation" | "none" | "doc-cover")
                    && node.attr("aria-hidden") != Some("true")
                    && !classes
                        .iter()
                        .any(|c| matches!(c.as_str(), "decorative" | "ornament" | "spacer" | "cover"))
                {
                    self.image = Some(next_source.clone());
                    if !alt.is_empty() {
                        let mut cap = next_source;
                        cap.kind = BlockKind::Caption;
                        cap.text = alt.to_string();
                        self.emit(cap, None);
                    }
                }
            }
            return;
        }

        if marked_math
            && !node.has_descendant_matching(&|e| {
                matches!(e.local_name.as_str(), "math" | "script")
                    || e.has_attr("data-tex")
                    || e.has_attr("data-latex")
            })
        {
            let raw = node.iter_text().trim().to_string();
            if !TEX_RE.is_match(&raw) {
                let mut eq = next_source;
                eq.kind = BlockKind::Equation;
                eq.text = raw;
                eq.warning = "Unstructured equation".to_string();
                self.emit(eq, None);
                return;
            }
        }

        if is_paragraph_tag(tag) && self.separator != "\n\n\n" {
            self.separator = "\n\n".to_string();
        }
        if matches!(tag, "td" | "th") && self.separator.is_empty() {
            self.separator = " ".to_string();
        }

        if node.child_elements().next().is_none() {
            let text = node.iter_text();
            let trimmed = text.trim();
            if !trimmed.is_empty() && SCENE_RE.is_match(trimmed) {
                let mut sb = next_source;
                sb.kind = BlockKind::SceneBreak;
                sb.text = trimmed.to_string();
                self.emit(sb, None);
                return;
            }
        }

        for child in &node.children {
            match child {
                DomNode::Text(t) => self.emit_text(t, &next_source),
                DomNode::Element(el) => self.visit_inner(el, &next_source, depth + 1),
            }
        }

        if is_paragraph_tag(tag) && self.separator != "\n\n\n" {
            self.separator = "\n\n".to_string();
        }
    }
}

/// Extracts ordered `(TOC label, blocks)` sections from a parsed `<body>` element.
pub fn sections(
    body: &Element,
    name: &str,
    anchors: &HashMap<(String, String), String>,
    language: &str,
) -> Vec<(Option<String>, Vec<Block>)> {
    let mut builder = SectionBuilder::new(name, anchors);
    let mut root_source = Block::new("", BlockKind::Paragraph, "", "");
    root_source.language = language.to_string();
    builder.visit(body, &root_source);
    builder.finish_section();
    builder.out_sections
}

/// Input entry for [`markup_to_chapters`]: either parsed markup or an error reason string.
pub enum MarkupInput {
    Parsed(Element),
    Error(String),
}

/// Converts ordered spine/HTML documents into canonical [`Chapter`]s and updates `inventory`.
pub fn markup_to_chapters(
    documents: Vec<(String, MarkupInput)>,
    anchors: &HashMap<(String, String), String>,
    default_language: &str,
    inventory: &mut Vec<SourceItem>,
) -> Vec<Chapter> {
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut buf: Vec<Block> = Vec::new();
    let mut title = "Opening".to_string();

    let flush = |chapters: &mut Vec<Chapter>, buf: &mut Vec<Block>, title: &str| {
        if buf.is_empty() {
            return;
        }
        let ch = Chapter::from_blocks(title.to_string(), std::mem::take(buf));
        if !ch.text.is_empty() {
            chapters.push(ch);
        }
    };

    for (name, input) in documents {
        let doc = match input {
            MarkupInput::Error(reason) => {
                flush(&mut chapters, &mut buf, &title);
                let label = anchors
                    .get(&(name.clone(), String::new()))
                    .cloned()
                    .unwrap_or_else(|| name.clone());
                let mut warn = Block::new(
                    format!("{name}:gap"),
                    BlockKind::Figure,
                    name.clone(),
                    "Warning. Check the original document.",
                );
                warn.warning = reason.clone();
                buf.push(warn);
                flush(&mut chapters, &mut buf, &label);
                title = "Opening".to_string();
                inventory.push(SourceItem::new(name, CoverageStatus::Unresolved, reason));
                continue;
            }
            MarkupInput::Parsed(d) => d,
        };

        let mut bodies = Vec::new();
        doc.find_all("body", &mut bodies);
        let body = if bodies.len() == 1 {
            bodies[0]
        } else if bodies.is_empty() {
            // Allow HTML fragments without explicit <body> wrapper.
            if doc.find_first("html").is_none() {
                &doc
            } else {
                flush(&mut chapters, &mut buf, &title);
                let reason = "Missing document body.".to_string();
                let mut warn = Block::new(
                    format!("{name}:gap"),
                    BlockKind::Figure,
                    name.clone(),
                    "Warning. Check the original document.",
                );
                warn.warning = reason.clone();
                buf.push(warn);
                flush(&mut chapters, &mut buf, &name);
                title = "Opening".to_string();
                inventory.push(SourceItem::new(name, CoverageStatus::Unresolved, reason));
                continue;
            }
        } else {
            flush(&mut chapters, &mut buf, &title);
            let reason = "Ambiguous document body.".to_string();
            let mut warn = Block::new(
                format!("{name}:gap"),
                BlockKind::Figure,
                name.clone(),
                "Warning. Check the original document.",
            );
            warn.warning = reason.clone();
            buf.push(warn);
            flush(&mut chapters, &mut buf, &name);
            title = "Opening".to_string();
            inventory.push(SourceItem::new(name, CoverageStatus::Unresolved, reason));
            continue;
        };

        let mut label = anchors.get(&(name.clone(), String::new())).cloned();
        if anchors.is_empty() {
            let heading = body
                .find_first("h1")
                .or_else(|| body.find_first("h2"))
                .map(|h| h.iter_text().split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty());
            label = Some(
                heading.unwrap_or_else(|| {
                    format!("Section {}", chapters.len() + 1 + usize::from(!buf.is_empty()))
                }),
            );
        }
        if let Some(ref lbl) = label {
            flush(&mut chapters, &mut buf, &title);
            title = lbl.clone();
        }

        let html_lang = doc
            .find_first("html")
            .and_then(|h| h.lang())
            .or_else(|| body.lang())
            .unwrap_or(default_language);

        let body_has_content =
            body.child_elements().next().is_some() || !body.iter_text().trim().is_empty();
        let mut status = if body_has_content {
            CoverageStatus::Excluded
        } else {
            CoverageStatus::Blank
        };
        let mut reason = String::new();

        for (sec_label, blocks) in sections(body, &name, anchors, html_lang) {
            let problem = blocks
                .iter()
                .find(|b| b.kind == BlockKind::Figure && !b.warning.is_empty())
                .map(|b| b.warning.clone());
            if let Some(ref prob) = problem {
                status = CoverageStatus::Unresolved;
                reason = prob.clone();
            } else if status != CoverageStatus::Unresolved
                && blocks.iter().any(|b| b.kind != BlockKind::SceneBreak)
            {
                status = CoverageStatus::Readable;
            }
            if sec_label.is_some() || problem.is_some() {
                flush(&mut chapters, &mut buf, &title);
                title = sec_label
                    .or_else(|| label.clone())
                    .unwrap_or_else(|| name.clone());
            }
            buf.extend(blocks);
            if problem.is_some() {
                flush(&mut chapters, &mut buf, &title);
                title = "Opening".to_string();
            }
        }
        inventory.push(SourceItem::new(name, status, reason));
    }

    flush(&mut chapters, &mut buf, &title);
    chapters
}

/// Collects review notices for equation warnings and unresolved figures (capped at 20 details).
pub fn collect_notices(chapters: &[Chapter]) -> Vec<String> {
    let mut notices = Vec::new();
    let mut equations = 0usize;
    let mut uncertain: Vec<&Block> = Vec::new();

    for ch in chapters {
        for b in &ch.blocks {
            if b.kind == BlockKind::Figure && !b.warning.is_empty() {
                notices.push(format!("{}: {}", b.location, b.warning));
            } else if b.kind == BlockKind::Equation {
                equations += 1;
                if !b.warning.is_empty() {
                    uncertain.push(b);
                }
            }
        }
    }
    if !uncertain.is_empty() {
        notices.push(format!(
            "{} of {equations} notation spans need review. Source locations follow (first 20).",
            uncertain.len()
        ));
        for b in uncertain.into_iter().take(20) {
            notices.push(format!("{}: {}", b.location, b.warning));
        }
    }
    notices
}

/// Normalizes a relative archive path against a base document path (e.g. `OEBPS/text/ch1.xhtml`).
pub fn resolve_href(base: &str, href: &str) -> (String, String) {
    let (raw_path, frag) = match href.split_once('#') {
        Some((p, f)) => (p, f.to_string()),
        None => (href, String::new()),
    };
    let decoded_path = percent_decode(raw_path);
    let combined = if decoded_path.is_empty() {
        base.to_string()
    } else if let Some(abs) = decoded_path.strip_prefix('/') {
        abs.to_string()
    } else if let Some((dir, _)) = base.rsplit_once('/') {
        format!("{dir}/{decoded_path}")
    } else {
        decoded_path
    };
    let mut stack: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            s => stack.push(s),
        }
    }
    (stack.join("/"), percent_decode(&frag))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Helper to normalize runs of ASCII/Unicode whitespace.
pub fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

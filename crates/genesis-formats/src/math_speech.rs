//! Spoken English readings for presentation MathML or a closed subset of TeX.
//!
//! Direct port of `calibre-voicebox/integrations/calibre/math_speech.py`, including
//! independent sign-polarity verification (`script_matches`) and strict token-exact
//! transcript verification (`transcript_matches`).

use std::fmt::Write as _;

use roxmltree::{Document as XmlDoc, Node};
use serde::{Deserialize, Serialize};

use crate::ir::{Block, BlockKind};

const MATH_NS: &str = "http://www.w3.org/1998/Math/MathML";
const MAX_MATHML_BYTES: usize = 65_536;
const MAX_TEX_BYTES: usize = 4_096;
const MAX_DEPTH: usize = 128;

/// Rendered equation reading.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Reading {
    pub text: String,
    #[serde(default)]
    pub mathml: String,
    #[serde(default)]
    pub warning: String,
}

fn greek_name(ch: char) -> Option<&'static str> {
    Some(match ch {
        'α' => "alpha",
        'β' => "beta",
        'γ' => "gamma",
        'δ' => "delta",
        'ε' => "epsilon",
        'ζ' => "zeta",
        'η' => "eta",
        'θ' => "theta",
        'ι' => "iota",
        'κ' => "kappa",
        'λ' => "lambda",
        'μ' => "mu",
        'ν' => "nu",
        'ξ' => "xi",
        'ο' => "omicron",
        'π' => "pi",
        'ρ' => "rho",
        'σ' => "sigma",
        'τ' => "tau",
        'υ' => "upsilon",
        'φ' => "phi",
        'χ' => "chi",
        'ψ' => "psi",
        'ω' => "omega",
        'ϕ' => "variant phi",
        'ϵ' => "variant epsilon",
        'ϑ' => "variant theta",
        'ς' => "final sigma",
        _ => return None,
    })
}

fn operator_word(op: &str) -> Option<&'static str> {
    Some(match op {
        "+" => "plus",
        "-" | "−" => "minus",
        "±" => "plus or minus",
        "∓" => "minus or plus",
        "=" => "equals",
        "≠" => "not equal to",
        "≈" => "approximately equal to",
        "≡" => "identical to",
        "<" => "less than",
        ">" => "greater than",
        "≤" => "less than or equal to",
        "≥" => "greater than or equal to",
        "×" => "times",
        "⋅" | "·" => "dot",
        "/" | "÷" => "divided by",
        "(" => "open parenthesis",
        ")" => "close parenthesis",
        "[" => "open bracket",
        "]" => "close bracket",
        "⟨" => "left angle",
        "⟩" => "right angle",
        "|" | "∣" => "vertical bar",
        "∂" => "partial",
        "∇" => "nabla",
        "∞" => "infinity",
        "∫" => "integral",
        "∑" => "sum",
        "∏" => "product",
        "→" => "approaches",
        "′" => "prime",
        "," => "comma",
        ":" => "colon",
        "∝" => "proportional to",
        "\u{2062}" => "times",
        "\u{2061}" => "of",
        _ => return None,
    })
}

fn command_symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "lt" => "<",
        "gt" => ">",
        "ne" | "neq" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "times" => "×",
        "cdot" => "⋅",
        "div" => "÷",
        "pm" => "±",
        "mp" => "∓",
        "partial" => "∂",
        "nabla" => "∇",
        "infty" => "∞",
        "int" => "∫",
        "sum" => "∑",
        "prod" => "∏",
        "to" => "→",
        "propto" => "∝",
        "hbar" => "ℏ",
        "langle" => "⟨",
        "rangle" => "⟩",
        "vert" => "|",
        "mid" => "∣",
        "varphi" => "ϕ",
        "varepsilon" => "ϵ",
        "vartheta" => "ϑ",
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
        "Zeta" => "Ζ",
        "Eta" => "Η",
        "Theta" => "Θ",
        "Iota" => "Ι",
        "Kappa" => "Κ",
        "Lambda" => "Λ",
        "Mu" => "Μ",
        "Nu" => "Ν",
        "Xi" => "Ξ",
        "Omicron" => "Ο",
        "Pi" => "Π",
        "Rho" => "Ρ",
        "Sigma" => "Σ",
        "Tau" => "Τ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Chi" => "Χ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        _ => return None,
    })
}

fn unit_word(word: &str) -> Option<&'static str> {
    Some(match word {
        "m" => "meters",
        "s" => "seconds",
        "kg" => "kilograms",
        "g" => "grams",
        "A" => "amperes",
        "K" => "kelvin",
        "mol" => "moles",
        "cd" => "candelas",
        "Hz" => "hertz",
        "N" => "newtons",
        "J" => "joules",
        "W" => "watts",
        "V" => "volts",
        "Pa" => "pascals",
        "C" => "coulombs",
        "T" => "teslas",
        "eV" => "electron volts",
        "km" => "kilometers",
        "cm" => "centimeters",
        "ms" => "milliseconds",
        "nm" => "nanometers",
        _ => return None,
    })
}

fn is_unit_value(s: &str) -> bool {
    matches!(
        s,
        "meters"
            | "seconds"
            | "kilograms"
            | "grams"
            | "amperes"
            | "kelvin"
            | "moles"
            | "candelas"
            | "hertz"
            | "newtons"
            | "joules"
            | "watts"
            | "volts"
            | "pascals"
            | "coulombs"
            | "teslas"
            | "electron volts"
            | "kilometers"
            | "centimeters"
            | "milliseconds"
            | "nanometers"
    )
}

fn proper_name(word: &str) -> Option<&'static str> {
    Some(match word {
        "Schrödinger" => "shroe ding er",
        "Euler" => "oiler",
        "Fourier" => "foor ee ay",
        "Gauss" => "gauss",
        _ => return None,
    })
}

fn function_word(word: &str) -> Option<&'static str> {
    Some(match word {
        "sin" => "sine",
        "cos" => "cosine",
        "tan" => "tangent",
        "log" => "log",
        "ln" => "natural log",
        "exp" => "exponential",
        "lim" => "limit",
        "ℏ" => "h bar",
        "ℎ" => "h",
        "ⅆ" => "differential",
        _ => return None,
    })
}

fn sign_word(op: &str) -> Option<&'static str> {
    Some(match op {
        "+" => "plus",
        "-" | "−" => "minus",
        "=" => "equals",
        "<" => "less than",
        ">" => "greater than",
        "≤" => "less than or equal to",
        "≥" => "greater than or equal to",
        "≠" => "not equal to",
        "±" => "plus or minus",
        "∓" => "minus or plus",
        _ => return None,
    })
}

fn is_valid_number(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut parts = s.split('.');
    let int_part = parts.next().unwrap_or("");
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if let Some(frac_part) = parts.next()
        && (frac_part.is_empty() || !frac_part.bytes().all(|b| b.is_ascii_digit())) {
            return false;
        }
    parts.next().is_none()
}

fn is_allowed_attr(name: &str) -> bool {
    matches!(
        name,
        "mathvariant" | "linethickness" | "encoding" | "accent" | "display" | "width"
    )
}

#[derive(Debug, Clone)]
struct MNode {
    tag: String,
    text: String,
    attrs: Vec<(String, String)>,
    children: Vec<MNode>,
}

impl MNode {
    fn elem(tag: &str, text: &str, children: Vec<MNode>) -> Self {
        Self {
            tag: tag.to_string(),
            text: text.to_string(),
            attrs: Vec::new(),
            children,
        }
    }

    fn with_attr(mut self, k: &str, v: &str) -> Self {
        self.attrs.push((k.to_string(), v.to_string()));
        self
    }

    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn to_xml(&self) -> String {
        let mut out = String::new();
        self.write_xml(&mut out, true);
        out
    }

    fn write_xml(&self, out: &mut String, is_root: bool) {
        let _ = write!(out, "<{}", self.tag);
        if is_root && self.attr("xmlns").is_none() {
            let _ = write!(out, " xmlns=\"{MATH_NS}\"");
        }
        for (k, v) in &self.attrs {
            let _ = write!(out, " {k}=\"{}\"", escape_xml_attr(v));
        }
        if self.children.is_empty() && self.text.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        if !self.text.is_empty() {
            out.push_str(&escape_xml_text(&self.text));
        }
        for child in &self.children {
            child.write_xml(out, false);
        }
        let _ = write!(out, "</{}>", self.tag);
    }

    fn collect_signs(&self, out: &mut Vec<&'static str>) {
        if matches!(self.tag.as_str(), "mi" | "mo")
            && let Some(w) = sign_word(self.text.trim()) {
                out.push(w);
            }
        for child in &self.children {
            child.collect_signs(out);
        }
    }
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_xml_attr(s: &str) -> String {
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

fn tokenize_tex(source: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = source[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if ch == '\\' {
            let start = i;
            i += 1;
            if i < bytes.len() {
                let next = source[i..].chars().next().unwrap();
                if next.is_ascii_alphabetic() {
                    while i < bytes.len() && source.as_bytes()[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    tokens.push(&source[start..i]);
                } else {
                    i += next.len_utf8();
                    tokens.push(&source[start..i]);
                }
            } else {
                tokens.push(&source[start..i]);
            }
        } else {
            let start = i;
            i += ch.len_utf8();
            tokens.push(&source[start..i]);
        }
    }
    tokens
}

struct TexParser<'a> {
    tokens: Vec<&'a str>,
    pos: usize,
}

impl<'a> TexParser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            tokens: tokenize_tex(source),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.pos).copied()
    }

    fn pop(&mut self) -> Result<&'a str, ()> {
        let tok = *self.tokens.get(self.pos).ok_or(())?;
        self.pos += 1;
        Ok(tok)
    }

    fn row(&mut self, depth: usize) -> Result<MNode, ()> {
        if depth > MAX_DEPTH {
            return Err(());
        }
        let mut children = Vec::new();
        while let Some(tok) = self.peek() {
            if tok == "}" {
                break;
            }
            if matches!(
                tok,
                r"\," | r"\;" | r"\!" | r"\ " | r"\quad" | r"\qquad" | r"\left" | r"\right"
            ) {
                self.pop()?;
                continue;
            }
            let mut base = if tok.len() == 1 && tok.as_bytes()[0].is_ascii_digit() {
                let mut digits = self.pop()?.to_string();
                while let Some(nt) = self.peek() {
                    if (nt.len() == 1 && nt.as_bytes()[0].is_ascii_digit())
                        || (nt == "." && !digits.contains('.'))
                    {
                        digits.push_str(self.pop()?);
                    } else {
                        break;
                    }
                }
                MNode::elem("mn", &digits, Vec::new())
            } else {
                self.atom(depth + 1)?
            };

            if self.peek() == Some(r"\limits")
                && matches!(base.text.as_str(), "∫" | "∑" | "∏")
            {
                self.pop()?;
            }

            let mut sub: Option<MNode> = None;
            let mut sup: Option<MNode> = None;
            while let Some(marker) = self.peek() {
                if marker != "_" && marker != "^" {
                    break;
                }
                self.pop()?;
                if marker == "_" {
                    if sub.is_some() {
                        return Err(());
                    }
                    sub = Some(self.atom(depth + 1)?);
                } else {
                    if sup.is_some() {
                        return Err(());
                    }
                    sup = Some(self.atom(depth + 1)?);
                }
            }
            base = match (sub, sup) {
                (Some(s), Some(p)) => MNode::elem("msubsup", "", vec![base, s, p]),
                (Some(s), None) => MNode::elem("msub", "", vec![base, s]),
                (None, Some(p)) => MNode::elem("msup", "", vec![base, p]),
                (None, None) => base,
            };
            children.push(base);
        }
        if children.is_empty() {
            return Err(());
        }
        if children.len() == 1 {
            Ok(children.remove(0))
        } else {
            Ok(MNode::elem("mrow", "", children))
        }
    }

    fn atom(&mut self, depth: usize) -> Result<MNode, ()> {
        if depth > MAX_DEPTH {
            return Err(());
        }
        let mut token = self.pop()?;
        if token == "{" {
            let value = self.row(depth + 1)?;
            if self.pop()? != "}" {
                return Err(());
            }
            return Ok(value);
        }
        if matches!(token, r"\frac" | r"\dfrac" | r"\tfrac") {
            let num = self.atom(depth + 1)?;
            let den = self.atom(depth + 1)?;
            return Ok(MNode::elem("mfrac", "", vec![num, den]));
        }
        if token == r"\sqrt" {
            if self.peek() == Some("[") {
                return Err(());
            }
            let inner = self.atom(depth + 1)?;
            return Ok(MNode::elem("msqrt", "", vec![inner]));
        }
        if matches!(token, r"\vec" | r"\overrightarrow") {
            let inner = self.atom(depth + 1)?;
            return Ok(MNode::elem(
                "mover",
                "",
                vec![inner, MNode::elem("mo", "→", Vec::new())],
            ));
        }
        if matches!(token, r"\bra" | r"\ket") {
            let (left, right) = if token == r"\bra" {
                ("⟨", "|")
            } else {
                ("|", "⟩")
            };
            let inner = self.atom(depth + 1)?;
            return Ok(MNode::elem(
                "mrow",
                "",
                vec![
                    MNode::elem("mo", left, Vec::new()),
                    inner,
                    MNode::elem("mo", right, Vec::new()),
                ],
            ));
        }
        if matches!(token, r"\mathrm" | r"\text" | r"\unit" | r"\si") {
            if self.pop()? != "{" {
                return Err(());
            }
            let mut word = String::new();
            while let Some(t) = self.peek() {
                if !t.is_empty() && t.chars().all(char::is_alphabetic) {
                    word.push_str(self.pop()?);
                } else {
                    break;
                }
            }
            if self.peek() == Some("}")
                && (proper_name(&word).is_some() || unit_word(&word).is_some() || word == "d")
            {
                self.pop()?;
                return Ok(MNode::elem("mi", &word, Vec::new()).with_attr("mathvariant", "normal"));
            }
            if token == r"\text" || unit_word(&word).is_none() {
                return Err(());
            }
            let mut children = vec![MNode::elem("mi", &word, Vec::new())];
            while self.peek() != Some("}") {
                let op = self.pop()?;
                if op == "^" && children.last().is_some_and(|n| n.tag == "mi") {
                    let base = children.pop().unwrap();
                    let exp = self.atom(depth + 1)?;
                    children.push(MNode::elem("msup", "", vec![base, exp]));
                } else if op == "/" || op == r"\cdot" {
                    let mut unit = String::new();
                    while let Some(t) = self.peek() {
                        if !t.is_empty() && t.chars().all(char::is_alphabetic) {
                            unit.push_str(self.pop()?);
                        } else {
                            break;
                        }
                    }
                    if unit_word(&unit).is_none() {
                        return Err(());
                    }
                    children.push(MNode::elem(
                        "mo",
                        if op == "/" { "/" } else { "⋅" },
                        Vec::new(),
                    ));
                    children.push(MNode::elem("mi", &unit, Vec::new()));
                } else {
                    return Err(());
                }
            }
            self.pop()?;
            return Ok(MNode::elem("mstyle", "", children).with_attr("mathvariant", "normal"));
        }
        if let Some(command) = token.strip_prefix('\\') {
            if function_word(command).is_some() {
                token = command;
            } else {
                token = command_symbol(command).ok_or(())?;
            }
        }
        if operator_word(token).is_some() {
            return Ok(MNode::elem("mo", token, Vec::new()));
        }
        if !token.is_empty() && token.chars().all(|c| c.is_ascii_digit()) {
            return Ok(MNode::elem("mn", token, Vec::new()));
        }
        if (!token.is_empty() && token.chars().all(char::is_alphabetic))
            || function_word(token).is_some()
        {
            return Ok(MNode::elem("mi", token, Vec::new()));
        }
        Err(())
    }
}

fn convert_xml_node(node: Node<'_, '_>, depth: usize) -> Result<MNode, ()> {
    if depth > MAX_DEPTH || !node.is_element() {
        return Err(());
    }
    let ns = node.tag_name().namespace();
    if ns.is_some() && ns != Some(MATH_NS) {
        return Err(());
    }
    let tag = node.tag_name().name().to_string();
    let mut attrs = Vec::new();
    for attr in node.attributes() {
        if is_allowed_attr(attr.name()) {
            attrs.push((attr.name().to_string(), attr.value().to_string()));
        }
    }
    let mut text = String::new();
    let mut children = Vec::new();
    let has_elem_children = node.children().any(|c| c.is_element());
    for child in node.children() {
        if child.is_element() {
            children.push(convert_xml_node(child, depth + 1)?);
        } else if child.is_text() {
            let t = child.text().unwrap_or("");
            if has_elem_children {
                if !t.trim().is_empty() {
                    // Reject mixed text around MathML elements.
                    return Err(());
                }
            } else {
                text.push_str(t);
            }
        }
    }
    Ok(MNode {
        tag,
        text,
        attrs,
        children,
    })
}

fn expression(block: &Block) -> Result<MNode, ()> {
    if !block.warning.is_empty() || block.kind != BlockKind::Equation {
        return Err(());
    }
    let lang = block
        .language
        .to_ascii_lowercase()
        .split('-')
        .next()
        .unwrap_or("")
        .to_string();
    if lang != "en" {
        return Err(());
    }
    if !block.mathml.is_empty() {
        if block.mathml.len() > MAX_MATHML_BYTES || block.mathml.contains("<!") {
            return Err(());
        }
        let doc = XmlDoc::parse(&block.mathml).map_err(|_| ())?;
        let root = doc.root_element();
        if root.tag_name().name() != "math" {
            return Err(());
        }
        let mut node = convert_xml_node(root, 0)?;
        node.attrs.retain(|(k, _)| k != "xmlns");
        node.attrs.push(("xmlns".to_string(), MATH_NS.to_string()));
        return Ok(node);
    }
    if block.tex.is_empty() || block.tex.len() > MAX_TEX_BYTES {
        return Err(());
    }
    let mut parser = TexParser::new(&block.tex);
    let body = parser.row(0)?;
    if parser.peek().is_some() {
        return Err(());
    }
    Ok(MNode::elem("math", "", vec![body]).with_attr("xmlns", MATH_NS))
}

fn identifier(word: &str, upright: bool) -> Result<String, ()> {
    if upright
        && let Some(u) = unit_word(word) {
            return Ok(u.to_string());
        }
    if let Some(n) = proper_name(word) {
        return Ok(n.to_string());
    }
    if let Some(f) = function_word(word) {
        return Ok(f.to_string());
    }
    let mut chars = word.chars();
    let ch = chars.next().ok_or(())?;
    if chars.next().is_some() {
        return Err(());
    }
    let lower = ch.to_lowercase().next().unwrap_or(ch);
    let is_ascii_letter = ch.is_ascii_alphabetic();
    let greek = greek_name(lower);
    if greek.is_none() && !is_ascii_letter {
        return Err(());
    }
    let prefix = if ch.is_uppercase() { "capital " } else { "" };
    if let Some(g) = greek {
        Ok(format!("{prefix}{g}"))
    } else {
        Ok(format!("{prefix}{lower}"))
    }
}

fn speak(node: &MNode, parent_upright: bool) -> Result<String, ()> {
    let tag = node.tag.as_str();
    let word = node.text.trim();
    let upright = node
        .attr("mathvariant")
        .map_or(parent_upright, |v| v == "normal");

    if matches!(tag, "mi" | "mn" | "mo" | "mtext") && node.children.is_empty() {
        if tag == "mn" && is_valid_number(word) {
            return Ok(word.to_string());
        }
        if matches!(tag, "mi" | "mtext") && operator_word(word).is_none() {
            return identifier(word, upright || tag == "mtext");
        }
        if matches!(tag, "mo" | "mi") {
            if upright && word == "/" {
                return Ok("per".to_string());
            }
            return operator_word(word).map(str::to_string).ok_or(());
        }
        return Err(());
    }

    if !word.is_empty() {
        return Err(());
    }
    if tag == "mspace" && node.children.is_empty() {
        return Ok(String::new());
    }
    if tag == "semantics"
        && !node.children.is_empty()
        && node.children[1..]
            .iter()
            .all(|c| c.tag == "annotation" && c.children.is_empty())
    {
        return speak(&node.children[0], upright);
    }
    if tag == "mover"
        && node.children.len() == 2
        && node.children[1].tag == "mo"
        && node.children[1].children.is_empty()
        && matches!(node.children[1].text.as_str(), "→" | "\u{20d7}")
    {
        return Ok(format!("vector {} end vector", speak(&node.children[0], upright)?));
    }

    let mut parts = Vec::with_capacity(node.children.len());
    for c in &node.children {
        parts.push(speak(c, upright)?);
    }

    if matches!(tag, "math" | "mrow" | "mstyle" | "msqrt") {
        let row = parts
            .iter()
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ")
            .replace("per seconds squared", "per second squared");
        if row.is_empty() {
            return Err(());
        }
        return if tag == "msqrt" {
            Ok(format!("start square root {row} end square root"))
        } else {
            Ok(row)
        };
    }

    if parts.iter().any(String::is_empty) {
        return Err(());
    }
    if tag == "mfrac"
        && parts.len() == 2
        && !matches!(node.attr("linethickness"), Some("0") | Some("0pt"))
    {
        return Ok(format!(
            "start fraction {} over {} end fraction",
            parts[0], parts[1]
        ));
    }
    if matches!(tag, "msubsup" | "munderover")
        && parts.len() == 3
        && matches!(parts[0].as_str(), "integral" | "sum" | "product")
    {
        return Ok(format!("{} from {} to {} of", parts[0], parts[1], parts[2]));
    }
    if matches!(tag, "msub" | "msup" | "msubsup")
        && parts.len() == if tag == "msubsup" { 3 } else { 2 }
    {
        let mut base = parts[0].clone();
        if node.children[0].tag == "mrow" && node.children[0].children.len() > 1 {
            base = format!("start group {base} end group");
        }
        if tag != "msup" {
            let _ = write!(base, " subscript {} end subscript", parts[1]);
        }
        if tag == "msup" && is_unit_value(&base) && matches!(parts.last().map(String::as_str), Some("2") | Some("3")) {
            let suffix = if parts.last().map(String::as_str) == Some("2") {
                " squared"
            } else {
                " cubed"
            };
            base.push_str(suffix);
            return Ok(base);
        }
        if tag != "msub" {
            let _ = write!(base, " superscript {} end superscript", parts.last().unwrap());
        }
        return Ok(base);
    }
    Err(())
}

/// Returns a safe, non-leaking warning message for an unverified equation block.
pub fn warning_text(block: &Block) -> String {
    let tail = block
        .location
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    let cleaned: String = tail
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '_' | ' ' | '.' | ',' | ':' | '#' | '-') {
                c
            } else {
                ' '
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(100).collect();
    let label = if truncated.is_empty() {
        "unknown location"
    } else {
        truncated.as_str()
    };
    format!("Equation at {label} could not be verified.")
}

/// Renders an equation block's structured notation to spoken English.
pub fn render(block: &Block, _context: &str) -> Reading {
    match expression(block).and_then(|root| {
        let spoken = speak(&root, false)?;
        Ok(Reading {
            text: spoken,
            mathml: root.to_xml(),
            warning: String::new(),
        })
    }) {
        Ok(reading) => reading,
        Err(()) => {
            let warning = warning_text(block);
            Reading {
                text: warning.clone(),
                mathml: String::new(),
                warning,
            }
        }
    }
}

fn find_sign_words(text: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len() {
        if i + 5 <= tokens.len()
            && tokens[i] == "less"
            && tokens[i + 1] == "than"
            && tokens[i + 2] == "or"
            && tokens[i + 3] == "equal"
            && tokens[i + 4] == "to"
        {
            found.push("less than or equal to");
            i += 5;
        } else if i + 5 <= tokens.len()
            && tokens[i] == "greater"
            && tokens[i + 1] == "than"
            && tokens[i + 2] == "or"
            && tokens[i + 3] == "equal"
            && tokens[i + 4] == "to"
        {
            found.push("greater than or equal to");
            i += 5;
        } else if i + 3 <= tokens.len()
            && tokens[i] == "not"
            && tokens[i + 1] == "equal"
            && tokens[i + 2] == "to"
        {
            found.push("not equal to");
            i += 3;
        } else if i + 3 <= tokens.len()
            && tokens[i] == "plus"
            && tokens[i + 1] == "or"
            && tokens[i + 2] == "minus"
        {
            found.push("plus or minus");
            i += 3;
        } else if i + 3 <= tokens.len()
            && tokens[i] == "minus"
            && tokens[i + 1] == "or"
            && tokens[i + 2] == "plus"
        {
            found.push("minus or plus");
            i += 3;
        } else if i + 2 <= tokens.len() && tokens[i] == "less" && tokens[i + 1] == "than" {
            found.push("less than");
            i += 2;
        } else if i + 2 <= tokens.len() && tokens[i] == "greater" && tokens[i + 1] == "than" {
            found.push("greater than");
            i += 2;
        } else if tokens[i] == "plus" {
            found.push("plus");
            i += 1;
        } else if tokens[i] == "minus" {
            found.push("minus");
            i += 1;
        } else if tokens[i] == "equals" {
            found.push("equals");
            i += 1;
        } else {
            i += 1;
        }
    }
    found
}

/// Checks exact script equality and independently verifies sign-polarity ordering against the AST.
pub fn script_matches(block: &Block, script: &str, context: &str) -> bool {
    let reading = render(block, context);
    if !reading.warning.is_empty() || reading.text != script {
        return false;
    }
    let Ok(root) = expression(block) else {
        return false;
    };
    let mut signs = Vec::new();
    root.collect_signs(&mut signs);
    signs == find_sign_words(script)
}

fn digit_word(token: &str) -> Option<&'static str> {
    Some(match token {
        "zero" => "0",
        "one" => "1",
        "two" => "2",
        "three" => "3",
        "four" => "4",
        "five" => "5",
        "six" => "6",
        "seven" => "7",
        "eight" => "8",
        "nine" => "9",
        _ => return None,
    })
}

fn transcript_tokens(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        let raw = if ch.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            chars[start..i].iter().collect::<String>()
        } else if ch.is_alphabetic() {
            let start = i;
            while i < chars.len() && chars[i].is_alphabetic() {
                i += 1;
            }
            chars[start..i].iter().collect::<String>()
        } else {
            i += 1;
            ch.to_string()
        };

        if matches!(raw.as_str(), "." | "," | "?" | "!" | ";" | ":") {
            continue;
        }
        if let Some(d) = digit_word(&raw) {
            out.push(d.to_string());
        } else if let Some(op) = operator_word(&raw) {
            out.push(op.to_string());
        } else {
            out.push(raw);
        }
    }
    out
}

/// Strictly compares an equation script against an ASR transcript without any WER threshold.
pub fn transcript_matches(script: &str, transcript: &str) -> bool {
    if script.is_empty() || transcript.is_empty() {
        return false;
    }
    let expected = transcript_tokens(script);
    !expected.is_empty() && expected == transcript_tokens(transcript)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eq_tex(tex: &str) -> Block {
        let mut b = Block::new("eq:1", BlockKind::Equation, "page 9, region 2", "private source");
        b.tex = tex.to_string();
        b
    }

    fn eq_mathml(mathml: &str) -> Block {
        let mut b = Block::new("eq:1", BlockKind::Equation, "page 9, region 2", "private source");
        b.mathml = mathml.to_string();
        b
    }

    fn check(tex: &str, expected: &str, wrong: &[&str]) -> Reading {
        let block = eq_tex(tex);
        let speech = render(&block, "");
        assert!(speech.warning.is_empty(), "unexpected warning for {tex}: {}", speech.warning);
        assert_eq!(speech.text, expected, "tex={tex}");
        assert!(script_matches(&block, expected, ""), "script_matches failed for {tex}");
        assert!(transcript_matches(expected, &format!("{}.", expected.to_uppercase())));
        for changed in wrong {
            assert!(!script_matches(&block, changed, ""), "should reject {changed}");
            assert!(!transcript_matches(expected, changed), "transcript should reject {changed}");
        }
        speech
    }

    #[test]
    fn opposites_and_polarity() {
        check("x < y", "x less than y", &["x greater than y"]);
        check("x > y", "x greater than y", &["x less than y"]);
        check(r"x \leq y", "x less than or equal to y", &["x less than y"]);
        check(r"x \ge y", "x greater than or equal to y", &["x less than or equal to y"]);
        check("x + y", "x plus y", &["x minus y"]);
        check("x - y", "x minus y", &["x plus y"]);
        check("x = y", "x equals y", &["x not equal to y"]);
        assert!(!transcript_matches("minus 2", "2"));
        assert!(!transcript_matches("2", "-2"));
        assert!(transcript_matches("x less than 2", "X less than two."));
        assert!(!transcript_matches("1.5", "15"));
    }

    #[test]
    fn structure_and_roundtrip() {
        let frac = check(
            r"\frac{a}{\frac{b}{c}}",
            "start fraction a over start fraction b over c end fraction end fraction",
            &["start fraction start fraction a over b end fraction over c end fraction"],
        );
        assert_eq!(render(&eq_mathml(&frac.mathml), "").text, frac.text);
        check(
            r"\int_0^1 x\,dx",
            "integral from 0 to 1 of x d x",
            &["integral from 1 to 0 of x d x"],
        );
        check("x^2", "x superscript 2 end superscript", &["x subscript 2 end subscript"]);
        check(
            r"T^{\mu}_{\nu}",
            "capital t subscript nu end subscript superscript mu end superscript",
            &["capital t subscript mu end subscript superscript nu end superscript"],
        );
        check(r"\vec{v}", "vector v end vector", &["v"]);
        check(
            r"\frac{\partial f}{\partial x}",
            "start fraction partial f over partial x end fraction",
            &["start fraction partial x over partial f end fraction"],
        );
        check(
            r"\langle\psi|\phi\rangle",
            "left angle psi vertical bar phi right angle",
            &[],
        );
        check(r"\ket{\psi}", "vertical bar psi right angle", &[]);
    }

    #[test]
    fn units_names_and_word_mathml() {
        check(
            r"9.8\,\mathrm{m/s^2}",
            "9.8 meters per second squared",
            &["9.8 meters per second cubed", "9.8 meters per second"],
        );
        check(r"\unit{kg\cdot m/s^2}", "kilograms dot meters per second squared", &[]);
        check(r"\hbar", "h bar", &[]);
        check(r"\text{Schrödinger}", "shroe ding er", &[]);
        check(r"m=3\,\mathrm{m}", "m equals 3 meters", &[]);

        let xml = r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><semantics><mrow>
            <msubsup><mo>∫</mo><mn>0</mn><mn>1</mn></msubsup><mi>x</mi><mspace width="0.167em"/>
            <mi>d</mi><mi>x</mi></mrow><annotation encoding="application/x-tex">ignore</annotation></semantics></math>"#;
        assert_eq!(render(&eq_mathml(xml), "").text, "integral from 0 to 1 of x d x");
    }

    #[test]
    fn rejects_unsafe_and_incomplete_inputs() {
        let mut with_warning = eq_tex("x");
        with_warning.warning = "secret".into();
        let mut french = eq_tex("x");
        french.language = "fr".into();
        for block in [
            eq_tex(r"\input{/etc/passwd}"),
            eq_tex(r"\def\foo{x}\foo"),
            eq_tex("x^"),
            with_warning,
            french,
            eq_tex("x^{2"),
            eq_mathml("<math><mi>x</mi> + <mi>y</mi></math>"),
            eq_mathml("<math><mfrac><mi>x</mi></mfrac></math>"),
            eq_mathml(r#"<!DOCTYPE math [<!ENTITY xx "x">]><math><mi>&xx;</mi></math>"#),
        ] {
            let speech = render(&block, "");
            assert!(!speech.warning.is_empty());
            assert_eq!(speech.text, warning_text(&block));
            assert!(speech.text.contains("page 9"));
            assert!(!speech.text.contains("secret"));
            assert!(!speech.text.contains("private"));
            assert!(!script_matches(&block, &speech.text, ""));
        }
    }
}

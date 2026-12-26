//! Pure-Rust strict allowlist HTML & MathML sanitizer for untrusted e-book content.
//!
//! Zero external dependencies; compiles identically on host (for unit tests) and
//! `wasm32-unknown-unknown`.

/// Sanitizes untrusted chapter / reader HTML using a strict tag and attribute allowlist.
///
/// - Drops dangerous elements together with their inner content (`script`, `style`,
///   `iframe`, `object`, `embed`, `applet`, `svg`, `foreignobject`, `math`, `template`,
///   `noscript`, `form`, `input`, `button`, `textarea`, `select`, `link`, `meta`, `base`).
/// - Drops HTML comments, declarations (`<!...>`), and processing instructions (`<?...?>`).
/// - Unwraps unknown elements while keeping escaped text content.
/// - Strips all `on*` event handlers, `style`, `srcdoc`, `formaction`, `xmlns`, and any
///   attribute not present on the allowlist.
/// - Strictly validates `a[href]` and `img[src]` after HTML entity decoding and
///   ASCII control/whitespace stripping.
pub fn sanitize_reader_html(input: &str) -> String {
    sanitize_with_policy(input, Policy::Reader)
}

/// Sanitizes untrusted MathML presentation markup using a strict allowlist.
///
/// - Allows only presentation MathML elements (`math`, `mi`, `mn`, `mo`, `ms`, `mtext`,
///   `mrow`, `mfrac`, `msup`, `msub`, `msubsup`, `munder`, `mover`, `munderover`,
///   `msqrt`, `mroot`, `mtable`, `mtr`, `mtd`, `mspace`, `mpadded`, `menclose`,
///   `mfenced`, `mstyle`, `mphantom`, `semantics`).
/// - Drops `annotation-xml`, `script`, `style`, `textarea`, `foreignobject`, `svg`,
///   `iframe`, `object`, `applet`, `template`, `noscript`, `form`, `button`, `select`,
///   `input`, `link`, `meta`, `base`, and `embed` along with their inner content.
/// - Strips all `on*`, `href`, `xlink:href`, `actiontype`, `style`, `xmlns`, and any
///   non-allowlisted attribute.
pub fn sanitize_mathml_html(input: &str) -> String {
    sanitize_with_policy(input, Policy::MathMl)
}

/// Validates a URL for use in `href` or `src` sinks.
///
/// Returns a normalized, safe URL string if allowed, or `None` if the scheme is
/// dangerous (`javascript:`, `vbscript:`, `data:image/svg+xml`, `data:text/html`,
/// protocol-relative `//`, etc.).
pub fn sanitize_url(raw: &str, allow_data_image: bool) -> Option<String> {
    let decoded = decode_html_entities(raw);
    let trimmed = decoded.trim_matches(|c: char| c.is_ascii_control() || c.is_whitespace());
    if trimmed.is_empty() {
        return None;
    }

    // Build a normalized copy with all ASCII whitespace and control characters removed
    // to defeat scheme obfuscation such as `java\tscript:` or `  \njavascript:`.
    let compact: String = trimmed
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_whitespace())
        .collect();
    let lower = compact.to_ascii_lowercase();

    // Fragment-only links are safe for href (not useful for img src, still harmless).
    if trimmed.starts_with('#') {
        return (!allow_data_image).then(|| trimmed.to_string());
    }

    // Reject protocol-relative URLs (`//evil.example/...`) and backslash variants.
    if compact.starts_with("//") || compact.starts_with("\\\\") || compact.starts_with("/\\") {
        return None;
    }

    // Root-relative paths (`/api/books/...`).
    if trimmed.starts_with('/') {
        return Some(trimmed.to_string());
    }

    // Explicit `data:` handling (images only, strictly raster/modern base64 allowlist).
    if lower.starts_with("data:") {
        if !allow_data_image {
            return None;
        }
        return is_safe_data_image_uri(&compact).then(|| compact);
    }

    // Check for an explicit scheme (any `:` appearing before `/`, `?`, or `#`).
    let first_delim = lower
        .find(['/', '?', '#'])
        .unwrap_or(lower.len());
    if let Some(colon_pos) = lower[..first_delim].find(':') {
        let scheme = &lower[..colon_pos];
        return match scheme {
            "http" | "https" if lower[colon_pos + 1..].starts_with("//") => {
                Some(trimmed.to_string())
            }
            "mailto" if !allow_data_image => Some(trimmed.to_string()),
            _ => None,
        };
    }

    // Relative path without scheme.
    Some(trimmed.to_string())
}

fn is_safe_data_image_uri(compact: &str) -> bool {
    let lower = compact.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("data:image/") else {
        return false;
    };
    let Some((mime_and_enc, payload)) = rest.split_once(',') else {
        return false;
    };
    let allowed_prefix = matches!(
        mime_and_enc,
        "png;base64"
            | "jpeg;base64"
            | "jpg;base64"
            | "gif;base64"
            | "webp;base64"
            | "avif;base64"
    );
    if !allowed_prefix || payload.is_empty() {
        return false;
    }
    payload
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Policy {
    Reader,
    MathMl,
}

fn is_allowed_tag(policy: Policy, tag: &str) -> bool {
    match policy {
        Policy::Reader => matches!(
            tag,
            "p" | "div"
                | "span"
                | "br"
                | "hr"
                | "em"
                | "i"
                | "strong"
                | "b"
                | "u"
                | "s"
                | "small"
                | "mark"
                | "sup"
                | "sub"
                | "cite"
                | "q"
                | "blockquote"
                | "code"
                | "pre"
                | "kbd"
                | "samp"
                | "abbr"
                | "ruby"
                | "rt"
                | "rp"
                | "rb"
                | "rtc"
                | "bdi"
                | "bdo"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "ul"
                | "ol"
                | "li"
                | "dl"
                | "dt"
                | "dd"
                | "table"
                | "thead"
                | "tbody"
                | "tfoot"
                | "tr"
                | "th"
                | "td"
                | "caption"
                | "figure"
                | "figcaption"
                | "a"
                | "img"
        ),
        Policy::MathMl => matches!(
            tag,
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
                | "munder"
                | "mover"
                | "munderover"
                | "msqrt"
                | "mroot"
                | "mtable"
                | "mtr"
                | "mtd"
                | "mspace"
                | "mpadded"
                | "menclose"
                | "mfenced"
                | "mstyle"
                | "mphantom"
                | "semantics"
        ),
    }
}

fn is_void_allowed_tag(policy: Policy, tag: &str) -> bool {
    match policy {
        Policy::Reader => matches!(tag, "br" | "hr" | "img"),
        Policy::MathMl => tag == "mspace",
    }
}

fn is_drop_container_tag(policy: Policy, tag: &str) -> bool {
    let common = matches!(
        tag,
        "script"
            | "style"
            | "iframe"
            | "object"
            | "applet"
            | "svg"
            | "foreignobject"
            | "template"
            | "noscript"
            | "form"
            | "button"
            | "textarea"
            | "select"
    );
    if common {
        return true;
    }
    match policy {
        Policy::Reader => tag == "math",
        Policy::MathMl => tag == "annotation-xml",
    }
}

fn is_drop_void_tag(tag: &str) -> bool {
    matches!(tag, "embed" | "input" | "link" | "meta" | "base")
}

fn is_raw_text_drop_tag(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "textarea")
}

fn sanitize_with_policy(input: &str, policy: Policy) -> String {
    let mut out = String::with_capacity(input.len());
    let mut drop_stack: Vec<String> = Vec::new();
    let mut open_stack: Vec<String> = Vec::new();
    let bytes = input.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        // Inside raw-text drop elements (script, style, textarea), skip everything
        // until the matching closing tag.
        if let Some(raw_tag) = drop_stack.last().filter(|t| is_raw_text_drop_tag(t)) {
            if let Some(end_pos) = find_raw_close_tag(input, pos, raw_tag) {
                pos = end_pos;
                drop_stack.pop();
                continue;
            }
            break;
        }

        let Some(rel_lt) = input[pos..].find('<') else {
            if drop_stack.is_empty() {
                push_escaped_text(&mut out, &input[pos..]);
            }
            break;
        };

        let lt_pos = pos + rel_lt;
        if lt_pos > pos && drop_stack.is_empty() {
            push_escaped_text(&mut out, &input[pos..lt_pos]);
        }

        let after_lt = &input[lt_pos + 1..];

        // Comments: <!-- ... -->
        if after_lt.starts_with("!--") {
            if let Some(end_rel) = after_lt[3..].find("-->") {
                pos = lt_pos + 1 + 3 + end_rel + 3;
            } else {
                break;
            }
            continue;
        }

        // Declarations / CDATA / processing instructions: <!...> or <?...>
        if after_lt.starts_with('!') || after_lt.starts_with('?') {
            if let Some(end_rel) = after_lt.find('>') {
                pos = lt_pos + 1 + end_rel + 1;
            } else {
                break;
            }
            continue;
        }

        // Closing tag: </name ...>
        if let Some(close_rest) = after_lt.strip_prefix('/') {
            let Some(name_start) = close_rest.as_bytes().first().copied() else {
                break;
            };
            if !name_start.is_ascii_alphabetic() {
                if drop_stack.is_empty() {
                    out.push_str("&lt;/");
                }
                pos = lt_pos + 2;
                continue;
            }
            let Some(gt_rel) = close_rest.find('>') else {
                break;
            };
            let raw_name = close_rest[..gt_rel]
                .split(|c: char| c.is_ascii_whitespace() || c == '/')
                .next()
                .unwrap_or("");
            let tag = raw_name.to_ascii_lowercase();
            pos = lt_pos + 2 + gt_rel + 1;

            if !drop_stack.is_empty() {
                if let Some(idx) = drop_stack.iter().rposition(|t| t == &tag) {
                    drop_stack.truncate(idx);
                }
                continue;
            }

            if is_allowed_tag(policy, &tag)
                && !is_void_allowed_tag(policy, &tag)
                && let Some(idx) = open_stack.iter().rposition(|t| t == &tag)
            {
                while open_stack.len() > idx {
                    let closing = open_stack.pop().unwrap_or_default();
                    out.push_str("</");
                    out.push_str(&closing);
                    out.push('>');
                }
            }
            continue;
        }

        // Bare `<` followed by non-tag character (e.g. "x < 3").
        let Some(&first_b) = after_lt.as_bytes().first() else {
            if drop_stack.is_empty() {
                out.push_str("&lt;");
            }
            break;
        };
        if !first_b.is_ascii_alphabetic() {
            if drop_stack.is_empty() {
                out.push_str("&lt;");
            }
            pos = lt_pos + 1;
            continue;
        }

        // Parse opening tag respecting quoted attribute values so `>` inside
        // `"..."` or `'...'` cannot prematurely terminate the tag.
        let Some((tag_end, tag_name, attrs, self_closing)) = parse_open_tag(input, lt_pos) else {
            // Unclosed tag at EOF: drop safely.
            break;
        };
        pos = tag_end;

        if is_drop_void_tag(&tag_name) {
            continue;
        }
        if is_drop_container_tag(policy, &tag_name) {
            if !self_closing {
                drop_stack.push(tag_name);
            }
            continue;
        }
        if !drop_stack.is_empty() {
            continue;
        }

        if !is_allowed_tag(policy, &tag_name) {
            // Unwrap unknown elements: drop tag, preserve inner text.
            continue;
        }

        let is_void = is_void_allowed_tag(policy, &tag_name);
        let safe_attrs = sanitize_attrs(policy, &tag_name, &attrs);
        out.push('<');
        out.push_str(&tag_name);
        out.push_str(&safe_attrs);
        if is_void && policy == Policy::MathMl {
            out.push_str("/>");
        } else if is_void {
            out.push('>');
        } else {
            out.push('>');
            open_stack.push(tag_name);
        }
    }

    // Balance any remaining unclosed allowlisted tags so markup cannot bleed out.
    while let Some(closing) = open_stack.pop() {
        out.push_str("</");
        out.push_str(&closing);
        out.push('>');
    }

    out
}

fn find_raw_close_tag(input: &str, start: usize, tag: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut i = start;
    while i + 2 + tag_bytes.len() < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 2 + tag_bytes.len()].eq_ignore_ascii_case(tag_bytes)
        {
            let mut j = i + 2 + tag_bytes.len();
            let valid_boundary = j < bytes.len()
                && matches!(
                    bytes[j],
                    b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'\x0C'
                );
            if valid_boundary {
                while j < bytes.len() && bytes[j] != b'>' {
                    j += 1;
                }
                if j < bytes.len() {
                    return Some(j + 1);
                }
                return None;
            }
        }
        i += 1;
    }
    None
}

fn parse_open_tag(
    input: &str,
    lt_pos: usize,
) -> Option<(usize, String, Vec<(String, Option<String>)>, bool)> {
    let bytes = input.as_bytes();
    let mut i = lt_pos + 1;

    // Tag name (ASCII alphanumeric, hyphen, colon).
    let name_start = i;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':')
    {
        i += 1;
    }
    if i == name_start {
        return None;
    }
    let tag_name = input[name_start..i].to_ascii_lowercase();

    let mut attrs: Vec<(String, Option<String>)> = Vec::new();
    let mut self_closing = false;

    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        if bytes[i] == b'>' {
            return Some((i + 1, tag_name, attrs, self_closing));
        }
        if bytes[i] == b'/' {
            self_closing = true;
            i += 1;
            continue;
        }

        // Attribute name (stops at whitespace, `=`, `>`, `/`).
        self_closing = false;
        let attr_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        if i == attr_start {
            i += 1;
            continue;
        }
        let attr_name = input[attr_start..i].to_ascii_lowercase();

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
                let quote = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                if i >= bytes.len() {
                    return None;
                }
                let s = input[v_start..i].to_string();
                i += 1;
                s
            } else {
                let v_start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && bytes[i] != b'>'
                {
                    i += 1;
                }
                // Handle trailing `/>` on unquoted attribute (e.g. `<svg onload=x/>`).
                let mut v_end = i;
                if v_end > v_start && bytes[v_end - 1] == b'/' && i < bytes.len() && bytes[i] == b'>' {
                    v_end -= 1;
                    self_closing = true;
                }
                input[v_start..v_end].to_string()
            };
            attrs.push((attr_name, Some(val)));
        } else {
            attrs.push((attr_name, None));
        }
    }
}

fn sanitize_attrs(
    policy: Policy,
    tag: &str,
    attrs: &[(String, Option<String>)],
) -> String {
    let mut out = String::new();
    let mut has_target_blank = false;
    let mut emitted_rel: Option<String> = None;
    let mut seen: Vec<&str> = Vec::new();

    for (name, val_opt) in attrs {
        if name.starts_with("on")
            || matches!(
                name.as_str(),
                "style" | "srcdoc" | "formaction" | "xmlns" | "actiontype"
            )
            || name.starts_with("xmlns:")
        {
            continue;
        }
        if seen.contains(&name.as_str()) {
            continue;
        }

        match policy {
            Policy::Reader => {
                let global_ok = matches!(
                    name.as_str(),
                    "class"
                        | "lang"
                        | "dir"
                        | "title"
                        | "id"
                        | "data-note-id"
                        | "data-passage-idx"
                        | "data-ref"
                        | "data-ann-id"
                        | "aria-label"
                        | "role"
                        | "tabindex"
                );
                let val = val_opt.as_deref().unwrap_or("");
                match (tag, name.as_str()) {
                    ("a", "href") => {
                        if let Some(safe) = sanitize_url(val, false) {
                            seen.push("href");
                            push_attr(&mut out, "href", &safe);
                        }
                    }
                    ("a", "target") => {
                        let dec = decode_html_entities(val);
                        let t = dec.trim().to_ascii_lowercase();
                        if t == "_blank" || t == "_self" {
                            if t == "_blank" {
                                has_target_blank = true;
                            }
                            seen.push("target");
                            push_attr(&mut out, "target", &t);
                        }
                    }
                    ("a", "rel") => {
                        let dec = decode_html_entities(val);
                        let safe_tokens: Vec<&str> = dec
                            .split_whitespace()
                            .filter(|tok| {
                                !tok.is_empty()
                                    && tok
                                        .bytes()
                                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                            })
                            .collect();
                        if !safe_tokens.is_empty() {
                            emitted_rel = Some(safe_tokens.join(" "));
                            seen.push("rel");
                        }
                    }
                    ("img", "src") => {
                        if let Some(safe) = sanitize_url(val, true) {
                            seen.push("src");
                            push_attr(&mut out, "src", &safe);
                        }
                    }
                    ("img", "alt") => {
                        seen.push("alt");
                        push_attr(&mut out, "alt", &decode_html_entities(val));
                    }
                    ("img", "width") | ("img", "height") => {
                        let dec = decode_html_entities(val);
                        let trimmed = dec.trim();
                        if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                            seen.push(name.as_str());
                            push_attr(&mut out, name, trimmed);
                        }
                    }
                    ("img", "loading") => {
                        let dec = decode_html_entities(val);
                        let t = dec.trim().to_ascii_lowercase();
                        if t == "lazy" || t == "eager" {
                            seen.push("loading");
                            push_attr(&mut out, "loading", &t);
                        }
                    }
                    ("ol", "start") => {
                        let dec = decode_html_entities(val);
                        let t = dec.trim();
                        if is_ascii_int(t) {
                            seen.push("start");
                            push_attr(&mut out, "start", t);
                        }
                    }
                    ("ol", "reversed") => {
                        seen.push("reversed");
                        out.push_str(" reversed=\"reversed\"");
                    }
                    ("td" | "th", "colspan" | "rowspan") => {
                        let dec = decode_html_entities(val);
                        let t = dec.trim();
                        if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) {
                            seen.push(name.as_str());
                            push_attr(&mut out, name, t);
                        }
                    }
                    ("td" | "th", "scope") => {
                        let dec = decode_html_entities(val);
                        let t = dec.trim().to_ascii_lowercase();
                        if matches!(t.as_str(), "row" | "col" | "rowgroup" | "colgroup") {
                            seen.push("scope");
                            push_attr(&mut out, "scope", &t);
                        }
                    }
                    (_, "tabindex") if global_ok => {
                        let dec = decode_html_entities(val);
                        let t = dec.trim();
                        if is_ascii_int(t) {
                            seen.push("tabindex");
                            push_attr(&mut out, "tabindex", t);
                        }
                    }
                    (_, "dir") if global_ok => {
                        let dec = decode_html_entities(val);
                        let t = dec.trim().to_ascii_lowercase();
                        if matches!(t.as_str(), "ltr" | "rtl" | "auto") {
                            seen.push("dir");
                            push_attr(&mut out, "dir", &t);
                        }
                    }
                    _ if global_ok => {
                        seen.push(name.as_str());
                        push_attr(&mut out, name, &decode_html_entities(val));
                    }
                    _ => {}
                }
            }
            Policy::MathMl => {
                let allowed = matches!(
                    name.as_str(),
                    "display"
                        | "mathvariant"
                        | "mathsize"
                        | "mathcolor"
                        | "mathbackground"
                        | "columnalign"
                        | "rowalign"
                        | "columnspacing"
                        | "rowspacing"
                        | "stretchy"
                        | "symmetric"
                        | "fence"
                        | "separator"
                        | "lspace"
                        | "rspace"
                        | "linethickness"
                        | "accent"
                        | "accentunder"
                        | "columnspan"
                        | "rowspan"
                        | "scriptlevel"
                        | "open"
                        | "close"
                        | "separators"
                        | "notation"
                        | "width"
                        | "height"
                        | "depth"
                        | "class"
                );
                if !allowed {
                    continue;
                }
                let dec = decode_html_entities(val_opt.as_deref().unwrap_or(""));
                let trimmed = dec.trim();
                if matches!(name.as_str(), "mathcolor" | "mathbackground") {
                    let lower = trimmed.to_ascii_lowercase();
                    if lower.contains("url(") || lower.contains(';') || lower.contains('{') {
                        continue;
                    }
                }
                seen.push(name.as_str());
                push_attr(&mut out, name, trimmed);
            }
        }
    }

    if tag == "a" {
        if has_target_blank {
            let mut rel = emitted_rel.unwrap_or_default();
            for req in ["noopener", "noreferrer"] {
                if !rel.split_whitespace().any(|t| t.eq_ignore_ascii_case(req)) {
                    if !rel.is_empty() {
                        rel.push(' ');
                    }
                    rel.push_str(req);
                }
            }
            push_attr(&mut out, "rel", &rel);
        } else if let Some(rel) = emitted_rel {
            push_attr(&mut out, "rel", &rel);
        }
    }

    out
}

fn is_ascii_int(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn push_attr(out: &mut String, name: &str, value: &str) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    push_escaped_attr(out, value);
    out.push('"');
}

fn push_escaped_attr(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

fn push_escaped_text(out: &mut String, s: &str) {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = s[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '&' => {
                if let Some(ent_len) = well_formed_entity_len(&s[i..]) {
                    out.push_str(&s[i..i + ent_len]);
                    i += ent_len;
                    continue;
                }
                out.push_str("&amp;");
            }
            c => out.push(c),
        }
        i += ch_len;
    }
}

fn well_formed_entity_len(s: &str) -> Option<usize> {
    let rest = s.strip_prefix('&')?;
    let semi = rest.find(';')?;
    if semi == 0 || semi > 16 {
        return None;
    }
    let body = &rest[..semi];
    let valid = if let Some(num) = body.strip_prefix('#') {
        if let Some(hex) = num.strip_prefix(['x', 'X']) {
            !hex.is_empty() && hex.len() <= 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
        } else {
            !num.is_empty() && num.len() <= 7 && num.bytes().all(|b| b.is_ascii_digit())
        }
    } else {
        body.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    valid.then_some(semi + 2)
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some((decoded, consumed)) = decode_one_entity(&s[i..])
        {
            out.push_str(&decoded);
            i += consumed;
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_one_entity(s: &str) -> Option<(String, usize)> {
    let rest = s.strip_prefix('&')?;
    if let Some(num) = rest.strip_prefix('#') {
        let (radix, digits_slice, prefix_len) = if let Some(h) = num.strip_prefix(['x', 'X']) {
            (16u32, h, 3usize)
        } else {
            (10u32, num, 2usize)
        };
        let len = digits_slice
            .bytes()
            .take_while(|b| {
                if radix == 16 {
                    b.is_ascii_hexdigit()
                } else {
                    b.is_ascii_digit()
                }
            })
            .count();
        if len == 0 || len > 8 {
            return None;
        }
        let code = u32::from_str_radix(&digits_slice[..len], radix).ok()?;
        let ch = char::from_u32(code)?;
        let has_semi = digits_slice.as_bytes().get(len) == Some(&b';');
        let consumed = prefix_len + len + usize::from(has_semi);
        return Some((ch.to_string(), consumed));
    }

    let semi = rest.find(';')?;
    if semi == 0 || semi > 16 {
        return None;
    }
    let name = &rest[..semi];
    let repl = match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00A0}",
        "colon" => ":",
        "tab" => "\t",
        "newline" => "\n",
        "sol" => "/",
        _ => return None,
    };
    Some((repl.to_string(), semi + 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_script_style_and_dangerous_containers() {
        let out = sanitize_reader_html("<p>Before</p><script>alert(1)</script><p>After</p>");
        assert_eq!(out, "<p>Before</p><p>After</p>");
        assert!(!out.contains("script"));
        assert!(!out.contains("alert"));

        let raw_script = sanitize_reader_html("<script>if (a < b && c > d) { alert(\"<svg>\"); }</script><p>ok</p>");
        assert_eq!(raw_script, "<p>ok</p>");

        let style = sanitize_reader_html("<style>body{background:url(javascript:alert(1))}</style><p>hi</p>");
        assert_eq!(style, "<p>hi</p>");

        let iframe = sanitize_reader_html("<iframe src=\"https://evil.test\">fallback</iframe><p>safe</p>");
        assert_eq!(iframe, "<p>safe</p>");

        let form = sanitize_reader_html("<form action=\"x\"><input type=\"text\"><button>Go</button></form><span>ok</span>");
        assert_eq!(form, "<span>ok</span>");

        let meta_link = sanitize_reader_html("<meta http-equiv=\"refresh\" content=\"0;url=javascript:alert(1)\"><link rel=\"stylesheet\" href=\"evil.css\"><base href=\"https://evil.test/\"><p>kept</p>");
        assert_eq!(meta_link, "<p>kept</p>");
    }

    #[test]
    fn strips_event_handlers_and_unsafe_attributes() {
        let img = sanitize_reader_html("<img src=\"x\" onerror=\"alert(1)\" onclick=alert(2) style=\"color:red\" alt=\"pic\">");
        assert_eq!(img, "<img src=\"x\" alt=\"pic\">");

        let unquoted = sanitize_reader_html("<img src=x onerror=alert(1)>");
        assert_eq!(unquoted, "<img src=\"x\">");
        assert!(!unquoted.to_ascii_lowercase().contains("onerror"));
    }

    #[test]
    fn drops_svg_and_foreignobject_xss() {
        let svg1 = sanitize_reader_html("<svg onload=alert(1)></svg><p>ok</p>");
        assert_eq!(svg1, "<p>ok</p>");

        let svg_self = sanitize_reader_html("<svg onload=alert(1)/><p>ok</p>");
        assert_eq!(svg_self, "<p>ok</p>");

        let svg2 = sanitize_reader_html(
            "<svg><foreignObject><script>alert(1)</script></foreignObject></svg><p>safe</p>",
        );
        assert_eq!(svg2, "<p>safe</p>");
        assert!(!svg2.to_ascii_lowercase().contains("svg"));
        assert!(!svg2.to_ascii_lowercase().contains("foreignobject"));
        assert!(!svg2.contains("alert"));
    }

    #[test]
    fn blocks_dangerous_url_schemes_including_obfuscated_and_entity_encoded() {
        let js1 = sanitize_reader_html("<a href=\"javascript:alert(1)\">click</a>");
        assert_eq!(js1, "<a>click</a>");

        let js2 = sanitize_reader_html("<a href=\"JaVaScRiPt:alert(1)\">click</a>");
        assert_eq!(js2, "<a>click</a>");

        let js3 = sanitize_reader_html("<a href=\"&#x6a;ava&#x09;script&#58;alert(1)\">click</a>");
        assert_eq!(js3, "<a>click</a>");

        let js4 = sanitize_reader_html("<a href=\"  \n\tjava&#10;script:alert(1)\">click</a>");
        assert_eq!(js4, "<a>click</a>");

        let js5 = sanitize_reader_html("<a href=\"javascript&colon;alert(1)\">click</a>");
        assert_eq!(js5, "<a>click</a>");

        let vb = sanitize_reader_html("<a href=\"vbscript:msgbox(1)\">click</a>");
        assert_eq!(vb, "<a>click</a>");

        let data_html = sanitize_reader_html("<a href=\"data:text/html,<script>alert(1)</script>\">click</a>");
        assert_eq!(data_html, "<a>click</a>");

        let proto_rel = sanitize_reader_html("<a href=\"//evil.example/phish\">click</a>");
        assert_eq!(proto_rel, "<a>click</a>");

        let svg_data_img = sanitize_reader_html(
            "<img src=\"data:image/svg+xml;base64,PHN2ZyBvbmxvYWQ9YWxlcnQoMSk+PC9zdmc+\" alt=\"bad\">",
        );
        assert_eq!(svg_data_img, "<img alt=\"bad\">");
        assert!(!svg_data_img.contains("svg+xml"));

        let safe_png = sanitize_reader_html(
            "<img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"ok\">",
        );
        assert_eq!(safe_png, "<img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"ok\">");
    }

    #[test]
    fn sanitizes_mathml_and_drops_annotation_xml_and_href() {
        let evil = sanitize_mathml_html(
            "<math><annotation-xml encoding=\"text/html\"><script>alert(1)</script></annotation-xml><mi>x</mi></math>",
        );
        assert_eq!(evil, "<math><mi>x</mi></math>");
        assert!(!evil.contains("annotation-xml"));
        assert!(!evil.contains("script"));
        assert!(!evil.contains("alert"));

        let href = sanitize_mathml_html(
            "<math><mi href=\"javascript:alert(1)\" xlink:href=\"javascript:alert(2)\" onclick=\"alert(3)\" style=\"color:red\">x</mi></math>",
        );
        assert_eq!(href, "<math><mi>x</mi></math>");

        let foreign = sanitize_mathml_html(
            "<math><foreignObject><svg onload=alert(1)><iframe src=x></iframe></svg></foreignObject><mn>2</mn></math>",
        );
        assert_eq!(foreign, "<math><mn>2</mn></math>");

        let valid = sanitize_mathml_html(
            "<math display=\"block\"><mfrac><mi>a</mi><mi>b</mi></mfrac></math>",
        );
        assert_eq!(
            valid,
            "<math display=\"block\"><mfrac><mi>a</mi><mi>b</mi></mfrac></math>"
        );
    }

    #[test]
    fn preserves_safe_reader_html_ruby_links_and_images() {
        assert_eq!(
            sanitize_reader_html("<ruby>漢<rt>かん</rt></ruby>"),
            "<ruby>漢<rt>かん</rt></ruby>"
        );
        assert_eq!(
            sanitize_reader_html("<p><em>hi</em> &mdash; A &amp; B &lt;3</p>"),
            "<p><em>hi</em> &mdash; A &amp; B &lt;3</p>"
        );
        assert_eq!(
            sanitize_reader_html("<a href=\"/api/books/1/assets/x\">link</a>"),
            "<a href=\"/api/books/1/assets/x\">link</a>"
        );
        assert_eq!(
            sanitize_reader_html("<a href=\"https://example.com\" target=\"_blank\">ext</a>"),
            "<a href=\"https://example.com\" target=\"_blank\" rel=\"noopener noreferrer\">ext</a>"
        );
        assert_eq!(
            sanitize_reader_html("<img src=\"/api/books/1/assets/img.png\" alt=\"ok\">"),
            "<img src=\"/api/books/1/assets/img.png\" alt=\"ok\">"
        );
        assert_eq!(
            sanitize_reader_html("<blink>unwrapped</blink>"),
            "unwrapped"
        );
        assert_eq!(
            sanitize_reader_html("<!-- comment --><p>visible</p>"),
            "<p>visible</p>"
        );
        assert_eq!(
            sanitize_reader_html("<math><mi>x</mi></math><p>after</p>"),
            "<p>after</p>"
        );
    }
}

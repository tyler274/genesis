//! Pure-Rust EPUB 2/3 parser (ZIP + OPF manifest/spine + NCX/NAV TOC + XHTML/MathML).

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::Path;

use zip::ZipArchive;

use crate::error::{FormatError, Result};
use crate::formats::comics::{MAX_ENTRY_BYTES, MAX_TOTAL_ARCHIVE_BYTES, read_zip_entry_budgeted};
use crate::ir::{CoverageStatus, Document, SourceItem};
use crate::markup::{
    Element, MarkupInput, collect_notices, markup_to_chapters, parse_markup, resolve_href,
};

#[derive(Debug, Clone)]
struct ManifestItem {
    href: String,
    media_type: String,
    properties: HashSet<String>,
}

fn read_zip_entry(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    total_read: &mut u64,
) -> Result<Vec<u8>> {
    read_zip_entry_budgeted(
        archive,
        name,
        MAX_ENTRY_BYTES,
        total_read,
        MAX_TOTAL_ARCHIVE_BYTES,
        "EPUB",
    )
}

fn check_encryption(archive: &mut ZipArchive<Cursor<&[u8]>>, total_read: &mut u64) -> Result<()> {
    let bytes = match read_zip_entry(archive, "META-INF/encryption.xml", total_read) {
        Ok(b) => b,
        Err(e @ FormatError::InvalidFormat(_)) => return Err(e),
        Err(_) => return Ok(()),
    };
    let xml = String::from_utf8_lossy(&bytes);
    let dom = parse_markup(&xml);
    let mut cipher_refs = Vec::new();
    dom.find_all("cipherreference", &mut cipher_refs);
    for cref in cipher_refs {
        let uri = cref.attr("uri").unwrap_or("");
        let lower = uri.to_ascii_lowercase();
        // Font obfuscation (.ttf/.otf/.woff/.woff2) is not DRM; content encryption is.
        if !lower.ends_with(".ttf")
            && !lower.ends_with(".otf")
            && !lower.ends_with(".woff")
            && !lower.ends_with(".woff2")
        {
            return Err(FormatError::EncryptedOrDrm(format!(
                "EPUB entry `{uri}` is encrypted in META-INF/encryption.xml"
            )));
        }
    }
    Ok(())
}

fn extract_nav_anchors(
    nav_doc: &Element,
    nav_path: &str,
    anchors: &mut HashMap<(String, String), String>,
) {
    let mut navs = Vec::new();
    nav_doc.find_all("nav", &mut navs);
    let toc_nav = navs
        .iter()
        .find(|n| {
            n.epub_type()
                .is_some_and(|t| t.split_whitespace().any(|w| w == "toc"))
        })
        .or_else(|| navs.first())
        .copied();
    let Some(nav) = toc_nav else {
        return;
    };
    let mut links = Vec::new();
    nav.find_all("a", &mut links);
    for link in links {
        let Some(href) = link.attr("href") else {
            continue;
        };
        let label = link.iter_text().split_whitespace().collect::<Vec<_>>().join(" ");
        if label.is_empty() {
            continue;
        }
        let (dest, frag) = resolve_href(nav_path, href);
        anchors.entry((dest, frag)).or_insert(label);
    }
}

fn extract_ncx_anchors(
    ncx_doc: &Element,
    ncx_path: &str,
    anchors: &mut HashMap<(String, String), String>,
) {
    let mut nav_points = Vec::new();
    ncx_doc.find_all("navpoint", &mut nav_points);
    for np in nav_points {
        // Direct children only so parent navPoint doesn't steal child text/content.
        let label = np
            .child_elements()
            .find(|e| e.local_name == "navlabel")
            .and_then(|nl| nl.find_first("text"))
            .map(|t| t.iter_text().split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        let src = np
            .child_elements()
            .find(|e| e.local_name == "content")
            .and_then(|c| c.attr("src"))
            .unwrap_or("");
        if !label.is_empty() && !src.is_empty() {
            let (dest, frag) = resolve_href(ncx_path, src);
            anchors.entry((dest, frag)).or_insert(label);
        }
    }
}

fn has_calibre_cover_meta(el: &Element, depth: usize) -> bool {
    if depth > 128 {
        return false;
    }
    if el.local_name.eq_ignore_ascii_case("meta")
        && el.attr("name") == Some("calibre:cover")
        && el.attr("content") == Some("true")
    {
        return true;
    }
    el.child_elements()
        .any(|c| has_calibre_cover_meta(c, depth + 1))
}

fn count_bodies<'a>(el: &'a Element, depth: usize, found: &mut Option<&'a Element>, count: &mut usize) {
    if depth > 128 || *count >= 2 {
        return;
    }
    if el.local_name.eq_ignore_ascii_case("body") {
        *count += 1;
        if found.is_none() {
            *found = Some(el);
        }
    }
    for c in el.child_elements() {
        count_bodies(c, depth + 1, found, count);
        if *count >= 2 {
            return;
        }
    }
}

/// Parses an EPUB 2/3 archive from raw bytes into a canonical [`Document`].
pub fn parse_epub_bytes(bytes: &[u8], source_name: &str) -> Result<Document> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| FormatError::Zip(format!("invalid EPUB archive `{source_name}`: {e}")))?;
    let mut total_read = 0u64;

    check_encryption(&mut archive, &mut total_read)?;

    let container_bytes = read_zip_entry(&mut archive, "META-INF/container.xml", &mut total_read)?;
    let container_xml = String::from_utf8_lossy(&container_bytes);
    let container_dom = parse_markup(&container_xml);
    let opf_path = container_dom
        .find_first("rootfile")
        .and_then(|rf| rf.attr("full-path"))
        .map(str::to_string)
        .ok_or_else(|| FormatError::InvalidFormat("missing rootfile full-path in container.xml".into()))?;

    let opf_bytes = read_zip_entry(&mut archive, &opf_path, &mut total_read)?;
    let opf_xml = String::from_utf8_lossy(&opf_bytes);
    let opf_dom = parse_markup(&opf_xml);

    let title = opf_dom
        .find_first("title")
        .map(|t| t.iter_text().split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| source_name.to_string());

    let mut creator_nodes = Vec::new();
    opf_dom.find_all("creator", &mut creator_nodes);
    let authors: Vec<String> = creator_nodes
        .into_iter()
        .map(|c| c.iter_text().split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect();

    let language = opf_dom
        .find_first("language")
        .map(|l| l.iter_text().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "en".to_string());

    let identifier = opf_dom
        .find_first("identifier")
        .map(|id| id.iter_text().trim().to_string())
        .unwrap_or_default();

    let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
    let mut nav_names: HashSet<String> = HashSet::new();
    let mut ncx_names: Vec<String> = Vec::new();
    let mut cover_image_item: Option<ManifestItem> = None;
    if let Some(man_el) = opf_dom.find_first("manifest") {
        let mut items = Vec::new();
        man_el.find_all("item", &mut items);
        for item in items {
            let Some(id) = item.attr("id") else {
                continue;
            };
            let Some(href) = item.attr("href") else {
                continue;
            };
            let (resolved, _) = resolve_href(&opf_path, href);
            let media_type = item.attr("media-type").unwrap_or("").to_ascii_lowercase();
            let props: HashSet<String> = item
                .attr("properties")
                .unwrap_or("")
                .split_whitespace()
                .map(str::to_ascii_lowercase)
                .collect();
            if props.contains("nav") {
                nav_names.insert(resolved.clone());
            }
            if media_type == "application/x-dtbncx+xml" {
                ncx_names.push(resolved.clone());
            }
            let mi = ManifestItem {
                href: resolved,
                media_type,
                properties: props,
            };
            if cover_image_item.is_none()
                && mi.properties.contains("cover-image")
                && mi.media_type.starts_with("image/")
            {
                cover_image_item = Some(mi.clone());
            }
            manifest.insert(id.to_string(), mi);
        }
    }

    // Fallback: `<meta name="cover" content="manifest-id"/>` (EPUB 2) or id/href containing "cover".
    if cover_image_item.is_none() {
        let mut metas = Vec::new();
        opf_dom.find_all("meta", &mut metas);
        for m in metas {
            if m.attr("name").is_some_and(|n| n.eq_ignore_ascii_case("cover"))
                && let Some(cid) = m.attr("content")
                    && let Some(mi) = manifest.get(cid)
                        && mi.media_type.starts_with("image/") {
                            cover_image_item = Some(mi.clone());
                            break;
                        }
        }
    }
    if cover_image_item.is_none() {
        cover_image_item = manifest
            .iter()
            .find(|(id, mi)| {
                mi.media_type.starts_with("image/")
                    && (id.to_ascii_lowercase().contains("cover")
                        || mi.href.to_ascii_lowercase().contains("cover"))
            })
            .map(|(_, mi)| mi.clone());
    }
    let cover_image = match cover_image_item {
        Some(mi) => match read_zip_entry(&mut archive, &mi.href, &mut total_read) {
            Ok(data) if !data.is_empty() => Some((mi.media_type, data)),
            Ok(_) => None,
            Err(e @ FormatError::InvalidFormat(_)) => return Err(e),
            Err(_) => None,
        },
        None => None,
    };

    // Guide cover references.
    let mut cover_names: HashSet<String> = HashSet::new();
    if let Some(guide) = opf_dom.find_first("guide") {
        let mut refs = Vec::new();
        guide.find_all("reference", &mut refs);
        for r in refs {
            if r.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("cover"))
                && let Some(href) = r.attr("href") {
                    let (resolved, _) = resolve_href(&opf_path, href);
                    cover_names.insert(resolved);
                }
        }
    }

    // TOC anchors: prefer EPUB 3 NAV, fall back to EPUB 2 NCX.
    let mut anchors: HashMap<(String, String), String> = HashMap::new();
    for nav_name in &nav_names {
        match read_zip_entry(&mut archive, nav_name, &mut total_read) {
            Ok(raw) => {
                let xml = String::from_utf8_lossy(&raw);
                let dom = parse_markup(&xml);
                extract_nav_anchors(&dom, nav_name, &mut anchors);
            }
            Err(e @ FormatError::InvalidFormat(_)) => return Err(e),
            Err(_) => {}
        }
    }
    if anchors.is_empty() {
        for ncx_name in &ncx_names {
            match read_zip_entry(&mut archive, ncx_name, &mut total_read) {
                Ok(raw) => {
                    let xml = String::from_utf8_lossy(&raw);
                    let dom = parse_markup(&xml);
                    extract_ncx_anchors(&dom, ncx_name, &mut anchors);
                }
                Err(e @ FormatError::InvalidFormat(_)) => return Err(e),
                Err(_) => {}
            }
        }
    }

    let archive_names: HashSet<String> = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().map(|e| e.name().to_string()))
        .collect();

    let mut inventory: Vec<SourceItem> = Vec::new();
    let mut inventory_slots: Vec<usize> = Vec::new();
    let mut docs: Vec<(String, MarkupInput)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Some(spine) = opf_dom.find_first("spine") {
        let mut itemrefs = Vec::new();
        spine.find_all("itemref", &mut itemrefs);
        for (idx, itemref) in itemrefs.into_iter().enumerate() {
            let idref = itemref.attr("idref").unwrap_or("");
            let manifest_item = manifest.get(idref);
            let location = manifest_item
                .map(|m| m.href.clone())
                .unwrap_or_else(|| {
                    format!(
                        "spine item {} ({})",
                        idx + 1,
                        if idref.is_empty() {
                            "missing idref"
                        } else {
                            idref
                        }
                    )
                });
            let is_nonlinear = itemref
                .attr("linear")
                .is_some_and(|l| l.eq_ignore_ascii_case("no"));
            let is_nav = manifest_item.is_some_and(|m| nav_names.contains(&m.href));
            if is_nonlinear || is_nav {
                inventory.push(SourceItem::new(
                    location,
                    CoverageStatus::Excluded,
                    if is_nav { "navigation" } else { "nonlinear" },
                ));
                continue;
            }
            let Some(mitem) = manifest_item else {
                inventory_slots.push(inventory.len());
                inventory.push(SourceItem::new(location.clone(), CoverageStatus::Unresolved, ""));
                docs.push((location, MarkupInput::Error("Missing spine document.".into())));
                continue;
            };
            if !archive_names.contains(&mitem.href) {
                inventory_slots.push(inventory.len());
                inventory.push(SourceItem::new(mitem.href.clone(), CoverageStatus::Unresolved, ""));
                docs.push((
                    mitem.href.clone(),
                    MarkupInput::Error("Missing spine document.".into()),
                ));
            } else if seen.contains(&mitem.href) {
                let loc = format!("{} (spine item {})", mitem.href, idx + 1);
                inventory_slots.push(inventory.len());
                inventory.push(SourceItem::new(loc.clone(), CoverageStatus::Unresolved, ""));
                docs.push((
                    loc,
                    MarkupInput::Error("Repeated linear document. Check the reading order.".into()),
                ));
            } else if !matches!(
                mitem.media_type.as_str(),
                "application/xhtml+xml" | "text/html"
            ) {
                inventory_slots.push(inventory.len());
                inventory.push(SourceItem::new(mitem.href.clone(), CoverageStatus::Unresolved, ""));
                docs.push((
                    mitem.href.clone(),
                    MarkupInput::Error("Non-text spine document. Check the original.".into()),
                ));
            } else {
                let raw = read_zip_entry(&mut archive, &mitem.href, &mut total_read)?;
                let text = String::from_utf8_lossy(&raw);
                let dom = parse_markup(&text);
                let mut first_body = None;
                let mut body_count = 0usize;
                count_bodies(&dom, 0, &mut first_body, &mut body_count);
                if body_count == 0 {
                    inventory_slots.push(inventory.len());
                    inventory.push(SourceItem::new(mitem.href.clone(), CoverageStatus::Unresolved, ""));
                    docs.push((
                        mitem.href.clone(),
                        MarkupInput::Error("Missing document body.".into()),
                    ));
                } else {
                    if body_count == 1
                        && let Some(body) = first_body
                        && (cover_names.contains(&mitem.href) || has_calibre_cover_meta(&dom, 0))
                        && !body.has_non_whitespace_text()
                    {
                        inventory.push(SourceItem::new(
                            mitem.href.clone(),
                            CoverageStatus::Excluded,
                            "cover",
                        ));
                        seen.insert(mitem.href.clone());
                        continue;
                    }
                    let _ = &mitem.properties;
                    inventory_slots.push(inventory.len());
                    inventory.push(SourceItem::new(mitem.href.clone(), CoverageStatus::Unresolved, ""));
                    docs.push((mitem.href.clone(), MarkupInput::Parsed(dom)));
                }
            }
            seen.insert(mitem.href.clone());
        }
    } else {
        return Err(FormatError::InvalidFormat("missing <spine> in OPF".into()));
    }

    let mut doc_inventory = Vec::with_capacity(docs.len());
    let chapters = markup_to_chapters(docs, &anchors, &language, &mut doc_inventory);
    for (slot, item) in inventory_slots.into_iter().zip(doc_inventory) {
        inventory[slot] = item;
    }
    let notices = collect_notices(&chapters);

    let mut doc = Document::new(title, "EPUB", chapters);
    doc.authors = authors;
    doc.language = language;
    doc.identifier = identifier;
    doc.inventory = inventory;
    doc.notices = notices;
    doc.cover_image = cover_image;
    Ok(doc)
}

/// Fast cover extraction from an EPUB archive without parsing XHTML spine documents.
pub fn extract_epub_cover(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).ok()?;
    let mut total_read = 0u64;
    let container_bytes =
        read_zip_entry(&mut archive, "META-INF/container.xml", &mut total_read).ok()?;
    let container_dom = parse_markup(&String::from_utf8_lossy(&container_bytes));
    let opf_path = container_dom
        .find_first("rootfile")
        .and_then(|rf| rf.attr("full-path"))
        .map(str::to_string)?;
    let opf_bytes = read_zip_entry(&mut archive, &opf_path, &mut total_read).ok()?;
    let opf_dom = parse_markup(&String::from_utf8_lossy(&opf_bytes));
    let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
    let mut candidate: Option<ManifestItem> = None;
    if let Some(man_el) = opf_dom.find_first("manifest") {
        let mut items = Vec::new();
        man_el.find_all("item", &mut items);
        for item in items {
            let (Some(id), Some(href)) = (item.attr("id"), item.attr("href")) else {
                continue;
            };
            let (resolved, _) = resolve_href(&opf_path, href);
            let media_type = item.attr("media-type").unwrap_or("").to_ascii_lowercase();
            let properties: HashSet<String> = item
                .attr("properties")
                .unwrap_or("")
                .split_whitespace()
                .map(str::to_ascii_lowercase)
                .collect();
            let mi = ManifestItem {
                href: resolved,
                media_type,
                properties,
            };
            if candidate.is_none()
                && mi.properties.contains("cover-image")
                && mi.media_type.starts_with("image/")
            {
                candidate = Some(mi.clone());
            }
            manifest.insert(id.to_string(), mi);
        }
    }
    if candidate.is_none() {
        let mut metas = Vec::new();
        opf_dom.find_all("meta", &mut metas);
        for m in metas {
            if m.attr("name").is_some_and(|n| n.eq_ignore_ascii_case("cover"))
                && let Some(cid) = m.attr("content")
                    && let Some(mi) = manifest.get(cid)
                        && mi.media_type.starts_with("image/") {
                            candidate = Some(mi.clone());
                            break;
                        }
        }
    }
    if candidate.is_none() {
        candidate = manifest
            .iter()
            .find(|(id, mi)| {
                mi.media_type.starts_with("image/")
                    && (id.to_ascii_lowercase().contains("cover")
                        || mi.href.to_ascii_lowercase().contains("cover"))
            })
            .map(|(_, mi)| mi.clone());
    }
    let mi = candidate?;
    let data = read_zip_entry(&mut archive, &mi.href, &mut total_read).ok()?;
    if data.is_empty() {
        return None;
    }
    Some((mi.media_type, data))
}

/// Parses an EPUB file from disk.
pub fn parse_epub_file(path: &Path) -> Result<Document> {
    let bytes = std::fs::read(path)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("book.epub");
    parse_epub_bytes(&bytes, name)
}

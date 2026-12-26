//! EPUB polish engine: updates OPF Dublin Core metadata, embeds cover images,
//! smartens punctuation, prunes unused CSS/images, manages metadata jackets,
//! adds/removes soft hyphens, and upgrades EPUB 2 packages to EPUB 3.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Write};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use roxmltree::Document as XmlDoc;
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::{FormatError, Result};
use crate::markup::escape_xml;
use crate::tweak_book::smarten_punctuation as smarten_text;

/// Partial metadata update applied by [`polish_epub_bytes`] / [`polish_epub_with_options`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EpubMetadataUpdate {
    pub title: Option<String>,
    pub authors: Option<Vec<String>>,
    pub subjects: Option<Vec<String>>,
    pub description: Option<String>,
    pub language: Option<String>,
    pub publisher: Option<String>,
    pub identifier: Option<String>,
}

/// Expanded polish options mirroring Calibre's Polish Books tool.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PolishOptions {
    #[serde(default)]
    pub metadata: Option<EpubMetadataUpdate>,
    #[serde(default)]
    pub cover_jpeg: Option<Vec<u8>>,
    #[serde(default)]
    pub smarten_punctuation: bool,
    #[serde(default)]
    pub remove_unused_css: bool,
    #[serde(default)]
    pub remove_unused_images: bool,
    #[serde(default)]
    pub insert_jacket: bool,
    #[serde(default)]
    pub remove_jacket: bool,
    #[serde(default)]
    pub add_soft_hyphens: bool,
    #[serde(default)]
    pub remove_soft_hyphens: bool,
    #[serde(default)]
    pub upgrade_epub3: bool,
}

/// Summary report returned by [`polish_epub_with_options`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolishReport {
    pub metadata_updated: bool,
    pub cover_embedded: bool,
    pub smartened_files: usize,
    pub removed_css_rules: usize,
    pub removed_images: Vec<String>,
    pub jacket_inserted: bool,
    pub jacket_removed: bool,
    pub soft_hyphens_added: usize,
    pub soft_hyphens_removed: usize,
    pub upgraded_epub3: bool,
}

/// Update OPF metadata fields and optionally embed a JPEG cover image inside an existing EPUB.
///
/// Guarantees:
/// - `mimetype` is written as the **first** ZIP entry using `Stored` (uncompressed) method.
/// - All non-OPF, non-cover archive entries are preserved verbatim.
/// - Both EPUB 3 (`properties="cover-image"`) and EPUB 2 (`<meta name="cover" .../>`) cover
///   markers are kept consistent when `cover_jpeg` is supplied.
pub fn polish_epub_bytes(
    epub: &[u8],
    metadata_update: &EpubMetadataUpdate,
    cover_jpeg: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let options = PolishOptions {
        metadata: Some(metadata_update.clone()),
        cover_jpeg: cover_jpeg.map(|b| b.to_vec()),
        ..Default::default()
    };
    let (bytes, _report) = polish_epub_with_options(epub, &options)?;
    Ok(bytes)
}

/// Apply the full set of [`PolishOptions`] to an EPUB archive in memory.
pub fn polish_epub_with_options(
    epub: &[u8],
    options: &PolishOptions,
) -> Result<(Vec<u8>, PolishReport)> {
    let mut archive = ZipArchive::new(Cursor::new(epub))
        .map_err(|e| FormatError::Zip(e.to_string()))?;

    let container_xml = read_entry_string(&mut archive, "META-INF/container.xml")?;
    let opf_path = find_opf_path(&container_xml)?;
    let opf_dir = parent_dir(&opf_path);

    let mimetype_bytes = read_entry_bytes(&mut archive, "mimetype")
        .unwrap_or_else(|_| b"application/epub+zip".to_vec());

    let mut entry_order: Vec<String> = Vec::new();
    let mut entries: HashMap<String, (Vec<u8>, CompressionMethod)> = HashMap::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        let name = entry.name().to_string();
        if name == "mimetype" || entry.is_dir() {
            continue;
        }
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut buf)?;
        entry_order.push(name.clone());
        entries.insert(name, (buf, entry.compression()));
    }

    let mut report = PolishReport::default();

    // 1. Metadata & cover embedding in OPF.
    let mut opf_xml = entries
        .get(&opf_path)
        .and_then(|(b, _)| String::from_utf8(b.clone()).ok())
        .ok_or_else(|| FormatError::Zip(format!("missing or non-UTF-8 OPF `{opf_path}`")))?;

    let empty_meta = EpubMetadataUpdate::default();
    let meta_ref = options.metadata.as_ref().unwrap_or(&empty_meta);
    let has_meta_change = options.metadata.is_some();
    if has_meta_change || options.cover_jpeg.is_some() {
        let (updated_opf, cover_entry_path) =
            update_opf_xml(&opf_xml, &opf_dir, meta_ref, options.cover_jpeg.is_some())?;
        opf_xml = updated_opf;
        if let (Some(bytes), Some(path)) = (options.cover_jpeg.as_ref(), cover_entry_path) {
            if !entries.contains_key(&path) {
                entry_order.push(path.clone());
            }
            entries.insert(path, (bytes.clone(), CompressionMethod::Deflated));
            report.cover_embedded = true;
        }
        report.metadata_updated = has_meta_change;
    }

    // 2. Remove existing jacket (also done before inserting a new one for idempotency).
    if options.remove_jacket || options.insert_jacket {
        let (updated_opf, removed_paths) = remove_jacket_from_opf(&opf_xml, &opf_dir, &entries)?;
        if !removed_paths.is_empty() {
            opf_xml = updated_opf;
            for path in removed_paths {
                entries.remove(&path);
                entry_order.retain(|p| p != &path);
            }
            report.jacket_removed = true;
        }
    }

    // 3. Insert new jacket page at start of spine.
    if options.insert_jacket {
        let jacket_href = choose_unique_href(&opf_dir, &entries, "jacket.xhtml");
        let jacket_zip_path = join_opf_path(&opf_dir, &jacket_href);
        let jacket_xhtml = build_jacket_xhtml(&opf_xml)?;
        let updated_opf = insert_jacket_into_opf(&opf_xml, &jacket_href)?;
        opf_xml = updated_opf;
        if !entries.contains_key(&jacket_zip_path) {
            entry_order.push(jacket_zip_path.clone());
        }
        entries.insert(
            jacket_zip_path,
            (jacket_xhtml.into_bytes(), CompressionMethod::Deflated),
        );
        report.jacket_inserted = true;
    }

    // 4. Text transformations across XHTML/HTML documents: soft hyphens & smart punctuation.
    if options.remove_soft_hyphens || options.add_soft_hyphens || options.smarten_punctuation {
        let doc_keys: Vec<String> = entry_order
            .iter()
            .filter(|k| is_xhtml_path(k))
            .cloned()
            .collect();
        for key in doc_keys {
            let Some((raw, comp)) = entries.get(&key).cloned() else {
                continue;
            };
            let Ok(text) = String::from_utf8(raw) else {
                continue;
            };
            let mut cur = text;
            let mut changed = false;

            if options.remove_soft_hyphens {
                let (next, count) = strip_soft_hyphens_xhtml(&cur);
                if count > 0 {
                    cur = next;
                    report.soft_hyphens_removed += count;
                    changed = true;
                }
            }
            if options.add_soft_hyphens {
                let (next, count) = insert_soft_hyphens_xhtml(&cur);
                if count > 0 {
                    cur = next;
                    report.soft_hyphens_added += count;
                    changed = true;
                }
            }
            if options.smarten_punctuation {
                let next = smarten_xhtml(&cur);
                if next != cur {
                    cur = next;
                    report.smartened_files += 1;
                    changed = true;
                }
            }

            if changed {
                entries.insert(key, (cur.into_bytes(), comp));
            }
        }
    }

    // 5. Remove unused images from manifest and archive (never removing covers).
    if options.remove_unused_images {
        let (updated_opf, removed) = remove_unused_images_from_epub(&opf_xml, &opf_dir, &entries)?;
        if !removed.is_empty() {
            opf_xml = updated_opf;
            for path in &removed {
                entries.remove(path);
                entry_order.retain(|p| p != path);
            }
            report.removed_images = removed;
        }
    }

    // 6. Remove unused CSS rules from stylesheet entries.
    if options.remove_unused_css {
        let usage = collect_markup_usage(&entries);
        let css_keys: Vec<String> = entry_order
            .iter()
            .filter(|k| k.to_ascii_lowercase().ends_with(".css"))
            .cloned()
            .collect();
        for key in css_keys {
            let Some((raw, comp)) = entries.get(&key).cloned() else {
                continue;
            };
            let Ok(css) = String::from_utf8(raw) else {
                continue;
            };
            let (pruned, removed_count) = prune_unused_css(&css, &usage);
            if removed_count > 0 {
                report.removed_css_rules += removed_count;
                entries.insert(key, (pruned.into_bytes(), comp));
            }
        }
    }

    // 7. Upgrade EPUB 2 package to EPUB 3 (version="3.0", dcterms:modified, nav.xhtml).
    if options.upgrade_epub3 {
        let (upgraded_opf, nav_opt, did_upgrade) = upgrade_opf_to_epub3(&opf_xml, &opf_dir, &entries)?;
        opf_xml = upgraded_opf;
        if let Some((nav_path, nav_content)) = nav_opt {
            if !entries.contains_key(&nav_path) {
                entry_order.push(nav_path.clone());
            }
            entries.insert(
                nav_path,
                (nav_content.into_bytes(), CompressionMethod::Deflated),
            );
        }
        report.upgraded_epub3 = did_upgrade;
    }

    // Commit updated OPF back into the entry map.
    entries.insert(opf_path.clone(), (opf_xml.into_bytes(), CompressionMethod::Deflated));
    if !entry_order.contains(&opf_path) {
        entry_order.push(opf_path);
    }

    // Write final ZIP archive with `mimetype` first and uncompressed.
    let mut out = Cursor::new(Vec::with_capacity(epub.len()));
    {
        let mut writer = ZipWriter::new(&mut out);
        writer
            .start_file(
                "mimetype",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        writer.write_all(&mimetype_bytes)?;

        let mut seen = HashSet::new();
        seen.insert("mimetype".to_string());
        for name in entry_order {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some((bytes, comp)) = entries.get(&name) {
                let opts = SimpleFileOptions::default().compression_method(*comp);
                writer
                    .start_file(&name, opts)
                    .map_err(|e| FormatError::Zip(e.to_string()))?;
                writer.write_all(bytes)?;
            }
        }

        writer
            .finish()
            .map_err(|e| FormatError::Zip(e.to_string()))?;
    }

    Ok((out.into_inner(), report))
}

fn read_entry_bytes<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Vec<u8>> {
    let mut entry = archive
        .by_name(name)
        .map_err(|e| FormatError::Zip(format!("missing EPUB entry `{name}`: {e}")))?;
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf)?;
    Ok(buf)
}

fn read_entry_string<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<String> {
    let bytes = read_entry_bytes(archive, name)?;
    String::from_utf8(bytes)
        .map_err(|e| FormatError::Xml(format!("EPUB entry `{name}` is not valid UTF-8: {e}")))
}

fn find_opf_path(container_xml: &str) -> Result<String> {
    let doc = XmlDoc::parse(container_xml)
        .map_err(|e| FormatError::Xml(format!("invalid container.xml: {e}")))?;
    doc.descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "rootfile")
        .and_then(|n| n.attribute("full-path"))
        .map(|s| s.to_string())
        .ok_or_else(|| FormatError::Xml("container.xml missing <rootfile full-path=...>".into()))
}

fn parent_dir(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(dir, _)| dir.to_string())
        .unwrap_or_default()
}

fn is_xhtml_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm")
}

fn update_opf_xml(
    opf_xml: &str,
    opf_dir: &str,
    update: &EpubMetadataUpdate,
    embed_cover: bool,
) -> Result<(String, Option<String>)> {
    let doc = XmlDoc::parse(opf_xml)
        .map_err(|e| FormatError::Xml(format!("invalid OPF XML: {e}")))?;

    let package = doc.root_element();
    let unique_id_attr = package.attribute("unique-identifier").map(str::to_string);

    let metadata_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "metadata")
        .ok_or_else(|| FormatError::Xml("OPF missing <metadata> element".into()))?;
    let manifest_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "manifest")
        .ok_or_else(|| FormatError::Xml("OPF missing <manifest> element".into()))?;

    let mut existing_cover_id = metadata_node
        .children()
        .find(|n| {
            n.is_element() && n.tag_name().name() == "meta" && n.attribute("name") == Some("cover")
        })
        .and_then(|n| n.attribute("content"))
        .map(str::to_string);

    let mut existing_cover_item_id: Option<String> = None;
    let mut existing_cover_href: Option<String> = None;
    for item in manifest_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
    {
        let props = item.attribute("properties").unwrap_or("");
        let id = item.attribute("id").unwrap_or("");
        if props.split_whitespace().any(|p| p == "cover-image")
            || existing_cover_id.as_deref() == Some(id)
        {
            existing_cover_item_id = Some(id.to_string());
            existing_cover_href = item.attribute("href").map(str::to_string);
            if existing_cover_id.is_none() {
                existing_cover_id = Some(id.to_string());
            }
            break;
        }
    }

    let (cover_id, cover_href, cover_zip_path, add_manifest_item, add_meta_cover) = if embed_cover {
        if let (Some(id), Some(href)) = (existing_cover_item_id, existing_cover_href) {
            let zip_path = join_opf_path(opf_dir, &href);
            let has_meta = metadata_node.children().any(|n| {
                n.is_element()
                    && n.tag_name().name() == "meta"
                    && n.attribute("name") == Some("cover")
            });
            (id, href, Some(zip_path), false, !has_meta)
        } else {
            let id = existing_cover_id.unwrap_or_else(|| "cover-image".to_string());
            let href = "cover.jpg".to_string();
            let zip_path = join_opf_path(opf_dir, &href);
            let has_meta = metadata_node.children().any(|n| {
                n.is_element()
                    && n.tag_name().name() == "meta"
                    && n.attribute("name") == Some("cover")
            });
            (id, href, Some(zip_path), true, !has_meta)
        }
    } else {
        (String::new(), String::new(), None, false, false)
    };

    let mut meta_children = Vec::new();
    let mut existing_id_attr: Option<String> = unique_id_attr;

    for child in metadata_node.children().filter(|n| n.is_element()) {
        let local = child.tag_name().name();
        let drop = match local {
            "title" => update.title.is_some(),
            "creator" => update.authors.is_some(),
            "subject" => update.subjects.is_some(),
            "description" => update.description.is_some(),
            "language" => update.language.is_some(),
            "publisher" => update.publisher.is_some(),
            "identifier"
                if update.identifier.is_some() => {
                    if existing_id_attr.is_none() {
                        existing_id_attr = child.attribute("id").map(str::to_string);
                    }
                    true
                }
            _ => false,
        };
        if !drop {
            meta_children.push(opf_xml[child.range()].to_string());
        }
    }

    if let Some(ref title) = update.title {
        meta_children.insert(0, format!("<dc:title>{}</dc:title>", escape_xml(title)));
    }
    if let Some(ref lang) = update.language {
        meta_children.push(format!("<dc:language>{}</dc:language>", escape_xml(lang)));
    }
    if let Some(ref ident) = update.identifier {
        let id_attr = existing_id_attr
            .as_deref()
            .map(|id| format!(" id=\"{}\"", escape_xml(id)))
            .unwrap_or_default();
        meta_children.insert(
            0,
            format!("<dc:identifier{id_attr}>{}</dc:identifier>", escape_xml(ident)),
        );
    }
    if let Some(ref authors) = update.authors {
        for author in authors {
            meta_children.push(format!("<dc:creator>{}</dc:creator>", escape_xml(author)));
        }
    }
    if let Some(ref subjects) = update.subjects {
        for subj in subjects {
            meta_children.push(format!("<dc:subject>{}</dc:subject>", escape_xml(subj)));
        }
    }
    if let Some(ref desc) = update.description {
        meta_children.push(format!(
            "<dc:description>{}</dc:description>",
            escape_xml(desc)
        ));
    }
    if let Some(ref pub_name) = update.publisher {
        meta_children.push(format!(
            "<dc:publisher>{}</dc:publisher>",
            escape_xml(pub_name)
        ));
    }
    if add_meta_cover {
        meta_children.push(format!(
            "<meta name=\"cover\" content=\"{}\"/>",
            escape_xml(&cover_id)
        ));
    }

    let meta_open_end = opf_xml[metadata_node.range().start..]
        .find('>')
        .map(|off| metadata_node.range().start + off + 1)
        .ok_or_else(|| FormatError::Xml("malformed <metadata> opening tag".into()))?;
    let meta_open = &opf_xml[metadata_node.range().start..meta_open_end];
    let new_metadata_block = format!(
        "{meta_open}\n    {}\n  </metadata>",
        meta_children.join("\n    ")
    );

    let mut manifest_edits: Option<(std::ops::Range<usize>, String)> = None;
    if embed_cover {
        let mut items = Vec::new();
        for item in manifest_node
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "item")
        {
            let id = item.attribute("id").unwrap_or("");
            if !add_manifest_item && id == cover_id {
                let raw = opf_xml[item.range()].to_string();
                let updated = ensure_cover_item_attrs(&raw, "image/jpeg");
                items.push(updated);
            } else {
                items.push(opf_xml[item.range()].to_string());
            }
        }
        if add_manifest_item {
            items.push(format!(
                "<item id=\"{}\" href=\"{}\" media-type=\"image/jpeg\" properties=\"cover-image\"/>",
                escape_xml(&cover_id),
                escape_xml(&cover_href),
            ));
        }
        let man_open_end = opf_xml[manifest_node.range().start..]
            .find('>')
            .map(|off| manifest_node.range().start + off + 1)
            .ok_or_else(|| FormatError::Xml("malformed <manifest> opening tag".into()))?;
        let man_open = &opf_xml[manifest_node.range().start..man_open_end];
        let new_manifest_block = format!("{man_open}\n    {}\n  </manifest>", items.join("\n    "));
        manifest_edits = Some((manifest_node.range(), new_manifest_block));
    }

    let mut edits = vec![(metadata_node.range(), new_metadata_block)];
    if let Some(m) = manifest_edits {
        edits.push(m);
    }
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));

    let mut result = opf_xml.to_string();
    for (range, replacement) in edits {
        result.replace_range(range, &replacement);
    }

    Ok((result, cover_zip_path))
}

fn ensure_cover_item_attrs(item_xml: &str, media_type: &str) -> String {
    let mut out = item_xml.to_string();
    if !out.contains("cover-image") {
        if let Some(pos) = out.find("properties=\"") {
            let insert_at = pos + "properties=\"".len();
            out.insert_str(insert_at, "cover-image ");
        } else if let Some(pos) = out.rfind("/>") {
            out.insert_str(pos, " properties=\"cover-image\"");
        } else if let Some(pos) = out.rfind('>') {
            out.insert_str(pos, " properties=\"cover-image\"");
        }
    }
    if out.contains("media-type=\"image/")
        && let Some(start) = out.find("media-type=\"")
    {
        let val_start = start + "media-type=\"".len();
        if let Some(rel_end) = out[val_start..].find('"') {
            out.replace_range(val_start..val_start + rel_end, media_type);
        }
    }
    out
}

fn join_opf_path(opf_dir: &str, href: &str) -> String {
    let clean = href.trim_start_matches("./");
    let combined = if opf_dir.is_empty() {
        clean.to_string()
    } else {
        format!("{opf_dir}/{clean}")
    };
    normalize_zip_path(&combined)
}

fn normalize_zip_path(raw: &str) -> String {
    let mut parts = Vec::new();
    let normalized = raw.replace('\\', "/");
    for seg in normalized.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

// ---------------------------------------------------------------------------
// Jacket insert / remove
// ---------------------------------------------------------------------------

fn choose_unique_href(
    opf_dir: &str,
    entries: &HashMap<String, (Vec<u8>, CompressionMethod)>,
    preferred: &str,
) -> String {
    let candidate = join_opf_path(opf_dir, preferred);
    if !entries.contains_key(&candidate) {
        return preferred.to_string();
    }
    for idx in 1..100 {
        let href = format!("calibre-jacket-{idx}.xhtml");
        if !entries.contains_key(&join_opf_path(opf_dir, &href)) {
            return href;
        }
    }
    preferred.to_string()
}

fn is_jacket_item(id: &str, href: &str, zip_path: &str, entries: &HashMap<String, (Vec<u8>, CompressionMethod)>) -> bool {
    let id_l = id.to_ascii_lowercase();
    let href_l = href.to_ascii_lowercase();
    if id_l == "calibre-jacket" || id_l == "jacket" || href_l.ends_with("jacket.xhtml") {
        return true;
    }
    if is_xhtml_path(zip_path)
        && let Some((raw, _)) = entries.get(zip_path)
        && let Ok(text) = std::str::from_utf8(raw)
    {
        return text.contains("data-calibre-jacket=\"true\"")
            || text.contains("name=\"calibre:content\" content=\"jacket\"");
    }
    false
}

fn remove_jacket_from_opf(
    opf_xml: &str,
    opf_dir: &str,
    entries: &HashMap<String, (Vec<u8>, CompressionMethod)>,
) -> Result<(String, Vec<String>)> {
    let doc = XmlDoc::parse(opf_xml)
        .map_err(|e| FormatError::Xml(format!("invalid OPF XML: {e}")))?;
    let manifest_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "manifest")
        .ok_or_else(|| FormatError::Xml("OPF missing <manifest> element".into()))?;
    let spine_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "spine");

    let mut removed_ids = HashSet::new();
    let mut removed_paths = Vec::new();
    let mut kept_items = Vec::new();

    for item in manifest_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
    {
        let id = item.attribute("id").unwrap_or("");
        let href = item.attribute("href").unwrap_or("");
        let zip_path = join_opf_path(opf_dir, href);
        if is_jacket_item(id, href, &zip_path, entries) {
            removed_ids.insert(id.to_string());
            removed_paths.push(zip_path);
        } else {
            kept_items.push(opf_xml[item.range()].to_string());
        }
    }

    if removed_ids.is_empty() {
        return Ok((opf_xml.to_string(), Vec::new()));
    }

    let mut edits = Vec::new();
    let man_open_end = opf_xml[manifest_node.range().start..]
        .find('>')
        .map(|off| manifest_node.range().start + off + 1)
        .ok_or_else(|| FormatError::Xml("malformed <manifest> opening tag".into()))?;
    let man_open = &opf_xml[manifest_node.range().start..man_open_end];
    edits.push((
        manifest_node.range(),
        format!("{man_open}\n    {}\n  </manifest>", kept_items.join("\n    ")),
    ));

    if let Some(spine) = spine_node {
        let kept_refs: Vec<String> = spine
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "itemref")
            .filter(|n| {
                let idref = n.attribute("idref").unwrap_or("");
                !removed_ids.contains(idref)
            })
            .map(|n| opf_xml[n.range()].to_string())
            .collect();
        let sp_open_end = opf_xml[spine.range().start..]
            .find('>')
            .map(|off| spine.range().start + off + 1)
            .ok_or_else(|| FormatError::Xml("malformed <spine> opening tag".into()))?;
        let sp_open = &opf_xml[spine.range().start..sp_open_end];
        edits.push((
            spine.range(),
            format!("{sp_open}\n    {}\n  </spine>", kept_refs.join("\n    ")),
        ));
    }

    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = opf_xml.to_string();
    for (range, replacement) in edits {
        out.replace_range(range, &replacement);
    }
    Ok((out, removed_paths))
}

fn build_jacket_xhtml(opf_xml: &str) -> Result<String> {
    let doc = XmlDoc::parse(opf_xml)
        .map_err(|e| FormatError::Xml(format!("invalid OPF XML: {e}")))?;
    let mut title = String::from("Untitled");
    let mut authors = Vec::new();
    let mut subjects = Vec::new();
    let mut publisher: Option<String> = None;
    let mut language: Option<String> = None;
    let mut description: Option<String> = None;
    let mut identifier: Option<String> = None;

    if let Some(meta) = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "metadata")
    {
        for child in meta.children().filter(|n| n.is_element()) {
            let text = child.text().unwrap_or("").trim();
            if text.is_empty() {
                continue;
            }
            match child.tag_name().name() {
                "title" => title = text.to_string(),
                "creator" => authors.push(text.to_string()),
                "subject" => subjects.push(text.to_string()),
                "publisher" => publisher = Some(text.to_string()),
                "language" => language = Some(text.to_string()),
                "description" => description = Some(text.to_string()),
                "identifier"
                    if identifier.is_none() => {
                        identifier = Some(text.to_string());
                    }
                _ => {}
            }
        }
    }

    let mut rows = String::new();
    if !authors.is_empty() {
        rows.push_str(&format!(
            "<p class=\"jacket-authors\"><strong>Authors:</strong> {}</p>\n",
            escape_xml(&authors.join(", "))
        ));
    }
    if let Some(p) = publisher {
        rows.push_str(&format!(
            "<p class=\"jacket-publisher\"><strong>Publisher:</strong> {}</p>\n",
            escape_xml(&p)
        ));
    }
    if let Some(l) = language {
        rows.push_str(&format!(
            "<p class=\"jacket-language\"><strong>Language:</strong> {}</p>\n",
            escape_xml(&l)
        ));
    }
    if let Some(id) = identifier {
        rows.push_str(&format!(
            "<p class=\"jacket-identifier\"><strong>Identifier:</strong> {}</p>\n",
            escape_xml(&id)
        ));
    }
    if !subjects.is_empty() {
        rows.push_str(&format!(
            "<p class=\"jacket-tags\"><strong>Tags:</strong> {}</p>\n",
            escape_xml(&subjects.join(", "))
        ));
    }
    if let Some(desc) = description {
        rows.push_str(&format!(
            "<div class=\"jacket-description\"><h2>Summary</h2><p>{}</p></div>\n",
            escape_xml(&desc)
        ));
    }

    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<html xmlns=\"http://www.w3.org/1999/xhtml\" data-calibre-jacket=\"true\">\n\
<head>\n\
  <title>{}</title>\n\
  <meta name=\"calibre:content\" content=\"jacket\"/>\n\
</head>\n\
<body class=\"calibre-jacket\">\n\
  <h1 class=\"jacket-title\">{}</h1>\n\
  {}\
</body>\n\
</html>\n",
        escape_xml(&title),
        escape_xml(&title),
        rows
    ))
}

fn insert_jacket_into_opf(opf_xml: &str, jacket_href: &str) -> Result<String> {
    let doc = XmlDoc::parse(opf_xml)
        .map_err(|e| FormatError::Xml(format!("invalid OPF XML: {e}")))?;
    let manifest_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "manifest")
        .ok_or_else(|| FormatError::Xml("OPF missing <manifest> element".into()))?;
    let spine_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "spine")
        .ok_or_else(|| FormatError::Xml("OPF missing <spine> element".into()))?;

    let mut items: Vec<String> = manifest_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
        .map(|n| opf_xml[n.range()].to_string())
        .collect();
    items.push(format!(
        "<item id=\"calibre-jacket\" href=\"{}\" media-type=\"application/xhtml+xml\"/>",
        escape_xml(jacket_href)
    ));
    let man_open_end = opf_xml[manifest_node.range().start..]
        .find('>')
        .map(|off| manifest_node.range().start + off + 1)
        .ok_or_else(|| FormatError::Xml("malformed <manifest> opening tag".into()))?;
    let man_open = &opf_xml[manifest_node.range().start..man_open_end];
    let new_manifest = format!("{man_open}\n    {}\n  </manifest>", items.join("\n    "));

    let mut refs: Vec<String> = spine_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "itemref")
        .map(|n| opf_xml[n.range()].to_string())
        .collect();
    refs.insert(0, "<itemref idref=\"calibre-jacket\"/>".to_string());
    let sp_open_end = opf_xml[spine_node.range().start..]
        .find('>')
        .map(|off| spine_node.range().start + off + 1)
        .ok_or_else(|| FormatError::Xml("malformed <spine> opening tag".into()))?;
    let sp_open = &opf_xml[spine_node.range().start..sp_open_end];
    let new_spine = format!("{sp_open}\n    {}\n  </spine>", refs.join("\n    "));

    let mut edits = vec![
        (manifest_node.range(), new_manifest),
        (spine_node.range(), new_spine),
    ];
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = opf_xml.to_string();
    for (range, replacement) in edits {
        out.replace_range(range, &replacement);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Smart punctuation & soft hyphens (skipping tags, <head>, <style>, <script>)
// ---------------------------------------------------------------------------

fn transform_xhtml_body_text<F>(input: &str, mut f: F) -> String
where
    F: FnMut(&str) -> String,
{
    let mut out = String::with_capacity(input.len() + 16);
    let mut pos = 0usize;
    let mut skip_tag: Option<&'static str> = None;

    while pos < input.len() {
        let rest = &input[pos..];
        if let Some(tag_start) = rest.find('<') {
            let text_chunk = &rest[..tag_start];
            if !text_chunk.is_empty() {
                if skip_tag.is_some() {
                    out.push_str(text_chunk);
                } else {
                    out.push_str(&f(text_chunk));
                }
            }
            let after_lt = &rest[tag_start..];
            let Some(tag_end_rel) = after_lt.find('>') else {
                out.push_str(after_lt);
                break;
            };
            let tag = &after_lt[..=tag_end_rel];
            out.push_str(tag);
            let tag_lower = tag.to_ascii_lowercase();
            if let Some(active) = skip_tag {
                let closing = format!("</{active}");
                if tag_lower.starts_with(&closing) {
                    skip_tag = None;
                }
            } else if !tag_lower.ends_with("/>") {
                for name in ["head", "style", "script"] {
                    let open_prefix = format!("<{name}");
                    if tag_lower.starts_with(&open_prefix)
                        && tag_lower
                            .as_bytes()
                            .get(open_prefix.len())
                            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>')
                    {
                        skip_tag = Some(name);
                        break;
                    }
                }
            }
            pos += tag_start + tag_end_rel + 1;
        } else {
            if skip_tag.is_some() {
                out.push_str(rest);
            } else {
                out.push_str(&f(rest));
            }
            break;
        }
    }
    out
}

fn smarten_xhtml(input: &str) -> String {
    transform_xhtml_body_text(input, smarten_text)
}

fn strip_soft_hyphens_xhtml(input: &str) -> (String, usize) {
    let mut removed = 0usize;
    let out = transform_xhtml_body_text(input, |chunk| {
        let mut buf = String::with_capacity(chunk.len());
        let mut i = 0;
        let bytes = chunk.as_bytes();
        while i < bytes.len() {
            let rest = &chunk[i..];
            if let Some(stripped) = rest.strip_prefix('\u{00AD}') {
                removed += 1;
                i += rest.len() - stripped.len();
                continue;
            }
            let rest_bytes = &bytes[i..];
            if rest_bytes.len() >= 5 && rest_bytes[..5].eq_ignore_ascii_case(b"&shy;") {
                removed += 1;
                i += 5;
                continue;
            }
            if rest_bytes.len() >= 6
                && (rest_bytes[..6].eq_ignore_ascii_case(b"&#173;")
                    || rest_bytes[..6].eq_ignore_ascii_case(b"&#xad;"))
            {
                removed += 1;
                i += 6;
                continue;
            }
            let ch = rest.chars().next().unwrap();
            buf.push(ch);
            i += ch.len_utf8();
        }
        buf
    });
    (out, removed)
}

fn insert_soft_hyphens_xhtml(input: &str) -> (String, usize) {
    let mut added = 0usize;
    let out = transform_xhtml_body_text(input, |chunk| {
        let mut buf = String::with_capacity(chunk.len() + 16);
        let mut chars = chunk.chars().peekable();
        while let Some(ch) = chars.next() {
            // Skip XML/HTML entities verbatim so we don't hyphenate inside &mdash; etc.
            if ch == '&' {
                buf.push(ch);
                for ent in chars.by_ref() {
                    buf.push(ent);
                    if ent == ';' || ent.is_whitespace() {
                        break;
                    }
                }
                continue;
            }
            if ch.is_ascii_alphabetic() {
                let mut word = String::new();
                word.push(ch);
                while let Some(&next) = chars.peek() {
                    if next.is_ascii_alphabetic() || next == '\u{00AD}' {
                        word.push(next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if word.contains('\u{00AD}') {
                    buf.push_str(&word);
                } else {
                    let (hyphenated, count) = hyphenate_word(&word);
                    added += count;
                    buf.push_str(&hyphenated);
                }
            } else {
                buf.push(ch);
            }
        }
        buf
    });
    (out, added)
}

fn is_vowel(b: u8) -> bool {
    matches!(b.to_ascii_lowercase(), b'a' | b'e' | b'i' | b'o' | b'u' | b'y')
}

/// Deterministic rule-based English soft-hyphenator for long words (>= 8 ASCII letters).
fn hyphenate_word(word: &str) -> (String, usize) {
    let bytes = word.as_bytes();
    if bytes.len() < 8 {
        return (word.to_string(), 0);
    }

    let mut breaks = Vec::new();
    let mut last_break = 0usize;
    let mut i = 3usize;
    while i + 3 <= bytes.len() {
        // Only place a hyphen at least 3 chars after the previous break.
        if i - last_break < 3 {
            i += 1;
            continue;
        }
        // VCCV split: e.g. "im-por-tant", "un-der-stand"
        let vccv = is_vowel(bytes[i - 2])
            && !is_vowel(bytes[i - 1])
            && !is_vowel(bytes[i])
            && is_vowel(bytes[i + 1]);
        // Suffix boundary split before common long suffixes.
        let suffix_here = ["tion", "sion", "ment", "ness", "able", "ible", "ing"]
            .iter()
            .any(|s| bytes[i..].len() >= s.len() && bytes[i..].eq_ignore_ascii_case(s.as_bytes()));
        if vccv || suffix_here {
            breaks.push(i);
            last_break = i;
            i += 3;
            continue;
        }
        i += 1;
    }

    if breaks.is_empty() {
        return (word.to_string(), 0);
    }

    let mut out = String::with_capacity(word.len() + breaks.len() * 2);
    let mut cursor = 0usize;
    for &b in &breaks {
        out.push_str(&word[cursor..b]);
        out.push('\u{00AD}');
        cursor = b;
    }
    out.push_str(&word[cursor..]);
    (out, breaks.len())
}

// ---------------------------------------------------------------------------
// Unused image removal
// ---------------------------------------------------------------------------

fn remove_unused_images_from_epub(
    opf_xml: &str,
    opf_dir: &str,
    entries: &HashMap<String, (Vec<u8>, CompressionMethod)>,
) -> Result<(String, Vec<String>)> {
    let doc = XmlDoc::parse(opf_xml)
        .map_err(|e| FormatError::Xml(format!("invalid OPF XML: {e}")))?;

    let metadata_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "metadata")
        .ok_or_else(|| FormatError::Xml("OPF missing <metadata> element".into()))?;
    let manifest_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "manifest")
        .ok_or_else(|| FormatError::Xml("OPF missing <manifest> element".into()))?;

    let meta_cover_id = metadata_node
        .children()
        .find(|n| {
            n.is_element() && n.tag_name().name() == "meta" && n.attribute("name") == Some("cover")
        })
        .and_then(|n| n.attribute("content"))
        .map(str::to_string);

    let mut corpus = String::new();
    for (name, (bytes, _)) in entries {
        let lower = name.to_ascii_lowercase();
        if (is_xhtml_path(&lower)
            || lower.ends_with(".css")
            || lower.ends_with(".svg")
            || lower.ends_with(".ncx"))
            && let Ok(s) = std::str::from_utf8(bytes) {
                corpus.push_str(s);
                corpus.push('\n');
            }
    }

    let mut kept_items = Vec::new();
    let mut removed_paths = Vec::new();

    for item in manifest_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
    {
        let id = item.attribute("id").unwrap_or("");
        let href = item.attribute("href").unwrap_or("");
        let media = item.attribute("media-type").unwrap_or("");
        let props = item.attribute("properties").unwrap_or("");
        let is_image = media.to_ascii_lowercase().starts_with("image/");
        let is_cover = props.split_whitespace().any(|p| p == "cover-image")
            || meta_cover_id.as_deref() == Some(id);

        if is_image && !is_cover {
            let zip_path = join_opf_path(opf_dir, href);
            let basename = zip_path.rsplit('/').next().unwrap_or(&zip_path);
            let href_clean = href.trim_start_matches("./");
            let referenced = corpus.contains(href_clean)
                || corpus.contains(&zip_path)
                || corpus.contains(basename);
            if !referenced {
                removed_paths.push(zip_path);
                continue;
            }
        }
        kept_items.push(opf_xml[item.range()].to_string());
    }

    if removed_paths.is_empty() {
        return Ok((opf_xml.to_string(), Vec::new()));
    }

    let man_open_end = opf_xml[manifest_node.range().start..]
        .find('>')
        .map(|off| manifest_node.range().start + off + 1)
        .ok_or_else(|| FormatError::Xml("malformed <manifest> opening tag".into()))?;
    let man_open = &opf_xml[manifest_node.range().start..man_open_end];
    let new_manifest = format!(
        "{man_open}\n    {}\n  </manifest>",
        kept_items.join("\n    ")
    );
    let mut out = opf_xml.to_string();
    out.replace_range(manifest_node.range(), &new_manifest);
    Ok((out, removed_paths))
}

// ---------------------------------------------------------------------------
// Unused CSS pruning
// ---------------------------------------------------------------------------

struct MarkupUsage {
    classes: HashSet<String>,
    ids: HashSet<String>,
    tags: HashSet<String>,
}

static MARKUP_CLASS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bclass\s*=\s*["']([^"']*)["']"#).expect("class regex"));
static MARKUP_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bid\s*=\s*["']([^"']*)["']"#).expect("id regex"));
static MARKUP_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<([A-Za-z][A-Za-z0-9_-]*)"#).expect("tag regex"));
static CSS_COMMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/").expect("css comment regex"));
static CSS_CLASS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.([A-Za-z_][A-Za-z0-9_-]*)").expect("css class regex"));
static CSS_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#([A-Za-z_][A-Za-z0-9_-]*)").expect("css id regex"));
static CSS_ELEM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[\s>+~])([A-Za-z][A-Za-z0-9_-]*)").expect("css elem regex"));
static CSS_ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\]").expect("css attr regex"));
static CSS_PSEUDO_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"::?[A-Za-z-]+(?:\([^)]*\))?").expect("css pseudo regex"));
static PKG_VER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"version\s*=\s*["'][^"']*["']"#).expect("package version regex"));

fn collect_markup_usage(entries: &HashMap<String, (Vec<u8>, CompressionMethod)>) -> MarkupUsage {
    let mut classes = HashSet::new();
    let mut ids = HashSet::new();
    let mut tags = HashSet::new();

    for (name, (bytes, _)) in entries {
        if !is_xhtml_path(name) && !name.to_ascii_lowercase().ends_with(".svg") {
            continue;
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            continue;
        };
        for cap in MARKUP_CLASS_RE.captures_iter(text) {
            for cls in cap[1].split_whitespace() {
                classes.insert(cls.to_string());
            }
        }
        for cap in MARKUP_ID_RE.captures_iter(text) {
            let id = cap[1].trim();
            if !id.is_empty() {
                ids.insert(id.to_string());
            }
        }
        for cap in MARKUP_TAG_RE.captures_iter(text) {
            tags.insert(cap[1].to_ascii_lowercase());
        }
    }

    MarkupUsage { classes, ids, tags }
}

fn prune_unused_css(css: &str, usage: &MarkupUsage) -> (String, usize) {
    // Strip CSS comments before scanning rule blocks.
    let clean = CSS_COMMENT_RE.replace_all(css, "");
    let mut out = String::with_capacity(clean.len());
    let mut removed = 0usize;
    let bytes = clean.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // Preserve standalone at-rules ending with `;` (e.g. `@charset`, `@import`, `@namespace`).
        if bytes[i] == b'@' {
            let start = i;
            let next_brace = clean[i..].find('{');
            let next_semi = clean[i..].find(';');
            if let Some(semi) = next_semi
                && next_brace.is_none_or(|b| semi < b)
            {
                let end = i + semi + 1;
                out.push_str(clean[start..end].trim());
                out.push('\n');
                i = end;
                continue;
            }
        }
        let Some(open_rel) = clean[i..].find('{') else {
            break;
        };
        let prelude = clean[i..i + open_rel].trim();
        let body_start = i + open_rel + 1;
        let mut depth = 1usize;
        let mut j = body_start;
        while j < bytes.len() && depth > 0 {
            match bytes[j] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        if depth != 0 {
            out.push_str(&clean[i..]);
            break;
        }
        let body = &clean[body_start..j - 1];
        if prelude.starts_with('@') {
            if prelude.to_ascii_lowercase().starts_with("@media") {
                let (inner, inner_removed) = prune_unused_css(body, usage);
                removed += inner_removed;
                if !inner.trim().is_empty() {
                    out.push_str(prelude);
                    out.push_str(" {\n");
                    out.push_str(&inner);
                    out.push_str("}\n");
                }
            } else {
                out.push_str(prelude);
                out.push_str(" {");
                out.push_str(body);
                out.push_str("}\n");
            }
        } else {
            let kept_selectors: Vec<&str> = prelude
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && selector_is_used(s, usage))
                .collect();
            if kept_selectors.is_empty() {
                removed += 1;
            } else {
                out.push_str(&kept_selectors.join(", "));
                out.push_str(" {");
                out.push_str(body);
                out.push_str("}\n");
            }
        }
        i = j;
    }

    (out, removed)
}

fn selector_is_used(selector: &str, usage: &MarkupUsage) -> bool {
    // Strip pseudo-classes/elements and attribute selectors so we inspect base tokens cleanly.
    let stripped = CSS_ATTR_RE.replace_all(selector, "");
    let stripped = CSS_PSEUDO_RE.replace_all(&stripped, "");
    let trimmed = stripped.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return true;
    }

    for cap in CSS_CLASS_RE.captures_iter(trimmed) {
        if !usage.classes.contains(&cap[1]) {
            return false;
        }
    }
    for cap in CSS_ID_RE.captures_iter(trimmed) {
        if !usage.ids.contains(&cap[1]) {
            return false;
        }
    }
    for cap in CSS_ELEM_RE.captures_iter(trimmed) {
        let tag = cap[1].to_ascii_lowercase();
        if !usage.tags.contains(&tag) {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// EPUB 2 -> EPUB 3 upgrade
// ---------------------------------------------------------------------------

fn current_utc_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

type UpgradedOpf = (String, Option<(String, String)>, bool);

fn upgrade_opf_to_epub3(
    opf_xml: &str,
    opf_dir: &str,
    entries: &HashMap<String, (Vec<u8>, CompressionMethod)>,
) -> Result<UpgradedOpf> {
    let doc = XmlDoc::parse(opf_xml)
        .map_err(|e| FormatError::Xml(format!("invalid OPF XML: {e}")))?;
    let pkg = doc.root_element();
    let current_ver = pkg.attribute("version").unwrap_or("2.0");

    let metadata_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "metadata")
        .ok_or_else(|| FormatError::Xml("OPF missing <metadata> element".into()))?;
    let manifest_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "manifest")
        .ok_or_else(|| FormatError::Xml("OPF missing <manifest> element".into()))?;
    let spine_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "spine");

    let has_modified = metadata_node.children().any(|n| {
        n.is_element()
            && n.tag_name().name() == "meta"
            && n.attribute("property") == Some("dcterms:modified")
    });
    let has_nav = manifest_node.children().any(|n| {
        n.is_element()
            && n.tag_name().name() == "item"
            && n.attribute("properties")
                .is_some_and(|p| p.split_whitespace().any(|tok| tok == "nav"))
    });

    if current_ver.starts_with('3') && has_modified && has_nav {
        return Ok((opf_xml.to_string(), None, false));
    }

    let mut edits = Vec::new();

    // Update <package ... version="3.0">
    let pkg_open_end = opf_xml[pkg.range().start..]
        .find('>')
        .map(|off| pkg.range().start + off + 1)
        .ok_or_else(|| FormatError::Xml("malformed <package> opening tag".into()))?;
    let pkg_open = &opf_xml[pkg.range().start..pkg_open_end];
    let new_pkg_open = if PKG_VER_RE.is_match(pkg_open) {
        PKG_VER_RE.replace(pkg_open, "version=\"3.0\"").into_owned()
    } else {
        pkg_open.replacen('>', " version=\"3.0\">", 1)
    };
    edits.push((pkg.range().start..pkg_open_end, new_pkg_open));

    // Ensure dcterms:modified exists in <metadata>.
    if !has_modified {
        let mut meta_children: Vec<String> = metadata_node
            .children()
            .filter(|n| n.is_element())
            .map(|n| opf_xml[n.range()].to_string())
            .collect();
        meta_children.push(format!(
            "<meta property=\"dcterms:modified\">{}</meta>",
            current_utc_iso8601()
        ));
        let meta_open_end = opf_xml[metadata_node.range().start..]
            .find('>')
            .map(|off| metadata_node.range().start + off + 1)
            .ok_or_else(|| FormatError::Xml("malformed <metadata> opening tag".into()))?;
        let meta_open = &opf_xml[metadata_node.range().start..meta_open_end];
        edits.push((
            metadata_node.range(),
            format!(
                "{meta_open}\n    {}\n  </metadata>",
                meta_children.join("\n    ")
            ),
        ));
    }

    // Ensure an EPUB 3 nav.xhtml manifest item exists.
    let mut generated_nav: Option<(String, String)> = None;
    if !has_nav {
        let nav_href = choose_unique_href(opf_dir, entries, "nav.xhtml");
        let nav_zip_path = join_opf_path(opf_dir, &nav_href);
        let mut manifest_hrefs = HashMap::new();
        for item in manifest_node
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "item")
        {
            if let (Some(id), Some(href)) = (item.attribute("id"), item.attribute("href")) {
                manifest_hrefs.insert(id.to_string(), href.to_string());
            }
        }
        let mut nav_links = Vec::new();
        if let Some(spine) = spine_node {
            for (idx, iref) in spine
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "itemref")
                .enumerate()
            {
                if let Some(idref) = iref.attribute("idref")
                    && let Some(href) = manifest_hrefs.get(idref)
                {
                    nav_links.push((format!("Section {}", idx + 1), href.clone()));
                }
            }
        }
        if nav_links.is_empty() {
            nav_links.push(("Start".to_string(), nav_href.clone()));
        }
        let items_html = nav_links
            .iter()
            .map(|(label, href)| {
                format!(
                    "        <li><a href=\"{}\">{}</a></li>",
                    escape_xml(href),
                    escape_xml(label)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let nav_xhtml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<!DOCTYPE html>\n\
<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">\n\
<head><title>Table of Contents</title></head>\n\
<body>\n\
  <nav epub:type=\"toc\" id=\"toc\">\n\
    <h1>Table of Contents</h1>\n\
    <ol>\n\
{items_html}\n\
    </ol>\n\
  </nav>\n\
</body>\n\
</html>\n"
        );
        generated_nav = Some((nav_zip_path, nav_xhtml));

        let mut items: Vec<String> = manifest_node
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "item")
            .map(|n| opf_xml[n.range()].to_string())
            .collect();
        items.push(format!(
            "<item id=\"nav\" href=\"{}\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>",
            escape_xml(&nav_href)
        ));
        let man_open_end = opf_xml[manifest_node.range().start..]
            .find('>')
            .map(|off| manifest_node.range().start + off + 1)
            .ok_or_else(|| FormatError::Xml("malformed <manifest> opening tag".into()))?;
        let man_open = &opf_xml[manifest_node.range().start..man_open_end];
        edits.push((
            manifest_node.range(),
            format!("{man_open}\n    {}\n  </manifest>", items.join("\n    ")),
        ));
    }

    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = opf_xml.to_string();
    for (range, replacement) in edits {
        out.replace_range(range, &replacement);
    }

    Ok((out, generated_nav, true))
}

// ---------------------------------------------------------------------------
// Multi-format metadata embedding (HTMLZ, TXTZ, FB2/FBZ, DOCX)
// ---------------------------------------------------------------------------

fn embed_opf_zip_metadata(
    archive_bytes: &[u8],
    update: &EpubMetadataUpdate,
    cover_bytes: Option<&[u8]>,
    format_name: &str,
) -> Result<Vec<u8>> {
    let mut archive = ZipArchive::new(Cursor::new(archive_bytes))
        .map_err(|e| FormatError::Zip(format!("{format_name}: {e}")))?;

    let mut entry_order: Vec<String> = Vec::new();
    let mut entries: HashMap<String, (Vec<u8>, CompressionMethod)> = HashMap::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut buf)?;
        entry_order.push(name.clone());
        entries.insert(name, (buf, entry.compression()));
    }

    let opf_key = entry_order
        .iter()
        .find(|n| n.eq_ignore_ascii_case("metadata.opf") || n.to_ascii_lowercase().ends_with(".opf"))
        .cloned()
        .unwrap_or_else(|| "metadata.opf".to_string());
    let opf_dir = parent_dir(&opf_key);

    let existing_opf = entries
        .get(&opf_key)
        .and_then(|(b, _)| String::from_utf8(b.clone()).ok())
        .unwrap_or_else(|| {
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="pub-id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="pub-id">urn:calibre-rs:generated</dc:identifier>
    <dc:title>Untitled</dc:title>
    <dc:language>en</dc:language>
  </metadata>
  <manifest/>
  <spine/>
</package>
"#
            .to_string()
        });

    let (updated_opf, cover_zip_path) =
        update_opf_xml(&existing_opf, &opf_dir, update, cover_bytes.is_some())?;
    entries.insert(opf_key.clone(), (updated_opf.into_bytes(), CompressionMethod::Deflated));
    if !entry_order.contains(&opf_key) {
        entry_order.push(opf_key);
    }

    if let (Some(cover), Some(cover_path)) = (cover_bytes, cover_zip_path) {
        entries.insert(cover_path.clone(), (cover.to_vec(), CompressionMethod::Deflated));
        if !entry_order.contains(&cover_path) {
            entry_order.push(cover_path);
        }
    }

    let mut out = Cursor::new(Vec::with_capacity(archive_bytes.len()));
    {
        let mut writer = ZipWriter::new(&mut out);
        let mut seen = HashSet::new();
        for name in entry_order {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some((bytes, comp)) = entries.get(&name) {
                let opts = SimpleFileOptions::default().compression_method(*comp);
                writer
                    .start_file(&name, opts)
                    .map_err(|e| FormatError::Zip(e.to_string()))?;
                writer.write_all(bytes)?;
            }
        }
        writer
            .finish()
            .map_err(|e| FormatError::Zip(e.to_string()))?;
    }
    Ok(out.into_inner())
}

/// Updates `metadata.opf` (and optional cover image) inside an HTMLZ archive.
pub fn embed_htmlz_metadata(
    htmlz_bytes: &[u8],
    update: &EpubMetadataUpdate,
    cover_bytes: Option<&[u8]>,
) -> Result<Vec<u8>> {
    embed_opf_zip_metadata(htmlz_bytes, update, cover_bytes, "HTMLZ")
}

/// Updates `metadata.opf` (and optional cover image) inside a TXTZ archive.
pub fn embed_txtz_metadata(
    txtz_bytes: &[u8],
    update: &EpubMetadataUpdate,
    cover_bytes: Option<&[u8]>,
) -> Result<Vec<u8>> {
    embed_opf_zip_metadata(txtz_bytes, update, cover_bytes, "TXTZ")
}

fn encode_base64_fb2(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut raw = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        raw.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        raw.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        raw.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        raw.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    let mut out = String::with_capacity(raw.len() + raw.len() / 76 + 1);
    for line in raw.as_bytes().chunks(76) {
        out.push_str(std::str::from_utf8(line).unwrap_or(""));
        out.push('\n');
    }
    out
}

fn format_fb2_author(author: &str) -> String {
    let parts: Vec<&str> = author.split_whitespace().collect();
    match parts.as_slice() {
        [] => String::new(),
        [only] => format!("<author><first-name>{}</first-name></author>", escape_xml(only)),
        [first, last] => format!(
            "<author><first-name>{}</first-name><last-name>{}</last-name></author>",
            escape_xml(first),
            escape_xml(last)
        ),
        [first, middle @ .., last] => format!(
            "<author><first-name>{}</first-name><middle-name>{}</middle-name><last-name>{}</last-name></author>",
            escape_xml(first),
            escape_xml(&middle.join(" ")),
            escape_xml(last)
        ),
    }
}

fn update_fb2_xml_string(
    fb2_xml: &str,
    update: &EpubMetadataUpdate,
    cover_bytes: Option<&[u8]>,
) -> Result<String> {
    let doc = XmlDoc::parse(fb2_xml)
        .map_err(|e| FormatError::Xml(format!("invalid FB2 XML: {e}")))?;
    let root = doc.root_element();
    let Some(desc_node) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "description")
    else {
        return Err(FormatError::Xml("FB2 missing <description> element".into()));
    };
    let Some(title_info) = desc_node
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "title-info")
    else {
        return Err(FormatError::Xml("FB2 missing <title-info> element".into()));
    };

    let (cover_id, cover_mime) = if let Some(cov) = cover_bytes {
        if cov.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
            ("cover.png", "image/png")
        } else {
            ("cover.jpg", "image/jpeg")
        }
    } else {
        ("cover.jpg", "image/jpeg")
    };

    // Rebuild <title-info> children.
    let mut ti_children: Vec<String> = Vec::new();
    let mut genres = Vec::new();
    for child in title_info.children().filter(|n| n.is_element()) {
        let name = child.tag_name().name();
        match name {
            "genre" => genres.push(fb2_xml[child.range()].to_string()),
            "book-title" if update.title.is_some() => {}
            "author" if update.authors.is_some() => {}
            "lang" if update.language.is_some() => {}
            "keywords" if update.subjects.is_some() => {}
            "annotation" if update.description.is_some() => {}
            "coverpage" if cover_bytes.is_some() => {}
            _ => ti_children.push(fb2_xml[child.range()].to_string()),
        }
    }
    let mut rebuilt_ti: Vec<String> = genres;
    if let Some(ref authors) = update.authors {
        for a in authors {
            let xml = format_fb2_author(a);
            if !xml.is_empty() {
                rebuilt_ti.push(xml);
            }
        }
    }
    if let Some(ref title) = update.title {
        rebuilt_ti.push(format!("<book-title>{}</book-title>", escape_xml(title)));
    }
    if let Some(ref desc) = update.description {
        rebuilt_ti.push(format!("<annotation><p>{}</p></annotation>", escape_xml(desc)));
    }
    if let Some(ref subjects) = update.subjects
        && !subjects.is_empty()
    {
        rebuilt_ti.push(format!("<keywords>{}</keywords>", escape_xml(&subjects.join(", "))));
    }
    if cover_bytes.is_some() {
        rebuilt_ti.push(format!("<coverpage><image l:href=\"#{cover_id}\"/></coverpage>"));
    }
    if let Some(ref lang) = update.language {
        rebuilt_ti.push(format!("<lang>{}</lang>", escape_xml(lang)));
    }
    rebuilt_ti.extend(ti_children);

    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    edits.push((
        title_info.range(),
        format!("<title-info>\n      {}\n    </title-info>", rebuilt_ti.join("\n      ")),
    ));

    if let Some(ref identifier) = update.identifier
        && let Some(doc_info) = desc_node
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "document-info")
    {
        let mut di_children: Vec<String> = doc_info
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() != "id")
            .map(|n| fb2_xml[n.range()].to_string())
            .collect();
        di_children.push(format!("<id>{}</id>", escape_xml(identifier)));
        edits.push((
            doc_info.range(),
            format!(
                "<document-info>\n      {}\n    </document-info>",
                di_children.join("\n      ")
            ),
        ));
    }

    // Remove existing matching cover <binary> element if replacing cover.
    if cover_bytes.is_some() {
        for bin in root
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "binary")
        {
            if let Some(id) = bin.attribute("id")
                && (id == cover_id || id == "cover.jpg" || id == "cover.png")
            {
                edits.push((bin.range(), String::new()));
            }
        }
    }

    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = fb2_xml.to_string();
    for (range, replacement) in edits {
        out.replace_range(range, &replacement);
    }

    if let Some(cov) = cover_bytes {
        let bin_xml = format!(
            "  <binary id=\"{cover_id}\" content-type=\"{cover_mime}\">\n{}  </binary>\n",
            encode_base64_fb2(cov)
        );
        if let Some(close_pos) = out.rfind("</FictionBook>") {
            out.insert_str(close_pos, &bin_xml);
        } else {
            out.push_str(&bin_xml);
        }
    }

    Ok(out)
}

/// Updates `<description>` metadata (and optional cover `<binary>`) inside an FB2 or FBZ/FB2.ZIP file.
pub fn embed_fb2_metadata(
    fb2_bytes: &[u8],
    update: &EpubMetadataUpdate,
    cover_bytes: Option<&[u8]>,
) -> Result<Vec<u8>> {
    if !fb2_bytes.starts_with(b"PK\x03\x04") {
        let xml = String::from_utf8(fb2_bytes.to_vec())
            .map_err(|e| FormatError::Xml(format!("FB2 is not valid UTF-8: {e}")))?;
        return Ok(update_fb2_xml_string(&xml, update, cover_bytes)?.into_bytes());
    }

    let mut archive = ZipArchive::new(Cursor::new(fb2_bytes))
        .map_err(|e| FormatError::Zip(format!("FBZ: {e}")))?;
    let mut entry_order: Vec<String> = Vec::new();
    let mut entries: HashMap<String, (Vec<u8>, CompressionMethod)> = HashMap::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut buf)?;
        entry_order.push(name.clone());
        entries.insert(name, (buf, entry.compression()));
    }

    let fb2_name = entry_order
        .iter()
        .find(|n| n.to_ascii_lowercase().ends_with(".fb2"))
        .cloned()
        .ok_or_else(|| FormatError::InvalidFormat("FBZ archive contains no .fb2 entry".into()))?;
    let raw_xml = entries
        .get(&fb2_name)
        .and_then(|(b, _)| String::from_utf8(b.clone()).ok())
        .ok_or_else(|| FormatError::Xml(format!("FBZ entry `{fb2_name}` is not valid UTF-8")))?;
    let updated_xml = update_fb2_xml_string(&raw_xml, update, cover_bytes)?;
    entries.insert(fb2_name, (updated_xml.into_bytes(), CompressionMethod::Deflated));

    let mut out = Cursor::new(Vec::with_capacity(fb2_bytes.len()));
    {
        let mut writer = ZipWriter::new(&mut out);
        for name in entry_order {
            if let Some((bytes, comp)) = entries.get(&name) {
                let opts = SimpleFileOptions::default().compression_method(*comp);
                writer
                    .start_file(&name, opts)
                    .map_err(|e| FormatError::Zip(e.to_string()))?;
                writer.write_all(bytes)?;
            }
        }
        writer
            .finish()
            .map_err(|e| FormatError::Zip(e.to_string()))?;
    }
    Ok(out.into_inner())
}

/// Updates `docProps/core.xml` metadata inside a DOCX archive, preserving all other entries.
pub fn embed_docx_metadata(
    docx_bytes: &[u8],
    update: &EpubMetadataUpdate,
) -> Result<Vec<u8>> {
    let mut archive = ZipArchive::new(Cursor::new(docx_bytes))
        .map_err(|e| FormatError::Zip(format!("DOCX: {e}")))?;

    let mut entry_order: Vec<String> = Vec::new();
    let mut entries: HashMap<String, (Vec<u8>, CompressionMethod)> = HashMap::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| FormatError::Zip(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut buf)?;
        entry_order.push(name.clone());
        entries.insert(name, (buf, entry.compression()));
    }

    let core_xml = entries
        .get("docProps/core.xml")
        .and_then(|(b, _)| String::from_utf8(b.clone()).ok())
        .unwrap_or_else(|| {
            r#"<?xml version="1.0" encoding="utf-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/">
</cp:coreProperties>
"#
            .to_string()
        });

    let doc = XmlDoc::parse(&core_xml)
        .map_err(|e| FormatError::Xml(format!("invalid DOCX docProps/core.xml: {e}")))?;
    let root = doc.root_element();
    let mut children: Vec<String> = Vec::new();
    for child in root.children().filter(|n| n.is_element()) {
        let name = child.tag_name().name();
        let skip = match name {
            "title" => update.title.is_some(),
            "creator" => update.authors.is_some(),
            "subject" => update.subjects.is_some(),
            "description" => update.description.is_some(),
            "language" => update.language.is_some(),
            "identifier" => update.identifier.is_some(),
            _ => false,
        };
        if !skip {
            children.push(core_xml[child.range()].to_string());
        }
    }
    if let Some(ref title) = update.title {
        children.push(format!("<dc:title>{}</dc:title>", escape_xml(title)));
    }
    if let Some(ref authors) = update.authors {
        children.push(format!(
            "<dc:creator>{}</dc:creator>",
            escape_xml(&authors.join(" & "))
        ));
    }
    if let Some(ref subjects) = update.subjects {
        children.push(format!(
            "<dc:subject>{}</dc:subject>",
            escape_xml(&subjects.join(", "))
        ));
    }
    if let Some(ref desc) = update.description {
        children.push(format!("<dc:description>{}</dc:description>", escape_xml(desc)));
    }
    if let Some(ref lang) = update.language {
        children.push(format!("<dc:language>{}</dc:language>", escape_xml(lang)));
    }
    if let Some(ref id) = update.identifier {
        children.push(format!("<dc:identifier>{}</dc:identifier>", escape_xml(id)));
    }

    let open_end = core_xml[root.range().start..]
        .find('>')
        .map(|off| root.range().start + off + 1)
        .ok_or_else(|| FormatError::Xml("malformed <cp:coreProperties> opening tag".into()))?;
    let open_tag = &core_xml[root.range().start..open_end];
    let rebuilt = format!(
        "{open_tag}\n  {}\n</{}>",
        children.join("\n  "),
        if root.tag_name().namespace().is_some() {
            "cp:coreProperties"
        } else {
            root.tag_name().name()
        }
    );
    let mut updated_core = core_xml.clone();
    updated_core.replace_range(root.range(), &rebuilt);

    entries.insert(
        "docProps/core.xml".to_string(),
        (updated_core.into_bytes(), CompressionMethod::Deflated),
    );
    if !entry_order.iter().any(|n| n == "docProps/core.xml") {
        entry_order.push("docProps/core.xml".to_string());
    }

    let mut out = Cursor::new(Vec::with_capacity(docx_bytes.len()));
    {
        let mut writer = ZipWriter::new(&mut out);
        for name in entry_order {
            if let Some((bytes, comp)) = entries.get(&name) {
                let opts = SimpleFileOptions::default().compression_method(*comp);
                writer
                    .start_file(&name, opts)
                    .map_err(|e| FormatError::Zip(e.to_string()))?;
                writer.write_all(bytes)?;
            }
        }
        writer
            .finish()
            .map_err(|e| FormatError::Zip(e.to_string()))?;
    }
    Ok(out.into_inner())
}

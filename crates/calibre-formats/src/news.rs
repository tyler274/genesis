//! Pure-Rust RSS 2.0 & Atom News Recipe Engine converting feeds into chaptered EPUB 3 magazines.

use roxmltree::{Document as XmlDoc, Node};
use serde::{Deserialize, Serialize};

use crate::error::{FormatError, Result};
use crate::ir::{Block, BlockKind, Chapter, Document};
use crate::markup::decode_entities;
use crate::writers::write_epub_bytes;

/// A single article extracted from an RSS 2.0 `<item>` or Atom `<entry>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsArticle {
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub link: String,
    #[serde(default)]
    pub published: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub content_html: String,
}

/// A parsed news issue representing an RSS 2.0 channel or Atom feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsIssue {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub link: String,
    #[serde(default = "default_lang")]
    pub language: String,
    #[serde(default)]
    pub published: String,
    #[serde(default)]
    pub articles: Vec<NewsArticle>,
}

fn default_lang() -> String {
    "en".to_string()
}

/// Parse an RSS 2.0 or Atom XML feed string into a structured [`NewsIssue`].
pub fn parse_feed_xml(xml: &str) -> Result<NewsIssue> {
    let trimmed = xml.trim_start_matches('\u{feff}').trim();
    let doc = XmlDoc::parse(trimmed)
        .map_err(|e| FormatError::Xml(format!("invalid feed XML: {e}")))?;
    let root = doc.root_element();
    match root.tag_name().name() {
        "rss" => parse_rss(root),
        "feed" => parse_atom(root),
        "RDF" => parse_rss_rdf(root),
        other => Err(FormatError::InvalidFormat(format!(
            "unsupported feed root element `<{other}>` (expected `rss` or `feed`)"
        ))),
    }
}

fn parse_rss(root: Node<'_, '_>) -> Result<NewsIssue> {
    let channel = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "channel")
        .ok_or_else(|| FormatError::InvalidFormat("RSS feed missing <channel>".into()))?;

    let title = child_text(channel, "title").unwrap_or_else(|| "Untitled News Feed".into());
    let description = child_text(channel, "description").unwrap_or_default();
    let link = child_text(channel, "link").unwrap_or_default();
    let language = child_text(channel, "language")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_lang);
    let published = child_text(channel, "pubDate")
        .or_else(|| child_text(channel, "lastBuildDate"))
        .unwrap_or_default();

    let mut articles = Vec::new();
    for item in channel
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
    {
        articles.push(parse_rss_item(item));
    }

    Ok(NewsIssue {
        title: clean_text(&title),
        description: clean_text(&description),
        link: link.trim().to_string(),
        language: language.trim().to_string(),
        published: published.trim().to_string(),
        articles,
    })
}

fn parse_rss_rdf(root: Node<'_, '_>) -> Result<NewsIssue> {
    let channel = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "channel");
    let title = channel
        .and_then(|c| child_text(c, "title"))
        .unwrap_or_else(|| "Untitled News Feed".into());
    let description = channel
        .and_then(|c| child_text(c, "description"))
        .unwrap_or_default();
    let link = channel
        .and_then(|c| child_text(c, "link"))
        .unwrap_or_default();
    let articles = root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
        .map(parse_rss_item)
        .collect();
    Ok(NewsIssue {
        title: clean_text(&title),
        description: clean_text(&description),
        link: link.trim().to_string(),
        language: default_lang(),
        published: String::new(),
        articles,
    })
}

fn parse_rss_item(item: Node<'_, '_>) -> NewsArticle {
    let title = child_text(item, "title").unwrap_or_else(|| "Untitled Article".into());
    let author = child_text(item, "creator")
        .or_else(|| child_text(item, "author"))
        .unwrap_or_default();
    let link = child_text(item, "link")
        .or_else(|| child_text(item, "guid"))
        .unwrap_or_default();
    let published = child_text(item, "pubDate")
        .or_else(|| child_text(item, "date"))
        .unwrap_or_default();
    let description = child_text(item, "description").unwrap_or_default();
    let encoded = child_text(item, "encoded").unwrap_or_default();
    let content_html = if !encoded.trim().is_empty() {
        encoded
    } else {
        description.clone()
    };

    NewsArticle {
        title: clean_text(&title),
        author: clean_text(&author),
        link: link.trim().to_string(),
        published: published.trim().to_string(),
        summary: strip_html_to_text(&description),
        content_html,
    }
}

fn parse_atom(root: Node<'_, '_>) -> Result<NewsIssue> {
    let title = child_text(root, "title").unwrap_or_else(|| "Untitled Atom Feed".into());
    let description = child_text(root, "subtitle").unwrap_or_default();
    let link = find_atom_link(root).unwrap_or_default();
    let language = root
        .attribute(("http://www.w3.org/XML/1998/namespace", "lang"))
        .or_else(|| root.attribute("lang"))
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_lang);
    let published = child_text(root, "updated")
        .or_else(|| child_text(root, "published"))
        .unwrap_or_default();

    let mut articles = Vec::new();
    for entry in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "entry")
    {
        let art_title = child_text(entry, "title").unwrap_or_else(|| "Untitled Article".into());
        let author = entry
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "author")
            .and_then(|a| child_text(a, "name").or_else(|| collect_text(a)))
            .unwrap_or_default();
        let art_link = find_atom_link(entry)
            .or_else(|| child_text(entry, "id"))
            .unwrap_or_default();
        let art_pub = child_text(entry, "published")
            .or_else(|| child_text(entry, "updated"))
            .unwrap_or_default();
        let summary = child_text(entry, "summary").unwrap_or_default();
        let content = child_text(entry, "content").unwrap_or_default();
        let content_html = if !content.trim().is_empty() {
            content
        } else {
            summary.clone()
        };

        articles.push(NewsArticle {
            title: clean_text(&art_title),
            author: clean_text(&author),
            link: art_link.trim().to_string(),
            published: art_pub.trim().to_string(),
            summary: strip_html_to_text(&summary),
            content_html,
        });
    }

    Ok(NewsIssue {
        title: clean_text(&title),
        description: clean_text(&description),
        link: link.trim().to_string(),
        language: language.trim().to_string(),
        published: published.trim().to_string(),
        articles,
    })
}

fn find_atom_link(node: Node<'_, '_>) -> Option<String> {
    let mut fallback = None;
    for link in node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "link")
    {
        let href = link.attribute("href").unwrap_or("").trim();
        if href.is_empty() {
            continue;
        }
        let rel = link.attribute("rel").unwrap_or("alternate");
        if rel == "alternate" {
            return Some(href.to_string());
        }
        if fallback.is_none() {
            fallback = Some(href.to_string());
        }
    }
    fallback
}

fn child_text(parent: Node<'_, '_>, local_name: &str) -> Option<String> {
    let node = parent
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == local_name)?;
    collect_text(node)
}

fn collect_text(node: Node<'_, '_>) -> Option<String> {
    let mut out = String::new();
    for desc in node.descendants() {
        if desc.is_text()
            && let Some(t) = desc.text()
        {
            out.push_str(t);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn clean_text(raw: &str) -> String {
    decode_entities(raw)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_html_to_text(html: &str) -> String {
    html_to_paragraphs(html).join("\n\n")
}

/// Split simple HTML content into clean plain-text paragraphs, decoding XML/HTML entities.
fn html_to_paragraphs(html: &str) -> Vec<String> {
    let normalized = html
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
        .replace("</p>", "\n\n")
        .replace("</div>", "\n\n")
        .replace("</li>", "\n")
        .replace("</h1>", "\n\n")
        .replace("</h2>", "\n\n")
        .replace("</h3>", "\n\n")
        .replace("</blockquote>", "\n\n");

    let mut stripped = String::with_capacity(normalized.len());
    let mut in_tag = false;
    let mut in_script_or_style = false;
    let mut tag_buf = String::new();

    for ch in normalized.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if ch == '>' && in_tag {
            in_tag = false;
            let tag_lower = tag_buf.trim().to_ascii_lowercase();
            if tag_lower.starts_with("script") || tag_lower.starts_with("style") {
                in_script_or_style = true;
            } else if tag_lower.starts_with("/script") || tag_lower.starts_with("/style") {
                in_script_or_style = false;
            }
            continue;
        }
        if in_tag {
            tag_buf.push(ch);
        } else if !in_script_or_style {
            stripped.push(ch);
        }
    }

    let decoded = decode_entities(&stripped);
    let mut paragraphs = Vec::new();
    for para in decoded.split("\n\n") {
        let collapsed = para
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !collapsed.is_empty() {
            paragraphs.push(collapsed);
        }
    }
    paragraphs
}

/// Convert a [`NewsIssue`] into a canonical chaptered [`Document`].
pub fn issue_to_document(issue: &NewsIssue) -> Document {
    let mut chapters = Vec::with_capacity(issue.articles.len() + 1);

    // Leading cover / masthead chapter with issue overview.
    let mut masthead_blocks = vec![Block::new(
        "masthead-title",
        BlockKind::Heading,
        "masthead#title",
        &issue.title,
    )];
    if !issue.description.is_empty() {
        masthead_blocks.push(Block::new(
            "masthead-desc",
            BlockKind::Paragraph,
            "masthead#desc",
            &issue.description,
        ));
    }
    if !issue.published.is_empty() {
        masthead_blocks.push(Block::new(
            "masthead-date",
            BlockKind::Paragraph,
            "masthead#date",
            format!("Published: {}", issue.published),
        ));
    }
    chapters.push(Chapter::from_blocks(&issue.title, masthead_blocks));

    for (idx, article) in issue.articles.iter().enumerate() {
        let ch_num = idx + 1;
        let mut blocks = vec![Block::new(
            format!("art-{ch_num}-h"),
            BlockKind::Heading,
            format!("article-{ch_num}#title"),
            &article.title,
        )];

        let mut byline_parts = Vec::new();
        if !article.author.is_empty() {
            byline_parts.push(format!("By {}", article.author));
        }
        if !article.published.is_empty() {
            byline_parts.push(article.published.clone());
        }
        if !byline_parts.is_empty() {
            let mut byline = Block::new(
                format!("art-{ch_num}-byline"),
                BlockKind::Paragraph,
                format!("article-{ch_num}#byline"),
                byline_parts.join(" — "),
            );
            byline.emphasis = true;
            blocks.push(byline);
        }

        let body_source = if !article.content_html.trim().is_empty() {
            &article.content_html
        } else {
            &article.summary
        };
        let paragraphs = html_to_paragraphs(body_source);
        for (p_idx, para) in paragraphs.into_iter().enumerate() {
            blocks.push(Block::new(
                format!("art-{ch_num}-p{}", p_idx + 1),
                BlockKind::Paragraph,
                format!("article-{ch_num}#p{}", p_idx + 1),
                para,
            ));
        }

        if !article.link.is_empty() {
            let mut link_block = Block::new(
                format!("art-{ch_num}-src"),
                BlockKind::Reference,
                format!("article-{ch_num}#src"),
                format!("Source: {}", article.link),
            );
            link_block.href = article.link.clone();
            blocks.push(link_block);
        }

        chapters.push(Chapter::from_blocks(&article.title, blocks));
    }

    let mut doc = Document::new(&issue.title, "news", chapters);
    doc.language = if issue.language.trim().is_empty() {
        default_lang()
    } else {
        issue.language.clone()
    };
    doc.identifier = if !issue.link.is_empty() {
        issue.link.clone()
    } else {
        format!("urn:calibre-rs:news:{}", issue.title)
    };
    doc.authors = vec!["News Recipe".to_string()];
    doc
}

/// Convert a [`NewsIssue`] directly into a valid chaptered EPUB 3 magazine archive in memory.
pub fn issue_to_epub_bytes(issue: &NewsIssue) -> Result<Vec<u8>> {
    let doc = issue_to_document(issue);
    write_epub_bytes(&doc)
}

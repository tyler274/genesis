//! OPDS 1.2 Atom XML and OPDS 2.0 JSON catalog serializers.

use calibre_db::BookRecord;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;

use crate::mime::mime_for_format;

const ATOM_NS: &str = "http://www.w3.org/2005/Atom";
const OPDS_NS: &str = "http://opds-spec.org/2010/catalog";
const OPDS_ACQUISITION_REL: &str = "http://opds-spec.org/acquisition";
const OPDS_IMAGE_REL: &str = "http://opds-spec.org/image";
const OPDS_MIME_NAV: &str = "application/atom+xml;profile=opds-catalog;kind=navigation";
const OPDS_MIME_ACQ: &str = "application/atom+xml;profile=opds-catalog;kind=acquisition";
pub const OPDS2_CONTENT_TYPE: &str = "application/opds+json; charset=utf-8";
pub const ATOM_CONTENT_TYPE: &str = "application/atom+xml; charset=utf-8";

/// Escapes text for XML element bodies and double-quoted attribute values.
pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn encode_query_value(value: &str) -> String {
    utf8_percent_encode(value, NON_ALPHANUMERIC).to_string()
}

fn book_urn(book: &BookRecord) -> String {
    match &book.uuid {
        Some(uuid) if !uuid.is_empty() => format!("urn:uuid:{uuid}"),
        _ => format!("urn:calibre-rs:book:{}", book.id),
    }
}

fn format_href(book_id: i64, format: &str) -> String {
    format!("/api/books/{book_id}/format/{}", format.to_ascii_lowercase())
}

fn feed_updated(books: &[BookRecord]) -> String {
    books
        .iter()
        .map(|b| b.last_modified.as_str())
        .max()
        .unwrap_or("1970-01-01T00:00:00Z")
        .replace(' ', "T")
}

/// Renders the OPDS 1.2 root navigation Atom XML feed (`/opds`).
pub fn render_opds1_root(title: &str, total_books: usize) -> String {
    let now = chrono::Utc::now().to_rfc3339();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<feed xmlns=\"{ATOM_NS}\" xmlns:opds=\"{OPDS_NS}\">\n\
  <id>urn:calibre-rs:opds:root</id>\n\
  <title>{title}</title>\n\
  <updated>{updated}</updated>\n\
  <link rel=\"self\" href=\"/opds\" type=\"{OPDS_MIME_NAV}\"/>\n\
  <link rel=\"start\" href=\"/opds\" type=\"{OPDS_MIME_NAV}\"/>\n\
  <link rel=\"search\" href=\"/opds/search?q={{searchTerms}}\" type=\"{OPDS_MIME_ACQ}\"/>\n\
  <link rel=\"alternate\" href=\"/opds/v2\" type=\"application/opds+json\"/>\n\
  <entry>\n\
    <id>urn:calibre-rs:opds:all</id>\n\
    <title>All Books</title>\n\
    <updated>{updated}</updated>\n\
    <content type=\"text\">Browse all {total_books} books in this library.</content>\n\
    <link rel=\"subsection\" href=\"/opds/all\" type=\"{OPDS_MIME_ACQ}\"/>\n\
  </entry>\n\
</feed>\n",
        title = xml_escape(title),
        updated = xml_escape(&now),
    )
}

/// Renders an OPDS 1.2 acquisition Atom XML feed (`/opds/all`, `/opds/search`).
pub fn render_opds1_acquisition(
    feed_id: &str,
    title: &str,
    self_href: &str,
    books: &[BookRecord],
) -> String {
    let updated = feed_updated(books);
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str(&format!(
        "<feed xmlns=\"{ATOM_NS}\" xmlns:opds=\"{OPDS_NS}\">\n\
  <id>{}</id>\n\
  <title>{}</title>\n\
  <updated>{}</updated>\n\
  <link rel=\"self\" href=\"{}\" type=\"{OPDS_MIME_ACQ}\"/>\n\
  <link rel=\"start\" href=\"/opds\" type=\"{OPDS_MIME_NAV}\"/>\n\
  <link rel=\"search\" href=\"/opds/search?q={{searchTerms}}\" type=\"{OPDS_MIME_ACQ}\"/>\n",
        xml_escape(feed_id),
        xml_escape(title),
        xml_escape(&updated),
        xml_escape(self_href),
    ));

    for book in books {
        let entry_updated = book.last_modified.replace(' ', "T");
        xml.push_str("  <entry>\n");
        xml.push_str(&format!("    <id>{}</id>\n", xml_escape(&book_urn(book))));
        xml.push_str(&format!("    <title>{}</title>\n", xml_escape(&book.title)));
        xml.push_str(&format!("    <updated>{}</updated>\n", xml_escape(&entry_updated)));

        for author in &book.authors {
            xml.push_str(&format!(
                "    <author><name>{}</name></author>\n",
                xml_escape(author)
            ));
        }

        if let Some(comments) = &book.comments
            && !comments.is_empty()
        {
            xml.push_str(&format!(
                "    <summary type=\"text\">{}</summary>\n",
                xml_escape(comments)
            ));
        }

        for tag in &book.tags {
            xml.push_str(&format!(
                "    <category term=\"{}\" label=\"{}\"/>\n",
                xml_escape(tag),
                xml_escape(tag)
            ));
        }

        if let Some(publisher) = &book.publisher
            && !publisher.is_empty()
        {
            xml.push_str(&format!(
                "    <publisher>{}</publisher>\n",
                xml_escape(publisher)
            ));
        }

        if book.has_cover {
            xml.push_str(&format!(
                "    <link rel=\"{OPDS_IMAGE_REL}\" href=\"/api/books/{}/cover\" type=\"image/jpeg\"/>\n",
                book.id
            ));
        }

        for fmt in &book.formats {
            let mime = mime_for_format(&fmt.format);
            let href = format_href(book.id, &fmt.format);
            xml.push_str(&format!(
                "    <link rel=\"{OPDS_ACQUISITION_REL}\" href=\"{}\" type=\"{}\" length=\"{}\"/>\n",
                xml_escape(&href),
                xml_escape(mime),
                fmt.uncompressed_size.max(0),
            ));
        }

        xml.push_str("  </entry>\n");
    }

    xml.push_str("</feed>\n");
    xml
}

/// Helper to build a search feed URL with properly encoded query parameter.
pub fn opds1_search_href(query: &str) -> String {
    if query.is_empty() {
        "/opds/search".to_string()
    } else {
        format!("/opds/search?q={}", encode_query_value(query))
    }
}

/// OPDS 2.0 root/publications feed document.
#[derive(Debug, Clone, Serialize)]
pub struct Opds2Feed {
    pub metadata: Opds2Metadata,
    pub links: Vec<Opds2Link>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub navigation: Vec<Opds2Link>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub publications: Vec<Opds2Publication>,
}

/// OPDS 2.0 feed metadata object.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opds2Metadata {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_of_items: Option<usize>,
    pub modified: String,
}

/// OPDS 2.0 link object.
#[derive(Debug, Clone, Serialize)]
pub struct Opds2Link {
    pub rel: String,
    pub href: String,
    #[serde(rename = "type")]
    pub media_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub templated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<i64>,
}

/// OPDS 2.0 publication entry.
#[derive(Debug, Clone, Serialize)]
pub struct Opds2Publication {
    pub metadata: Opds2PublicationMetadata,
    pub links: Vec<Opds2Link>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Opds2Link>,
}

/// OPDS 2.0 publication metadata.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opds2PublicationMetadata {
    #[serde(rename = "@type")]
    pub schema_type: &'static str,
    pub identifier: String,
    pub title: String,
    pub author: Vec<String>,
    pub modified: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subject: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Builds the OPDS 2.0 root catalog JSON feed (`/opds/v2`).
pub fn build_opds2_root(title: &str, total_books: usize) -> Opds2Feed {
    Opds2Feed {
        metadata: Opds2Metadata {
            title: title.to_string(),
            number_of_items: Some(total_books),
            modified: chrono::Utc::now().to_rfc3339(),
        },
        links: vec![
            Opds2Link {
                rel: "self".into(),
                href: "/opds/v2".into(),
                media_type: "application/opds+json".into(),
                title: None,
                templated: None,
                length: None,
            },
            Opds2Link {
                rel: "search".into(),
                href: "/opds/v2/books?q={query}".into(),
                media_type: "application/opds+json".into(),
                title: Some("Search catalog".into()),
                templated: Some(true),
                length: None,
            },
            Opds2Link {
                rel: "alternate".into(),
                href: "/opds".into(),
                media_type: OPDS_MIME_NAV.into(),
                title: Some("OPDS 1.2 Feed".into()),
                templated: None,
                length: None,
            },
        ],
        navigation: vec![Opds2Link {
            rel: "subsection".into(),
            href: "/opds/v2/books".into(),
            media_type: "application/opds+json".into(),
            title: Some("All Books".into()),
            templated: None,
            length: None,
        }],
        publications: Vec::new(),
    }
}

/// Builds the OPDS 2.0 publications feed (`/opds/v2/books`).
pub fn build_opds2_books(title: &str, self_href: &str, books: &[BookRecord]) -> Opds2Feed {
    let publications = books
        .iter()
        .map(|book| {
            let links = book
                .formats
                .iter()
                .map(|fmt| Opds2Link {
                    rel: OPDS_ACQUISITION_REL.into(),
                    href: format_href(book.id, &fmt.format),
                    media_type: mime_for_format(&fmt.format).into(),
                    title: Some(fmt.format.to_ascii_uppercase()),
                    templated: None,
                    length: Some(fmt.uncompressed_size.max(0)),
                })
                .collect();
            let images = if book.has_cover {
                vec![Opds2Link {
                    rel: OPDS_IMAGE_REL.into(),
                    href: format!("/api/books/{}/cover", book.id),
                    media_type: "image/jpeg".into(),
                    title: None,
                    templated: None,
                    length: None,
                }]
            } else {
                Vec::new()
            };
            Opds2Publication {
                metadata: Opds2PublicationMetadata {
                    schema_type: "http://schema.org/Book",
                    identifier: book_urn(book),
                    title: book.title.clone(),
                    author: book.authors.clone(),
                    modified: book.last_modified.replace(' ', "T"),
                    subject: book.tags.clone(),
                    publisher: book.publisher.clone(),
                    description: book.comments.clone(),
                },
                links,
                images,
            }
        })
        .collect();

    Opds2Feed {
        metadata: Opds2Metadata {
            title: title.to_string(),
            number_of_items: Some(books.len()),
            modified: feed_updated(books),
        },
        links: vec![
            Opds2Link {
                rel: "self".into(),
                href: self_href.to_string(),
                media_type: "application/opds+json".into(),
                title: None,
                templated: None,
                length: None,
            },
            Opds2Link {
                rel: "start".into(),
                href: "/opds/v2".into(),
                media_type: "application/opds+json".into(),
                title: None,
                templated: None,
                length: None,
            },
            Opds2Link {
                rel: "search".into(),
                href: "/opds/v2/books?q={query}".into(),
                media_type: "application/opds+json".into(),
                title: Some("Search catalog".into()),
                templated: Some(true),
                length: None,
            },
        ],
        navigation: Vec::new(),
        publications,
    }
}

/// Builds a URL-encoded OPDS 2.0 books feed href.
pub fn opds2_books_href(query: Option<&str>) -> String {
    match query {
        Some(q) if !q.is_empty() => format!("/opds/v2/books?q={}", encode_query_value(q)),
        _ => "/opds/v2/books".to_string(),
    }
}

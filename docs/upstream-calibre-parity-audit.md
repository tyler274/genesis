# Upstream Calibre 9.17 Codebase & Live GUI Parity Audit

**Date:** 2026-12-25  
**Auditor:** `@calibre-parity-audit` (Wave 16B — M20.1)  
**Upstream Baseline:** `calibre 9.17` (`/home/luluco/code/calibre`, live binary `/etc/profiles/per-user/luluco/bin/calibre`)  
**Target Codebase:** `/home/luluco/code/calibre-rs` (read-only audit of `crates/*` and `apps/calibre-tauri/*`)  
**Disposable Probe Library:** `/tmp/calibre-upstream-audit-lib` (populated from `.cache/gutenberg/pg11.epub` & `pg1342.epub`; `/home/luluco/Documents/Books/` untouched)

---

## 1. Executive Summary

This audit compares **every registered upstream Calibre 9.17 GUI action (53)**, **every conversion input/output plugin (22 input / 20 output, 49 input extensions)**, **every `calibredb` CLI command (29)**, **metadata reader/writer plugins (25 / 12)**, **catalog plugins (3)**, **polish options (14)**, **Edit Book (`tweak_book`) modules (30)**, **DB/search/template subsystems**, and **live differential probes** against the actual code currently implemented in `/home/luluco/code/calibre-rs/`.

> **Verdict:** `calibre-rs` is a strong, fast, pure-Rust **server, reader, audiobook studio, and metadata-research platform** that already **exceeds** Calibre 9.17 in Whispersync read-along, AI audiobook generation, AI cover generation with WCAG `alt_text`, modern auth/OPDS 2.0, and third-party media server sync. However, against upstream Calibre 9.17's **desktop library-management, format-conversion, catalog-export, template-language, and EPUB-editing surface**, **59.1%** of upstream capability units remain `GAP` and **31.5%** are `PARTIAL`.

### Exact Parity Counts Across All 7 Domains

| Domain | Total Units | `FULL PARITY` | `PARTIAL` | `GAP` | Notes |
|---|---:|---:|---:|---:|---|
| **GUI Actions** (registered `interface_actions`) | 53 | **3** | **22** | **28** | Excludes macOS-only `airdrop.py` (`GAP` on Linux) |
| **Format Handlers — Input Plugins** | 22 | **0** | **9** | **13** | 15 / 49 upstream input extensions mapped in `BookFormat::from_extension` |
| **Format Handlers — Output Plugins** | 20 | **2** | **0** | **18** | Plus 2 `calibre-rs`-native outputs (`json`, `ffmetadata`) |
| **DB / Search / Templates** | 10 | **1** | **8** | **1** | Strong SeaORM 2.0 core; search diverges on `-` & lacks date/size/regex; no template language |
| **CLI (`calibredb` commands)** | 29 | **0** | **7** | **22** | Plus 2 `calibre-rs`-native cmds (`research`, `generate-cover`) |
| **Viewer / Editor** | 8 | **3** | **1** | **4** | Reader/search/annotations exceed upstream; Edit Book/ToC/Check Book missing |
| **Devices / Server** | 7 | **5** | **0** | **2** | Strong auth/OPDS/Range/Kindle/OpenAudible/media-servers; missing Kobo/MTP GUI & Catalog export |
| **GRAND TOTAL** | **149** | **14 (9.4%)** | **47 (31.5%)** | **88 (59.1%)** | Honest code-verified baseline before Wave 16B closure |

### Upstream Strengths Where `calibre-rs` Already Exceeds Calibre 9.17
- **Live Audiobook Studio** (`calibre-studio`, `studio_api.rs`, `calibre-web/src/views/studio.rs`): LLM-directed synthesis, A/B takes, undo/redo, SSE streaming, VRAM residency policy, musical libretto parsing.
- **Whispersync M4B Read-Along & Dual Editions** (`calibre-reader`, `whispersync.rs`): Pure-Rust ISO BMFF `chpl`/QuickTime parsing, banded DP word alignment, `Faithful`↔`Study` edition switching, monotonic cross-device sync (`/api/sync/position/{uuid}`).
- **Spoiler-Safe Fictionary & Accessibility** (`annotations_api.rs`, `calibre-web/src/components/{a11y,glossary}.rs`, `calibre-formats/src/math_speech.rs`): Screen-reader-friendly CLI (`--screen-reader`/`--plain`), math-to-speech, generated cover WCAG `alt_text`.
- **Media Server Ecosystem** (`calibre-devices/src/media_servers/`): Audiobookshelf, Plex, Jellyfin/Emby, Kavita, Komga bidirectional sync + OpenAudible library import/export + `.crlib.zip` portable archives.
- **Architecture & Safety**: Pure-Rust SeaORM 2.0 (zero `rusqlite`, zero Python cold start), Argon2id + HttpOnly cookie/Bearer JWT auth, OPDS 1.2 + 2.0, HTTP Range 206/416, WASM/Tauri/Steam/Mobile shared SPA.

---

## 2. Complete Inventory of All 53 Upstream GUI Actions

Verified via live `calibre-debug`: `calibre.customize.ui.interface_actions()` returns **53** registered actions (51 `.py` action modules in `/home/luluco/code/calibre/src/calibre/gui2/actions/` excluding `__init__.py` and `airdrop.py`, plus `all_actions.py`, with `device.py` registering 2 actions and `match_books.py` registering 2 actions; `airdrop.py` is macOS-only and listed as a footnote).

| # | Upstream Action Name | Module : Class | Status | `calibre-rs` Evidence / Gap Details |
|---:|---|---|---|---|
| 1 | AI Generate Cover | `llm_cover:GenerateAICoverAction` | `FULL PARITY` | `crates/calibre-studio/src/cover_gen.rs` (diffusion/LLM-SVG/procedural + `alt_text`); `POST /api/books/{id}/cover/generate`, `GET .../candidates/{id}`, `POST .../apply` (`research_api.rs`); `calibredb-rs generate-cover`; Tauri `generate_book_cover`/`apply_book_cover`. |
| 2 | Add Books | `add:AddAction` | `PARTIAL` | `Library::add_book` (`calibre-db/src/library.rs:244`), `calibredb-rs add`. Missing: HTTP `POST /api/books` upload endpoint, Web/Tauri file-picker/drag-drop add flow, archive/ISBN auto-add. |
| 3 | Add To Library | `add_to_library:AddToLibraryAction` | `GAP` | No action or endpoint to import books from a connected device back into the library. |
| 4 | All GUI actions | `all_actions:AllGUIActions` | `GAP` | No unified command palette / action launcher (`Ctrl+F1`) in `calibre-web` or `calibre-ui`. |
| 5 | Author Mapper | `author_mapper:AuthorMapAction` | `GAP` | Only primitive `rename_author`/`merge_authors` in `calibre-db/src/library.rs:949,1009`; no rule-based author transform/filter mapper engine, API, CLI, or UI. |
| 6 | Autoscroll Books | `auto_scroll:AutoscrollBooksAction` | `GAP` | No booklist auto-scroll mode in `calibre-web` or `calibre-ui`. |
| 7 | Booklist context menu | `booklist_context_menu:BooklistContextMenuAction` | `GAP` | No column-header context menu or dynamic column toggle in `calibre-web` or `calibre-ui`. |
| 8 | Browse Annotations | `browse_annots:BrowseAnnotationsAction` | `PARTIAL` | Per-book annotations CRUD & MD export (`annotations_api.rs:380-480`) + `Library::search_annotations_fts` (`library.rs:201`). Missing: global cross-library annotations browser endpoint, grouping (by book/author/user/day), and UI. |
| 9 | Browse Notes | `browse_notes:BrowseNotesAction` | `GAP` | No `notes.db` category-item notes system (authors/tags/series/publisher notes). |
| 10 | Choose Library | `choose_library:ChooseLibraryAction` | `PARTIAL` | Tauri `open_local_library`/`connect_remote_server` (`commands.rs:345,383`), CLI `--library-path`. Missing: multi-library switcher, create/move/rename library UI, recent libraries list in Web/Desktop. |
| 11 | Column Tooltip | `column_tooltips:ColumnTooltipsAction` | `GAP` | No custom column tooltip templates. |
| 12 | Connect Share | `device:ConnectShareAction` | `PARTIAL` | Content Server + OPDS 1.2/2.0 (`calibre-server/src/opds.rs`) + `calibre-devices::detect` + `media_servers/`. Missing: Calibre smart-device wireless protocol, connect-to-folder UI. |
| 13 | Convert Books | `convert:ConvertAction` | `PARTIAL` | `ebook-convert-rs` CLI converts 15 input extensions → 4 outputs (`epub`, `txt`, `json`, `ffmetadata`). Missing: server/UI conversion job queue & dialog, look-and-feel/heuristics/page-setup/CSS/ToC conversion options. |
| 14 | Copy To Library | `copy_to_library:CopyToLibraryAction` | `GAP` | No cross-library copy/move/delete-after-copy engine, endpoint, or UI. |
| 15 | Create your own Adventure | `cyoa:CYOAAction` | `GAP` | No interactive CYOA book generator. |
| 16 | Discuss book with AI | `llm_book:LLMBookAction` | `PARTIAL` | `POST /api/books/{id}/research` (`research_api.rs:826`) runs local Ollama for *metadata gap research*, not open-ended Q&A chat about book text. |
| 17 | Edit Collections | `edit_collections:EditCollectionsAction` | `GAP` | No on-device collections manager. |
| 18 | Edit Metadata | `edit_metadata:EditMetadataAction` | `PARTIAL` | `Library::set_metadata` (`library.rs:447`), `bulk_edit_metadata` / `bulk_regex_replace` (`bulk.rs:81,157`), `calibredb-rs set_metadata`, inline save in `calibre-web/src/views/library.rs:513`. Missing: HTTP `PUT /api/books/{id}` / bulk-edit endpoints, custom-column edit UI, cover crop/download wizard, online metadata download dialog (beyond Ollama+OpenLibrary research). |
| 19 | Edit ToC | `toc_edit:ToCEditAction` | `GAP` | No EPUB NCX/Nav ToC tree editor, auto-generate-from-headings, or write-back API. |
| 20 | Embed Metadata | `embed:EmbedAction` | `PARTIAL` | `polish_epub_bytes` (`calibre-formats/src/polish.rs:33`) embeds OPF DC metadata + cover into EPUB only when called by `research_api.rs`. Missing: standalone `embed_metadata` CLI/HTTP endpoint and AZW3/MOBI/PDF/DOCX/FB2/RTF/ODT writers. |
| 21 | Fetch Annotations | `annotate:FetchAnnotationsAction` | `PARTIAL` | Kindle `My Clippings.txt`/`.sdr` import (`calibre-devices/src/kindle.rs:111,303`) + `.crlib.zip` (`portable.rs`). Missing: HTTP/UI trigger and Kobo/Nook/PocketBook annotation fetchers. |
| 22 | Fetch News | `fetch_news:FetchNewsAction` | `PARTIAL` | `calibre-formats/src/news.rs` parses RSS/Atom XML → `Document`/EPUB bytes. Missing: Python/declarative recipe catalog, scheduler, HTTP endpoint, UI downloader. |
| 23 | Full Text Search | `fts:FullTextSearchAction` | `PARTIAL` | `Library::search_fts` (`library.rs:216`) + `build_fts5_query` (`search.rs:142`) read `books_fts` if already indexed. Missing: FTS5 indexer (`fts_index`), HTTP `/api/fts` route, UI FTS dialog. |
| 24 | Generate Catalog | `catalog:GenerateCatalogAction` | `GAP` | Only dynamic OPDS 1.2/2.0 feeds (`opds.rs`). Missing: static catalog generators for `CSV`, `XML`, `BibTeX` (`.bib`), `EPUB`, `AZW3`, `MOBI`. |
| 25 | Help | `help:HelpAction` | `PARTIAL` | In-app A11y glossary (`calibre-web/src/components/glossary.rs`) + CLI `--help`. Missing: integrated user guide / help action. |
| 26 | Layout Actions | `layout_actions:LayoutActions` | `PARTIAL` | Grid/list toggle, light/dark theme toggle, reader drawer toggles (`calibre-web`). Missing: save/restore named window layouts and dockable pane toggles. |
| 27 | Manage categories | `manage_categories:ManageCategoriesAction` | `PARTIAL` | `rename_tag`/`merge_tags`/`rename_author`/`merge_authors` (`library.rs:837,891,949,1009`). Missing: HTTP API, CLI subcommands, UI manager for tags/authors/series/publishers. |
| 28 | Mark Books | `mark_books:MarkBooksAction` | `GAP` | No temporary/named book marking store, `marked:` search token, or mark/unmark API/UI. |
| 29 | Match Books | `match_books:MatchBookAction` | `GAP` | No manual device-to-library matching UI. |
| 30 | Move to next highlighted book | `next_match:NextMatchAction` | `GAP` | No search-highlight navigation (`N`/`F3`) in book list. |
| 31 | Open Folder | `open:OpenFolderAction` | `GAP` | No OS file-manager reveal-book-folder action. |
| 32 | Pick Random Book | `random:PickRandomAction` | `GAP` | No random book picker endpoint or UI button. |
| 33 | Plugin Updater | `plugin_updates:PluginUpdaterAction` | `GAP` | `calibre-plugins` implements a sandboxed WASM manifest/host only; no plugin store, updater, or UI. |
| 34 | Polish Books | `polish:PolishAction` | `PARTIAL` | `polish_epub_bytes` (`calibre-formats/src/polish.rs`) implements **2 / 14** upstream options (metadata update + cover embed, EPUB only). Missing: font embed/subset, smarten punctuation, remove unused CSS/images, compress images, insert/remove jacket, add/remove soft hyphens, upgrade to EPUB 3, download external resources, AZW3/KEPUB support. |
| 35 | Preferences | `preferences:PreferencesAction` | `PARTIAL` | `calibre-web/src/views/settings.rs` covers Server/OPDS/AI/VRAM/Theme/Auth/A11y + `get_preference`/`set_preference` (`library.rs:684,693`). Missing: library behavior, adding/saving/conversion defaults, tweaks, column visibility, keyboard shortcut remapping. |
| 36 | Quickview | `show_quickview:ShowQuickviewAction` | `GAP` | No Quickview cross-reference panel (`Q`). |
| 37 | Remove Books | `delete:DeleteAction` | `PARTIAL` | `Library::remove_book` (`library.rs:330`), `calibredb-rs remove`. Missing: HTTP `DELETE /api/books/{id}`, recycle bin / trash restore (`cmd_trash`), remove-specific-format action, Web/Desktop delete UI. |
| 38 | Restart | `restart:RestartAction` | `GAP` | No in-app restart action. |
| 39 | Save To Disk | `save_to_disk:SaveToDiskAction` | `PARTIAL` | `calibredb-rs export`, `format_save_template` (`bulk.rs:455`), `GET /api/books/{id}/format/{*fmt}`. Missing: GUI save-to-disk options (cover/OPF sidecars, ASCII filename toggle, template expressions). |
| 40 | Saved searches | `saved_searches:SavedSearchesAction` | `PARTIAL` | `list_saved_searches`/`set_saved_search`/`delete_saved_search` exist in `calibre-db/src/library.rs:715-738`. Missing: HTTP routes, CLI subcommands, and UI selector/editor. |
| 41 | Send To Device | `device:SendToDeviceAction` | `PARTIAL` | `calibre-devices` implements Kindle export/import, OpenAudible import/export, USB detect, atomic manifest sync. Missing: HTTP endpoint and Web/Tauri send-to-device UI. |
| 42 | Show Book Details | `show_book_details:ShowBookDetailsAction` | `FULL PARITY` | `calibre-web/src/views/library.rs:415` Book Detail Drawer: cover, title, authors, tags, series, rating, comments, formats, downloads, OPDS, inline metadata edit, AI research/cover entry points. |
| 43 | Show Matched Book In Library | `match_books:ShowMatchedBookAction` | `GAP` | No matched-device-book jump action. |
| 44 | Similar Books | `similar_books:SimilarBooksAction` | `GAP` | No similar-books-by-authors/tags/series/publisher API or UI action. |
| 45 | Sort By | `sort:SortByAction` | `PARTIAL` | `sort_by_series_index` (`library.rs:1072`) + `calibredb-rs list --sort-by --ascending`. Missing: interactive sort dropdown / multi-column sort headers in `calibre-web` & `calibre-ui`. |
| 46 | Store | `store:StoreAction` | `GAP` | No ebook storefront search/aggregator plugins. |
| 47 | Tag Mapper | `tag_mapper:TagMapAction` | `GAP` | Only primitive `rename_tag`/`merge_tags` (`library.rs:837,891`); no rule-based tag filter/replace/split mapper engine, API, or UI. |
| 48 | Template Functions | `show_stored_templates:ShowTemplateFunctionsAction` | `GAP` | No stored template function registry or editor. |
| 49 | Template tester | `show_template_tester:ShowTemplateTesterAction` | `GAP` | No interactive template evaluation dialog or `/api/templates/test` endpoint. |
| 50 | Tweak ePub | `tweak_epub:TweakEpubAction` | `GAP` | No Edit Book IDE (`tweak_book` — 30 modules: file list, syntax editor, live CSS/preview, spellcheck, checkpoints/undo, Check Book, function replace). |
| 51 | Unpack Book | `unpack_book:UnpackBook` | `GAP` | No explode/unpack-and-rebuild archive workflow. |
| 52 | View | `view:ViewAction` | `FULL PARITY` | `calibre-web/src/views/reader.rs` + `calibre-ui/src/reader_view.rs` + `calibre-reader`: EPUB/text viewer, Whispersync read-along, Faithful/Study editions, ToC, in-book search, spoiler-safe Fictionary, highlights/bookmarks/notes, A11y controls. |
| 53 | Virtual Library | `virtual_library:VirtualLibraryAction` | `PARTIAL` | `list_virtual_libraries`/`set_virtual_library`/`delete_virtual_library`/`search_in_virtual_library` (`library.rs:742-780`). Missing: HTTP routes, CLI subcommands, and UI tab bar / editor. |

> **Note:** `airdrop.py` (`AirdropAction`) exists in `/home/luluco/code/calibre/src/calibre/gui2/actions/` but is macOS-only and not registered on Linux (so total registered actions = **53**, status `GAP` on macOS as well).  
> **Summary (53 registered actions):** **`FULL PARITY`: 3** · **`PARTIAL`: 22** · **`GAP`: 28**.

---

## 3. Complete Format Handler Audit (Input & Output)

Verified via live `calibre-debug`: upstream Calibre 9.17 registers **22 input plugins (49 file extensions)**, **20 output plugins (20 file extensions)**, **25 metadata readers**, **12 metadata writers**, and **3 catalog plugins** (`bib`, `csv`/`xml`, `azw3`/`epub`/`mobi`).  
`calibre-rs` implements `BookFormat` in `crates/calibre-formats/src/formats/mod.rs` (10 enum variants, **15 / 49** upstream input extensions mapped plus `kf8` alias) and writers in `crates/calibre-formats/src/writers/mod.rs` (`epub`, `txt`, plus `json` IR and `ffmetadata`).

### 3.1 Input Format Plugins (22 Plugins / 49 Extensions)

| # | Upstream Input Plugin | Upstream Extensions | Status | `calibre-rs` Evidence / Gaps |
|---:|---|---|---|---|
| 1 | AZW4 Input | `azw4` | `GAP` | Not handled in `formats/mod.rs` (PDF-wrapped Kindle format). |
| 2 | CHM Input | `chm` | `GAP` | Not implemented. |
| 3 | Comic Input | `cb7`, `cbc`, `cbr`, `cbz` | `PARTIAL` | `cbz` implemented (`formats/cbz.rs` + OCR hook + cover extract). `cbr`, `cb7`, `cbc` `GAP`. |
| 4 | DJVU Input | `djv`, `djvu` | `GAP` | Not implemented. |
| 5 | DOCX Input | `docm`, `docx` | `PARTIAL` | `docx` implemented (`formats/docx.rs` + ZIP magic detect). `docm` extension `GAP`. |
| 6 | EPUB Input | `epub`, `kepub` | `PARTIAL` | `epub` FULL (`formats/epub.rs`, cover extract, OPF polish). `kepub` `GAP`. |
| 7 | FB2 Input | `fb2`, `fbz` | `PARTIAL` | `fb2` + zipped `.fb2` magic detect (`formats/fb2.rs` + cover extract). `.fbz` extension mapping `GAP`. |
| 8 | HTLZ Input | `htmlz` | `GAP` | Not implemented (easy ZIP+HTML+OPF wrapper — queued for Wave B!). |
| 9 | HTML Input | `htm`, `html`, `opf`, `shtm`, `shtml`, `xhtm`, `xhtml` | `PARTIAL` | `html`, `htm`, `xhtml` (`formats/text.rs::parse_html_bytes`). `opf`, `shtm`, `shtml`, `xhtm` `GAP`. |
| 10 | LIT Input | `lit` | `GAP` | Not implemented. |
| 11 | LRF Input | `lrf` | `GAP` | Not implemented. |
| 12 | MOBI Input | `azw`, `azw3`, `mobi`, `pobi`, `prc` | `PARTIAL` | `mobi`, `azw`, `azw3`, `kf8`, `prc` (`formats/mobi.rs` + cover extract). `pobi` ext & DRM/full KF8 styling parity `GAP`. |
| 13 | ODT Input | `odt` | `GAP` | Not implemented (ZIP+`content.xml` — queued for Wave B!). |
| 14 | PDB Input | `pdb`, `updb` | `GAP` | Not implemented. |
| 15 | PDF Input | `pdf` | `PARTIAL` | `formats/pdf.rs` text extraction + optional `OcrHook`. No bidi/reflow/page-image parity (`ebooks/pdf/`). |
| 16 | PML Input | `pml`, `pmlz` | `GAP` | Not implemented. |
| 17 | RB Input | `rb` | `GAP` | Not implemented. |
| 18 | RTF Input | `rtf` | `GAP` | Not implemented (queued for Wave B!). |
| 19 | Recipe Input | `downloaded_recipe`, `recipe` | `PARTIAL` | `crates/calibre-formats/src/news.rs` handles RSS/Atom XML → EPUB. No Python recipe runtime. |
| 20 | SNB Input | `snb` | `GAP` | Not implemented. |
| 21 | TCR Input | `tcr` | `GAP` | Not implemented. |
| 22 | TXT Input | `markdown`, `md`, `text`, `textile`, `txt`, `txtz` | `PARTIAL` | `txt`, `md`, `markdown` (`formats/text.rs`). `text`, `textile`, `txtz` `GAP`. |

**Input Plugins Summary (22):** **`FULL PARITY`: 0** · **`PARTIAL`: 9** · **`GAP`: 13** (**15 / 49** extensions mapped).

### 3.2 Output Format Plugins (20 Plugins)

| # | Upstream Output Plugin | Ext | Status | `calibre-rs` Evidence / Notes |
|---:|---|---|---|---|
| 1 | EPUB Output | `epub` | `FULL PARITY` | `writers/epub.rs` (`write_epub_bytes`/`write_epub_file`) |
| 2 | TXT Output | `txt` | `FULL PARITY` | `writers/text.rs` (`write_text`/`write_text_file`) |
| 3 | AZW3 Output | `azw3` | `GAP` | — |
| 4 | DOCX Output | `docx` | `GAP` | — |
| 5 | FB2 Output | `fb2` | `GAP` | — |
| 6 | HTML Output | `zip` | `GAP` | — |
| 7 | HTMLZ Output | `htmlz` | `GAP` | — |
| 8 | KEPUB Output | `kepub` | `GAP` | — |
| 9 | LIT Output | `lit` | `GAP` | — |
| 10 | LRF Output | `lrf` | `GAP` | — |
| 11 | MOBI Output | `mobi` | `GAP` | — |
| 12 | OEB Output | `oeb` | `GAP` | — |
| 13 | PDB Output | `pdb` | `GAP` | — |
| 14 | PDF Output | `pdf` | `GAP` | — |
| 15 | PML Output | `pmlz` | `GAP` | — |
| 16 | RB Output | `rb` | `GAP` | — |
| 17 | RTF Output | `rtf` | `GAP` | — |
| 18 | SNB Output | `snb` | `GAP` | — |
| 19 | TCR Output | `tcr` | `GAP` | — |
| 20 | TXTZ Output | `txtz` | `GAP` | — |

**Output Plugins Summary (20):** **`FULL PARITY`: 2** · **`PARTIAL`: 0** · **`GAP`: 18**. *(Additional `calibre-rs`-native outputs: `json` IR and `ffmetadata`.)*

### 3.3 Upstream Metadata Readers (25) / Writers (12) / Catalog Plugins (3)
- **Metadata Readers (25 upstream):** `chm, docx, epub/kepub, fb2/fbz, html, htmlz, imp, lit, lrf, lrx, mobi/azw/azw3/azw4/pobi/prc, odt, opf, pdb/updb, pdf, pml/pmlz, rar, rb, rtf, snb, txt, txtz, topaz (azw1/tpz), zip/oebzip, comic (cb7/cbc/cbr/cbz)`. `calibre-rs` reads metadata via `parse_bytes` (10 formats) + `calibre-db/src/opf.rs` (`metadata.opf`).
- **Metadata Writers (12 upstream):** `docx, epub/kepub, fb2/fbz, htmlz, lrf, mobi/azw/azw3/azw4/prc, odt, pdb, pdf, rtf, topaz, txtz`. `calibre-rs` embeds metadata into **EPUB only** (`polish_epub_bytes`).
- **Catalog Plugins (3 upstream):** `Catalog_BIBTEX` (`.bib`), `Catalog_CSV_XML` (`.csv`, `.xml`), `Catalog_EPUB_MOBI` (`.azw3`, `.epub`, `.mobi`). `calibre-rs`: **0 / 3 implemented** (live OPDS 1.2/2.0 only).

---

## 4. Upstream Test Suite Inventory

| Upstream Test File | Size | Key Tested Behaviors | Equivalent `calibre-rs` Coverage |
|---|---:|---|---|
| `src/calibre/db/cli/tests.py` | 96 KB | `list` (text/CSV/width/title_sort/template), `list_categories` (half-star ratings), `set_custom`, `set_metadata` validation, FTS indexing threshold, `notes`, `restore`/`backup`, `items`, `annotations` import/search/normalization, `saved_searches`, `data_files`, `trash` | `calibre-db/tests/{library_roundtrip,bulk_parity_tests}.rs`, `calibre-cli/tests/cli_tests.rs` (subset: CRUD, search AST, custom cols, bulk regex, dupes, save template) |
| `src/calibre/utils/search_query_parser_test.py` | 16 KB | Boolean operators, parens, quotes, regex `~`, field prefixes, exact `=`, numeric/date comparisons, negation | `calibre-db/tests/library_roundtrip.rs::search_parser_ast_and_errors` (basic AST only) |
| `src/calibre/ebooks/metadata/test_author_sort.py` | 5.4 KB | Suffixes, corporate names, `von`/`de`/`Le`, ampersands, pre-inverted commas, Unicode | **GAP** — no parity test against upstream author_sort edge cases (`Society` diverges!) |
| `src/calibre/utils/formatter_functions_test.py` | 11 KB | `globals`, `re_group`, `language_codes`, `encode_for_url`, `format_number`, `format_duration`, `format_date_field`, `range`, `eval` | **GAP** — template language not implemented |
| `src/calibre/gui2/tweak_book/test_undo.py` | 3.1 KB | Savepoint creation, redo pruning after new savepoint, max savepoints eviction, rewind, undo/redo checkpoint preservation | **GAP** — Edit Book (`tweak_book`) not implemented |
| `src/calibre/gui2/library/test_annotations.py` | 11.4 KB | Annotation grouping (`book_id`/title, `authors`, `user`, `annot_timestamp` day bucket, `pubdate` year bucket), multi-valued field fan-out, missing-value sentinels | **GAP** — only per-book annotations CRUD/MD export tested (`auth_sync_studio.rs`) |

---

## 5. Live `calibre 9.17` Differential Probe Results

Probes executed via `calibre-debug` against disposable `/tmp/calibre-upstream-audit-lib` populated with `pg11.epub` (*Alice's Adventures in Wonderland*, Lewis Carroll) and `pg1342.epub` (*Pride and Prejudice*, Jane Austen).  
*(Note: standalone `calibredb` refused to run while the user's desktop Calibre instance was running due to upstream's single-instance IPC check — even with an isolated `CALIBRE_CONFIG_DIRECTORY`. Probes used `calibre.db.backend.DB` + `calibre.db.cache.Cache` directly inside `calibre-debug`, leaving the user's library untouched. `QT_QPA_PLATFORM=offscreen` initialized Qt platform `headless`, but `Main(None)` raised `AttributeError: 'NoneType' object has no attribute 'ignore_plugins'`, so action/plugin/format/polish/catalog inspection fell back to direct headless introspection.)*

### 5.1 Metadata Extraction & Library Entry
- `pg11.epub` → `id=1`, `title="Alice's Adventures in Wonderland"`, `authors=['Lewis Carroll']`, `author_sort='Carroll, Lewis'`, `langs=['eng']`, `tags=[4 subjects]`, `ids={'uri': 'http://www.gutenberg.org/11'}`, `pubdate=2008-06-27`
- `pg1342.epub` → `id=2`, `title='Pride and Prejudice'`, `authors=['Jane Austen']`, `author_sort='Austen, Jane'`, `langs=['eng']`, `tags=[7 subjects]`, `ids={'uri': 'http://www.gutenberg.org/1342', 'isbn': '979-8-238-01342-8'}`, `pubdate=1998-06-01`

### 5.2 Author Sort & Title Sort Differential (`calibre 9.17` vs `calibre-db/src/text.rs`)

| Input | Upstream `calibre 9.17` | `calibre-rs` (`text.rs`) | Match? |
|---|---|---|---|
| `'Lewis Carroll'` | `'Carroll, Lewis'` | `'Carroll, Lewis'` | MATCH |
| `'Jane Austen'` | `'Austen, Jane'` | `'Austen, Jane'` | MATCH |
| `'Martin Luther King, Jr.'` | `'Martin Luther King, Jr.'` | `'Martin Luther King, Jr.'` | MATCH |
| `'Ursula K. Le Guin'` | `'Guin, Ursula K. Le'` | `'Guin, Ursula K. Le'` | MATCH |
| `'J. R. R. Tolkien'` | `'Tolkien, J. R. R.'` | `'Tolkien, J. R. R.'` | MATCH |
| `'Gabriel García Márquez'` | `'Márquez, Gabriel García'` | `'Márquez, Gabriel García'` | MATCH |
| `'Charles de Gaulle'` | `'Gaulle, Charles de'` | `'Gaulle, Charles de'` | MATCH |
| `'Ludwig van Beethoven'` | `'Beethoven, Ludwig van'` | `'Beethoven, Ludwig van'` | MATCH |
| `'John Smith III'` | `'Smith, John III'` | `'Smith, John III'` | MATCH |
| `'Jane Doe PhD'` | `'Doe, Jane PhD'` | `'Doe, Jane PhD'` | MATCH |
| `'Jean-Luc Picard'` | `'Picard, Jean-Luc'` | `'Picard, Jean-Luc'` | MATCH |
| `"Patrick O'Brien"` | `"O'Brien, Patrick"` | `"O'Brien, Patrick"` | MATCH |
| `'Inc.'` | `'Inc.'` | `'Inc.'` | MATCH |
| **`'National Geographic Society'`** | **`'National Geographic Society'`** | **`'Society, National Geographic'`** | **DIVERGENCE** (`text.rs` lacks corporate keywords like `Society`, `Corp.`, `Press`, `Foundation`, `Institute`) |
| `'The Hobbit'` / `'A Game of Thrones'` / `'An American Tragedy'` | `'Hobbit, The'` / `'Game of Thrones, A'` / `'American Tragedy, An'` | Same | MATCH |
| `'Le Petit Prince'` / `'La Peste'` / `'Der Prozess'` | Unchanged (default English articles) | Unchanged | MATCH (but upstream supports configurable `per_language_title_sort_articles`) |

### 5.3 Search Query Parser Differential (`calibre 9.17` vs `calibre-db/src/search.rs`)

| Query | Upstream `calibre 9.17` | `calibre-rs` (`search.rs`) | Match? |
|---|---|---|---|
| `title:Alice` | `[1]` | `[1]` | MATCH |
| `authors:Austen` | `[2]` | `[2]` | MATCH |
| `author:=Austen` | `[]` | `[]` | MATCH |
| `author:"Jane Austen"` | `[2]` | `[2]` | MATCH |
| `tag:fiction OR tag:fantasy` | `[1, 2]` | `[1, 2]` | MATCH |
| `NOT author:Carroll` / `not author:Carroll` | `[2]` | `[2]` (`NOT` only; lowercase `not` treated as bare term!) | **DIVERGENCE** |
| **`-author:Carroll`** | **`[]`** (dash is part of unknown field `-author`) | **`[2]`** (`Token::Dash` compiles to negation!) | **DIVERGENCE** |
| `formats:EPUB` | `[1, 2]` | `[1, 2]` | MATCH |
| `id:1` | `[1]` | `[1]` | MATCH |
| **`id:>=1` / `id:<=2`** | **`[1, 2]`** | **`Err(InvalidQuery)`** (`.parse::<i64>()` only) | **DIVERGENCE** |
| `rating:true` / `rating:false` / `rating:>=3` | `[]` / `[1, 2]` / `[]` | Supported (`compile_rating`) | MATCH |
| `languages:eng` | `[1, 2]` | `[1, 2]` | MATCH |
| `title:"~Alice.*"` | `[1]` | Unsupported (literal substring `LIKE`) | **GAP** |
| `pubdate:>2000-01-01` / `pubdate:>=2000-01-01` | `[1]` | Unsupported (`InvalidQuery`/bare term) | **GAP** |
| `size:>100000` | `[1, 2]` | Unsupported | **GAP** |
| `cover:true` / `cover:false` | `[1, 2]` / `[]` | Unsupported | **GAP** |
| `comments:true` | `[]` | Unsupported | **GAP** |
| `series:false` | `[1, 2]` | Unsupported | **GAP** |
| `identifiers:true` | `[1, 2]` | Unsupported | **GAP** |
| `marked:true` | `[]` | Unsupported | **GAP** |
| `in_tag_browser:tags` | `[]` | Unsupported | **GAP** |
| `author:Carroll author:Austen` | `[]` (implicit AND) | `[]` (implicit AND) | MATCH |

### 5.4 Template Formatter Probes (`SafeFormat` vs `bulk.rs::format_save_template`)

| Template (on `id=1`, `series='Wonderland'`, `series_index=1.0`, `rating=8`) | Upstream `calibre 9.17` | `calibre-rs` (`format_save_template`) |
|---|---|---|
| `{title}` | `"Alice's Adventures in Wonderland"` | Supported |
| `{author_sort}/{title}` | `"Carroll, Lewis/Alice's Adventures in Wonderland"` | Supported |
| `{authors} - {title}` | `"Lewis Carroll - Alice's Adventures in Wonderland"` | Supported |
| `{series}/{series_index:0>2s} - {title}` | `"Wonderland/01 - Alice's Adventures in Wonderland"` | Partial (numeric format spec only) |
| `{title:uppercase()}` | `"ALICE'S ADVENTURES IN WONDERLAND"` | **GAP** |
| `{title:shorten(5,-,5)}` | `'Alice-rland'` | **GAP** |
| `program: strcat(field("authors"), " :: ", field("title"))` | `"Lewis Carroll :: Alice's Adventures in Wonderland"` | **GAP** |
| `{authors:\|By \|!}` (prefix/suffix) | `'By Lewis Carroll!'` | **GAP** |
| `{series:ifempty(Standalone)}` | `'Wonderland'` | **GAP** |
| `{rating:rating_to_stars(1)}` | `'★★★★'` | **GAP** |
| `{title:re(\s+,_)}` | `"Alice's_Adventures_in_Wonderland"` | **GAP** |
| `{pubdate:format_date(yyyy-MM)}` | `'2008-06'` | **GAP** |

### 5.5 Live Tag Browser Categories (9 Built-in)
On the 2-book Gutenberg library, `cache.get_categories()` returned **9** built-in categories: `authors` (2), `languages` (1), `series` (0), `formats` (1), `publisher` (0), `rating` (0), `news` (0), `tags` (11), `identifiers` (2: `isbn`, `uri`). `calibre-rs` currently has **no** Tag Browser aggregation endpoint or UI panel.

### 5.6 Live Polish Options (14) & Supported Formats (`['AZW3', 'EPUB', 'KEPUB']`)
`calibre.ebooks.oeb.polish.main.ALL_OPTS`: `add_soft_hyphens`, `compress_images`, `cover`, `download_external_resources`, `embed`, `jacket`, `opf`, `remove_jacket`, `remove_soft_hyphens`, `remove_unused_css`, `remove_unused_images`, `smarten_punctuation`, `subset`, `upgrade_book`.  
`calibre-rs` (`polish_epub_bytes`) covers only **`opf` (partial DC metadata)** + **`cover`** on **EPUB** only (2 / 14 options, 1 / 3 formats).

### 5.7 Live `calibredb` CLI Commands (29 Upstream vs 9 `calibre-rs`)
- **Upstream 29:** `add`, `add_custom_column`, `add_format`, `annotations`, `backup_metadata`, `catalog`, `check_library`, `clone`, `custom_columns`, `data_files`, `embed_metadata`, `export`, `fts_index`, `fts_search`, `items`, `list`, `list_categories`, `notes`, `remove`, `remove_custom_column`, `remove_format`, `restore_database`, `saved_searches`, `search`, `set_custom`, `set_metadata`, `show_metadata`, `trash`, `virtual_libraries`.
- **`calibre-rs` 9 (`calibredb-rs`):** `list`, `search`, `add`, `remove`, `export`, `set_metadata`, `check_library` (**7 `PARTIAL`**), plus native `research` and `generate-cover` (**2 `calibre-rs`-only**).
- **22 `GAP` commands:** `add_custom_column`, `add_format`, `annotations`, `backup_metadata`, `catalog`, `clone`, `custom_columns`, `data_files`, `embed_metadata`, `fts_index`, `fts_search`, `items`, `list_categories`, `notes`, `remove_custom_column`, `remove_format`, `restore_database`, `saved_searches`, `set_custom`, `show_metadata`, `trash`, `virtual_libraries`.

---

## 6. Prioritized Gap Closure Plan

### Tier 1 — Immediate Wave B (`@calibre-parity-backend`) High-Leverage Parity Slice
These close the highest-value library-management, cataloging, reader-format, and editing gaps cleanly in pure Rust with SeaORM 2.0:

1. **Tag Browser Categories** (`GET /api/library/categories`): aggregate all 9 upstream categories (`authors`, `languages`, `series`, `formats`, `publisher`, `rating`, `tags`, `identifiers`, `news`) + counts + custom columns.
2. **Saved Searches & Virtual Libraries API/CLI** (wire existing `calibre-db` methods at `library.rs:715-780` to HTTP CRUD + `calibredb-rs` subcommands).
3. **Tag Mapper & Author Mapper** (rule-based filter/replace/split/rename engine + preview/apply HTTP endpoints, reusing `rename_tag`/`merge_tags`/`rename_author`/`merge_authors`).
4. **Similar Books, Random Book, & Mark Books** (`GET /api/books/{id}/similar`, `GET /api/books/random`, `POST/DELETE/GET /api/books/{id}/mark` + `marked:true` search token).
5. **Check Library & Repair Report** (expose `Library::check_integrity` via HTTP + report missing formats, orphan folders, extra files, OPF mismatches).
6. **Copy-to-Library** (`POST /api/books/{id}/copy-to-library` with duplicate check & optional delete-after-copy).
7. **Catalog Export (`CSV`, `XML`, `BibTeX`, `EPUB`)** (`GET /api/library/catalog.{csv,xml,bib,epub}` + `calibredb-rs catalog`).
8. **EPUB Book / ToC Editor & Check Book** (read/edit internal EPUB HTML/CSS/OPF entries, edit/save NCX & Nav ToC, validate manifest/spine/broken links/missing images/XML well-formedness with atomic save).
9. **RTF / ODT / HTMLZ Readers** (pure-Rust parsers in `crates/calibre-formats/src/formats/` wired into `BookFormat::from_extension` and `detect_format`, raising mapped input formats from 15 → 18+ extensions).
10. **Global Annotations Browser** (`GET /api/annotations` with search/filter/grouping by book, author, day, annotation type + `export.md`).
11. **Template Tester & Core Formatter Functions** (`POST /api/templates/test` + core subset: `uppercase`, `lowercase`, `titlecase`, `capitalize`, `shorten`, `ifempty`, `re`, `format_date`, `rating_to_stars`, `list_item`, prefix/suffix `|pre|post`, `program: strcat(...)`).
12. **Search & Author-Sort Differential Fixes**: support `id:>=`/`<=`/`>`/`<`, `pubdate:`, `size:`, `cover:`, `comments:`, `series:false`, `identifiers:`, `~regex`, lowercase `not`/`and`/`or`, align corporate suffixes (`Society`, `Press`, `Foundation`, `Corp.`, `Institute`), and decide/document `-` negation vs upstream behavior.

### Tier 2 — Core Desktop/Web Workflow Parity
- **HTTP Book CRUD**: `POST /api/books` (upload/add), `PUT /api/books/{id}` (full metadata + custom columns), `DELETE /api/books/{id}` (+ trash/recycle bin restore), `POST /api/books/bulk-edit`.
- **`calibredb-rs` Missing Core Commands**: `show_metadata`, `custom_columns`, `add_custom_column`, `set_custom`, `add_format`, `remove_format`, `list_categories`, `embed_metadata`, `fts_index`, `fts_search`, `annotations`, `saved_searches`, `virtual_libraries`, `catalog`.
- **EPUB Polish Expansion**: smarten punctuation, remove unused CSS/images, insert/remove metadata jacket, upgrade EPUB 2 → 3, add/remove soft hyphens, embed/subset fonts.
- **Additional Format Writers**: `fb2`, `htmlz`, `docx`, `pdf`, `azw3`/`mobi`.
- **Server-Side Conversion Job Queue**: expose `calibre-formats` convert + polish pipeline via HTTP/UI dialog with options presets.

### Tier 3 — Extended Ecosystem Parity (Lower Priority / Optional)
- Legacy format readers (`chm`, `djvu`, `lit`, `lrf`, `pdb`, `pml`, `rb`, `snb`, `tcr`, `cbr`/`cb7`/`cbc`, `kepub`).
- Full `tweak_book` IDE (live preview, spellcheck, checkpoints/undo, function replace).
- `notes.db` category-item notes, Quickview (`Q`), Command Palette (`Ctrl+F1`), Kobo/MTP drivers, Store aggregator, Recipe runner scheduler, CYOA.

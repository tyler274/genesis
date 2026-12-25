# Brand Identity — **Genesis: As I've Written**

> *Internal repository, crates, CLI binaries, database schemas, and package identifiers remain `calibre-rs` (`calibredb-rs`, `calibre-server-rs`, `ebook-convert-rs`, `audiobook-rs`, `calibre-migrate-rs`, `moe.dabney.calibrers`) so zero scripts, databases, or downstream integrations break. Every user-facing surface carries the brand **Genesis: As I've Written** (short form **Genesis**).*
>
> *Canonical Elysian Stack repositories: [Genesis (`tyler274/genesis`)](https://github.com/tyler274/genesis) · [Voicebox-RS (`tyler274/voicebox-rs`)](https://github.com/tyler274/voicebox-rs) · [Elysian-Realm](https://github.com/tyler274/elysian-realm) · [Elysia](https://github.com/tyler274/Elysia) · [PhiLia093](https://github.com/tyler274/PhiLia093) · [ElyLD](https://github.com/tyler274/ElyLD) · [ElyMalloc](https://github.com/tyler274/ElyMalloc) · [Elysian Studio](https://github.com/tyler274/elysian-studio) · [Irontomb](https://github.com/tyler274/irontomb).*

## 1. Concept & Aesthetic Inspiration

**Genesis: As I've Written** draws its visual language from the *As I've Written* codex motif of *Honkai: Star Rail* — the luminous Amphoreus chronicle whose gilded pages preserve memory in starlight and ink.

That resonance maps naturally onto a unified library and studio:

- **Preservation:** every book, highlight, reading mark, and cloned voice is recorded faithfully and backed up into a single verifiable `.calibre-backup.db` archive.
- **Illumination:** Greek-inspired astrolabe arcs, laurel geometry, and quiet serif typography frame long reading sessions without visual clutter.
- **Living Voice:** remembrance rose-pink starlight highlights mark active read-along lines, cloned voice previews, and AI narration cues.

## 2. Color Palettes

### *Eternal Page* — Default Dark Theme (`[data-theme="dark"]`)

| Role | CSS Token | Value | Notes |
| --- | --- | --- | --- |
| Primary canvas | `--bg` | `#0C0F1D` | Deep astral midnight indigo |
| Elevated surface | `--bg-elev` | `#13172B` | Navigation rail, drawers, headers |
| Card / panel | `--panel` | `#1B203A` | Book cards, modals, studio tracks |
| Primary accent | `--accent` | `#E2BA6F` | Radiant Hellenistic gold |
| Strong accent | `--accent-strong` | `#F5D692` | Focus highlights & active CTAs |
| Secondary accent | `--rose` | `#E79CC2` | Remembrance rose-pink starlight |
| Soft rose highlight | `--rose-soft` | `#F3B7D6` | Active lyric/read-along spans |
| Primary ink | `--ink` | `#F3EFE4` | Crisp archival ivory (**>= 11:1** contrast on `#0C0F1D`) |
| Hairline border | `--border` | `rgba(226, 186, 111, 0.24)` | Subtle gilded Tarot-Arcana framing |

### *Amphoreus Parchment* — Light Theme (`[data-theme="light"]`)

| Role | CSS Token | Value | Notes |
| --- | --- | --- | --- |
| Primary canvas | `--bg` | `#F6F0E4` | Warm museum vellum |
| Card / panel | `--panel` | `#FCF9F2` | Clean archival paper |
| Primary accent | `--accent` | `#9E7022` | Burnished Hellenistic gold |
| Secondary accent | `--rose` | `#A94B7C` | Deep remembrance rose |
| Primary ink | `--ink` | `#1C1A24` | Deep obsidian ink |
| Hairline border | `--border` | `rgba(158, 112, 34, 0.26)` | Gilded double-hairline card border |

## 3. Typography & Script Support

- **Display headings:** `Georgia, "Palatino Linotype", "Noto Serif", serif` for chronicle titles, login card, and hero headers.
- **Body & UI:** clean humanist sans-serif with optional OpenDyslexic override in Accessibility QuickBar.
- **Multilingual script tuning:** OpenType `font-feature-settings: "kern" 1, "mark" 1, "mkmk" 1`, generous line height for Hebrew *te'amim*/*niqqud*, Arabic *harakat*/*waqf*, Syriac points, Vedic *svara*, Vietnamese tone stacks, Japanese `<ruby>` furigana, and optional `writing-mode: vertical-rl`.
- **Full RTL mirroring:** all layouts, dividers, and icons honor `<html dir="rtl">`.

## 4. Visual Motifs

- **Gilded Double-Hairline Borders:** Tarot-Arcana inner border accent on `.book-card` components.
- **Laurel / Constellation Dividers (`.genesis-divider`):** restrained gold-and-rose horizontal rule separating major views and chronicle sections.
- **Calm Ambient Glow:** soft starlight halo around the crest and hero card, automatically disabled when `prefers-reduced-motion: reduce` or `[data-reduced-motion="true"]` is active.

## 5. Accessibility Contrast Invariants

1. **`[data-contrast="high"]` WCAG AAA override always wins:** `genesis-theme.css` is scoped so high-contrast mode overrides decorative borders, hides ornamental hero banners, and restores stark WCAG AAA foreground/background pairs.
2. **Reduced motion respected everywhere:** ambient glows, transitions, and card hovers halt immediately under both OS `prefers-reduced-motion: reduce` and the in-app toggle.
3. **Blind-first descriptive `alt` text:** every brand emblem, hero banner, login grimoire, and generated cover candidate ships meaningful screen-reader text.
4. **Simple Mode friendly:** ornamental hero chrome collapses cleanly when Simple Mode is enabled so low-vision and beginner readers stay focused on their books.

## 6. Staged Artwork Inventory

All four brand assets live in `crates/calibre-web/assets/brand/` (and are copied into `crates/calibre-web/dist/brand/` by `crates/calibre-web/build.sh` and mirrored for Steam packaging under `packaging/steam/artwork/`):

| File | Aspect Ratio | Description & Usage |
| --- | --- | --- |
| `genesis-emblem.png` | 1:1 | Golden astrolabe framing an open luminous codex with rose-pink starlight petals. Used as favicon, header crest, and packaging icon source. |
| `genesis-hero-banner.png` | 16:9 | Gilded chronicle tome beneath laurel arches and a constellation sky. Used in the Library hero banner and README showcase. |
| `genesis-login-tome.png` | 3:4 | Tarot major-arcana grimoire artwork. Featured on the self-hosted Login screen. |
| `genesis-steam-capsule.png` | 16:9 | Celestial library sanctum. Used for Steam store capsule and Steam Deck showcase packaging. |

## 7. Surface Rollout Summary

| Surface | User-Facing Brand | Preserved Internal ID |
| --- | --- | --- |
| Web SPA (`calibre-web`) | `Genesis: As I've Written` / `Genesis` | `calibre-web`, `calibre_web_*` |
| Desktop / Mobile Shell (`calibre-tauri`) | `productName: "Genesis"`, title `"Genesis: As I've Written"` | `moe.dabney.calibrers` |
| Native `egui` UI (`calibre-ui`) | `Genesis: As I've Written` | `calibre-ui` |
| OPDS & Server (`calibre-server`) | Default catalog title `Genesis: As I've Written`, realm `Genesis OPDS` | `calibre-server-rs` |
| Steam (`calibre-steam` & `packaging/steam/`) | `Genesis: As I've Written`, Rich Presence `app = "Genesis"` | `calibre-rs/steam-cloud` |
| Linux/macOS/Windows Packaging | `Genesis: As I've Written` display names | `calibre-rs`, `moe.dabney.calibrers` |

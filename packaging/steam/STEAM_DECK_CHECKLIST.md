# Steam Deck Compatibility & Store Submission Checklist

This checklist tracks Valve Steam Deck Verified readiness, Steam Cloud Auto-Cloud setup, Steam Linux Runtime 3.0 (`sniper`) configuration, and Valve's AI-Generated Content disclosure policy for **Genesis: As I've Written** (`calibre-rs`, 100% free Steam release).

## 1. Display & Readability (1280×800)

- [ ] Default viewport renders cleanly at **1280×800** (native Steam Deck resolution) with zero horizontal overflow or clipped dialogs.
- [ ] Reader body text, chapter navigation, and Studio cue cards remain legible at 1280×800 without requiring manual zoom.
- [ ] High-contrast focus rings clearly highlight the active Library card, Reader span, or Studio cue under gamepad navigation.
- [ ] `launch-steam-linux.sh` exports `CALIBRE_RS_VIEWPORT_WIDTH=1280` and `CALIBRE_RS_VIEWPORT_HEIGHT=800` when `SteamDeck=1`.

## 2. Gamepad-Only Navigation & Steam Input

- [ ] Full Library, Reader, and Studio flows operable using only Steam Deck / XInput buttons via `calibre_steam::GamepadInput` and `SteamDeckUiAdapter`:
  - `DpadUp` / `DpadDown` / `DpadLeft` / `DpadRight`: spatial focus move, chapter/cue step, seek ±10 s.
  - `A` (`South`): confirm / select / play-pause.
  - `B` (`East`): back / close modal / cancel.
  - `X` (`West`): toggle Reader edition (`faithful` ↔ `study`) / open action menu.
  - `Y` (`North`): open search bar (triggers virtual keyboard) / toggle libretto mode.
  - `L1` / `R1`: switch top-level view (`Library` ↔ `Reader` ↔ `Studio`) or previous/next chapter.
  - `Start`: toggle menu / playback options.
  - `Select`: switch view / toggle Rich Presence & status overlay.
- [ ] Steam Input glyphs match controller layout; no mouse-only dead ends.
- [ ] All interactive controls work without hovering.

## 3. Virtual Keyboard & Text Entry

- [ ] Focusing any text input (Library search, OPDS URL, pronunciation override, cue text override) raises `SteamDeckUiAdapter::needs_virtual_keyboard() == true` in Big Picture / Game Mode (`SteamDeck=1`).
- [ ] Submitting or cancelling the Steam Deck virtual keyboard cleanly returns focus to the prior element without losing unsaved edits.
- [ ] Keyboard-less users can navigate Settings, toggle Read-Along sync, and start/pause playback without typing.

## 4. Steam Linux Runtime 3.0 (`sniper`)

- [ ] Steamworks App Admin → Installation → Steam Linux Runtime set to **Steam Linux Runtime 3.0 (sniper)** (`AppID 1628350`).
- [ ] Default Linux launch option points to `./launch-steam-linux.sh` (executable bit preserved).
- [ ] No undeclared host Python, `rusqlite`, or dynamic library dependencies outside `sniper`.
- [ ] Graceful non-Steam fallback verified (`SteamEnvironment::detect()` returns non-Steam mode cleanly when `SteamAppId` is unset).

## 5. Steam Cloud Auto-Cloud Configuration

- [ ] Steamworks App Admin → Cloud → Auto-Cloud configured with the following roots:
  - **Linux:** Root `LinuxXdgDataHome`, Subdirectory `calibre-rs/steam-cloud`, Pattern `*.json`
  - **Windows:** Root `WinAppDataRoaming`, Subdirectory `calibre-rs/steam-cloud`, Pattern `*.json`
  - **macOS:** Root `MacAppSupport`, Subdirectory `calibre-rs/steam-cloud`, Pattern `*.json`
- [ ] Only small, atomic JSON state files sync:
  - `calibre_reader::AnchorStore` (`readalong-anchors.json`)
  - `calibre_studio::StudioSnapshot` (`studio-snapshots/*.json`)
- [ ] Multi-device conflict resolution verified monotonic by newest timestamp (older snapshots never clobber newer progress).
- [ ] Large binaries, copyrighted books (`.epub`, `.pdf`, `.azw3`, `.m4b`), WAV caches, and model weights are excluded from Steam Cloud.

## 6. Licensing & Audit Gate (Free Default + Opt-In Commercial Toggle)

- [ ] Default free release runs under `DistributionProfile::NonCommercial`, permitting optional user-downloaded `k2-fsa/OmniVoice` (`CC-BY-NC-4.0`) with full attribution.
- [ ] `packaging/steam/build-steam-depots.sh` and `packaging/steam/audit-steam-licenses.sh` exit `0` in **both** default `non_commercial` mode and `--commercial-safe` mode.
- [ ] Zero copyrighted e-book/audiobook files (`.epub`, `.pdf`, `.azw`, `.azw3`, `.mobi`, `.m4b`) and zero bundled AI model weights (`.safetensors`, `.pth`, `.gguf`, `.onnx`) in any depot.
- [ ] `THIRD_PARTY_NOTICES.md` included in `depot_shared_web.vdf` with accurate Apache-2.0 / MIT / GPL-3.0-or-later / `CC-BY-NC-4.0` (`k2-fsa/OmniVoice`) attributions.
- [ ] Opt-in `--commercial-safe` / `CALIBRE_RS_DISTRIBUTION_PROFILE=commercial` verified to enforce fail-closed `DistributionProfile::Commercial` blocking `CC-BY-NC` / `OmniVoice`.

## 7. Valve Steam AI-Generated Content Disclosure Template

Copy into **Steamworks → Edit Store Page → Content Survey → AI-Generated Content**:

- **Pre-Generated AI Content:** `No` (no pre-generated AI art, audio, or text is bundled in the depot).
- **Live-Generated AI Content:** `Yes` (optional user-initiated local inference).
- **Store Page Disclosure Text:**

  > Calibre-RS is 100% free software with optional, user-initiated local AI features for text-to-speech audiobook narration, speech-to-text synchronized read-along alignment, and local LLM scene direction. **No AI model weights are bundled in the Steam depot**; users explicitly choose whether to download open-weight models (`Qwen3-TTS` Apache-2.0, `Kokoro-82M` Apache-2.0, `Whisper` MIT, `Qwen4` Apache-2.0, and non-commercial `k2-fsa/OmniVoice` `CC-BY-NC-4.0` with full attribution for this free release) to run locally on their own hardware against books they already own or public-domain works. Copyrighted books are never bundled or redistributed. An opt-in commercial-safe toggle (`--commercial-safe` / `CALIBRE_RS_DISTRIBUTION_PROFILE=commercial`) is also built in for fail-closed exclusion of non-commercial weights. Users retain full manual control over voice assignment, script direction cues, and audio review.

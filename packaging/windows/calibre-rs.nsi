; NSIS Modern UI installer script for calibre-rs (Windows x86_64)
; Build with: makensis /DVERSION=0.1.0 /DBIN_DIR=... /DWEB_DIR=... /DOUT_FILE=... calibre-rs.nsi

!include "MUI2.nsh"
!include "x64.nsh"

!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef BIN_DIR
  !define BIN_DIR "..\..\target\x86_64-pc-windows-msvc\release"
!endif
!ifndef WEB_DIR
  !define WEB_DIR "..\..\crates\calibre-web\dist"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\..\target\packages\calibre-rs-${VERSION}-x64-setup.exe"
!endif

Name "Genesis: As I've Written ${VERSION}"
OutFile "${OUT_FILE}"
Unicode True
InstallDir "$PROGRAMFILES64\Calibre-RS"
InstallDirRegKey HKLM "Software\DabneyMoe\Calibre-RS" "InstallDir"
RequestExecutionLevel admin
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "Calibre-RS Core" SecCore
  SectionIn RO
  SetOutPath "$INSTDIR"

  File "${BIN_DIR}\calibredb-rs.exe"
  File "${BIN_DIR}\ebook-convert-rs.exe"
  File "${BIN_DIR}\audiobook-rs.exe"
  File "${BIN_DIR}\calibre-server-rs.exe"
  File "${BIN_DIR}\calibre-migrate-rs.exe"

  SetOutPath "$INSTDIR\web"
  File /r "${WEB_DIR}\*.*"

  CreateDirectory "$SMPROGRAMS\Calibre-RS"
  CreateShortcut "$SMPROGRAMS\Calibre-RS\Genesis Server.lnk" \
    "$INSTDIR\calibre-server-rs.exe" '--web-dir "$INSTDIR\web" --auth-required'
  CreateShortcut "$SMPROGRAMS\Calibre-RS\Uninstall Genesis.lnk" \
    "$INSTDIR\Uninstall.exe"

  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKLM "Software\DabneyMoe\Calibre-RS" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Calibre-RS" \
    "DisplayName" "Genesis: As I've Written"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Calibre-RS" \
    "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Calibre-RS" \
    "Publisher" "calibre-rs maintainers"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Calibre-RS" \
    "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Calibre-RS" \
    "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Calibre-RS" \
    "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$SMPROGRAMS\Calibre-RS\Genesis Server.lnk"
  Delete "$SMPROGRAMS\Calibre-RS\Uninstall Genesis.lnk"
  RMDir "$SMPROGRAMS\Calibre-RS"

  RMDir /r "$INSTDIR\web"
  Delete "$INSTDIR\calibredb-rs.exe"
  Delete "$INSTDIR\ebook-convert-rs.exe"
  Delete "$INSTDIR\audiobook-rs.exe"
  Delete "$INSTDIR\calibre-server-rs.exe"
  Delete "$INSTDIR\calibre-migrate-rs.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Calibre-RS"
  DeleteRegKey HKLM "Software\DabneyMoe\Calibre-RS"
SectionEnd

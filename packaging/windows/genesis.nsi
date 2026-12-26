; NSIS Modern UI installer script for Genesis (Windows x86_64)
; Build with: makensis /DVERSION=0.1.0 /DBIN_DIR=... /DWEB_DIR=... /DOUT_FILE=... genesis.nsi

!include "MUI2.nsh"
!include "x64.nsh"

!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef BIN_DIR
  !define BIN_DIR "..\..\target\x86_64-pc-windows-msvc\release"
!endif
!ifndef WEB_DIR
  !define WEB_DIR "..\..\crates\genesis-web\dist"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\..\target\packages\genesis-${VERSION}-x64-setup.exe"
!endif

Name "Genesis: As I've Written ${VERSION}"
OutFile "${OUT_FILE}"
Unicode True
InstallDir "$PROGRAMFILES64\Genesis"
InstallDirRegKey HKLM "Software\DabneyMoe\Genesis" "InstallDir"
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

Section "Genesis Core" SecCore
  SectionIn RO
  SetOutPath "$INSTDIR"

  File "${BIN_DIR}\genesis-db.exe"
  File "${BIN_DIR}\genesis-convert.exe"
  File "${BIN_DIR}\genesis-audiobook.exe"
  File "${BIN_DIR}\genesis-server.exe"
  File "${BIN_DIR}\genesis-migrate.exe"

  SetOutPath "$INSTDIR\web"
  File /r "${WEB_DIR}\*.*"

  CreateDirectory "$SMPROGRAMS\Genesis"
  CreateShortcut "$SMPROGRAMS\Genesis\Genesis Server.lnk" \
    "$INSTDIR\genesis-server.exe" '--web-dir "$INSTDIR\web" --auth-required'
  CreateShortcut "$SMPROGRAMS\Genesis\Uninstall Genesis.lnk" \
    "$INSTDIR\Uninstall.exe"

  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKLM "Software\DabneyMoe\Genesis" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Genesis" \
    "DisplayName" "Genesis: As I've Written"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Genesis" \
    "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Genesis" \
    "Publisher" "Genesis maintainers"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Genesis" \
    "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Genesis" \
    "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Genesis" \
    "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$SMPROGRAMS\Genesis\Genesis Server.lnk"
  Delete "$SMPROGRAMS\Genesis\Uninstall Genesis.lnk"
  RMDir "$SMPROGRAMS\Genesis"

  RMDir /r "$INSTDIR\web"
  Delete "$INSTDIR\genesis-db.exe"
  Delete "$INSTDIR\genesis-convert.exe"
  Delete "$INSTDIR\genesis-audiobook.exe"
  Delete "$INSTDIR\genesis-server.exe"
  Delete "$INSTDIR\genesis-migrate.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Genesis"
  DeleteRegKey HKLM "Software\DabneyMoe\Genesis"
SectionEnd
